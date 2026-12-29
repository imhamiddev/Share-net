package dev.imhamiddev.sharenet

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ServiceInfo
import android.graphics.drawable.Icon
import android.os.Build
import android.os.BatteryManager
import android.os.IBinder
import android.os.PowerManager
import android.os.SystemClock

class ProxyService : Service() {

    companion object {
        const val PORT = 1080
        const val UDP_PORT = 7300
        const val ACTION_STOP = "dev.imhamiddev.sharenet.STOP"
        private const val CHANNEL = "sharenet"

        @Volatile var server: Socks5Server? = null
        @Volatile var udp: UdpGateway? = null

        /** SystemClock.elapsedRealtime() when sharing started (0 = not running); drives the timer. */
        @Volatile var startedAtMs: Long = 0L

        fun start(c: Context) {
            val i = Intent(c, ProxyService::class.java)
            if (Build.VERSION.SDK_INT >= 26) c.startForegroundService(i) else c.startService(i)
        }

        /**
         * Is the phone plugged into a computer with a USB cable? Uses the system's sticky USB_STATE
         * broadcast (data connection); only when a phone does not publish it do we fall back to
         * "plugged into USB power".
         */
        fun usbCableConnected(ctx: Context): Boolean {
            val usb = ctx.registerReceiver(null, IntentFilter("android.hardware.usb.action.USB_STATE"))
            if (usb != null) return usb.getBooleanExtra("connected", false)
            val bat = ctx.registerReceiver(null, IntentFilter(Intent.ACTION_BATTERY_CHANGED))
            val plugged = bat?.getIntExtra(BatteryManager.EXTRA_PLUGGED, 0) ?: 0
            return (plugged and BatteryManager.BATTERY_PLUGGED_USB) != 0
        }

        fun usbDebuggingOn(c: Context): Boolean =
            android.provider.Settings.Global.getInt(
                c.contentResolver, android.provider.Settings.Global.ADB_ENABLED, 0
            ) == 1

        fun stop(c: Context) {
            c.stopService(Intent(c, ProxyService::class.java))
        }
    }

    // Also enforce the debugging gate while the activity is paused or has been swiped away.
    private val debuggingObserver = object : android.database.ContentObserver(
        android.os.Handler(android.os.Looper.getMainLooper())
    ) {
        override fun onChange(selfChange: Boolean) {
            if (!usbDebuggingOn(this@ProxyService)) stopSelf()
        }
    }

    override fun onCreate() {
        super.onCreate()
        contentResolver.registerContentObserver(
            android.provider.Settings.Global.getUriFor(android.provider.Settings.Global.ADB_ENABLED),
            false, debuggingObserver
        )
    }

    private var wakeLock: PowerManager.WakeLock? = null
    private val wakeHandler = android.os.Handler(android.os.Looper.getMainLooper())
    private val renewWakeLock = object : Runnable {
        override fun run() {
            val proxy = server ?: return
            // A disconnected PC must not hold the phone awake indefinitely.
            if (proxy.recentlyUsed()) wakeLock?.acquire(90_000L)
            wakeHandler.postDelayed(this, 30_000L)
        }
    }

    // ---- usage statistics (saved on the phone, see UsageStore)
    private var tracker: Thread? = null
    @Volatile private var trackerRun = false
    private val trackLock = Any()
    private var trkUp = 0L
    private var trkDown = 0L
    private var trkT = 0L
    private var trkAccMs = 0L

    /** Write what was shared since the last call into the statistics. */
    private fun flushUsage() {
        synchronized(trackLock) {
            val s = server ?: return
            val now = SystemClock.elapsedRealtime()
            val up = s.bytesUp.get()
            val down = s.bytesDown.get()
            val du = (up - trkUp).coerceAtLeast(0L)
            val dd = (down - trkDown).coerceAtLeast(0L)
            trkUp = up
            trkDown = down
            trkAccMs += (now - trkT).coerceIn(0L, 60_000L)
            trkT = now
            val secs = trkAccMs / 1000
            trkAccMs -= secs * 1000
            UsageStore.add(applicationContext, du, dd, secs)
        }
    }

    private fun startTracker() {
        if (tracker != null) return
        synchronized(trackLock) {
            trkUp = 0L
            trkDown = 0L
            trkT = SystemClock.elapsedRealtime()
            trkAccMs = 0L
        }
        UsageStore.newSession(applicationContext)
        trackerRun = true
        val t = Thread {
            while (trackerRun) {
                try { Thread.sleep(5000) } catch (e: InterruptedException) { break }
                if (!trackerRun) break
                try { flushUsage() } catch (e: Exception) { /* statistics must never stop sharing */ }
            }
        }
        t.isDaemon = true
        tracker = t
        t.start()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            stopSelf()
            return START_NOT_STICKY
        }
        try {
            goForeground()
        } catch (e: Exception) {
            // e.g. Android 12+ refuses a foreground start from the background after a system restart
            stopSelf()
            return START_NOT_STICKY
        }
        if (!usbDebuggingOn(this)) { // refuse to run without USB debugging
            stopSelf()
            return START_NOT_STICKY
        }
        if (server == null) {
            try {
                val s = Socks5Server(PORT)
                s.start()
                server = s
                startedAtMs = SystemClock.elapsedRealtime()
            } catch (e: Exception) {
                stopSelf()
                return START_NOT_STICKY
            }
        }
        if (udp == null) {
            // UDP is optional: if its port is busy, TCP sharing still works.
            val s = server
            if (s != null) {
                try {
                    val u = UdpGateway(UDP_PORT, s.bytesUp, s.bytesDown, s.udpFlows)
                    u.start()
                    udp = u
                } catch (e: Exception) {
                    udp = null
                }
            }
        }
        if (server != null) startTracker()
        if (wakeLock == null) {
            val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "sharenet:proxy").apply {
                setReferenceCounted(false)
            }
            renewWakeLock.run()
        }
        return START_STICKY
    }

    private fun goForeground() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (Build.VERSION.SDK_INT >= 26) {
            nm.createNotificationChannel(
                NotificationChannel(CHANNEL, "ShareNet", NotificationManager.IMPORTANCE_LOW)
            )
        }
        val stopPi = PendingIntent.getService(
            this, 0,
            Intent(this, ProxyService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        val openPi = PendingIntent.getActivity(
            this, 1, Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
        )
        val builder = if (Build.VERSION.SDK_INT >= 26) Notification.Builder(this, CHANNEL)
        else Notification.Builder(this)
        val n = builder
            .setContentTitle("ShareNet")
            .setContentText("اینترنت گوشی در دسترس کامپیوتره")
            .setColor(0xFFFF7A1A.toInt())
            .setSmallIcon(R.drawable.ic_stat_net)
            .setLargeIcon(Icon.createWithResource(this, R.mipmap.ic_launcher))
            .apply { if (Build.VERSION.SDK_INT >= 26) setColorized(true) }
            .setContentIntent(openPi)
            .setOngoing(true)
            .addAction(
                Notification.Action.Builder(
                    Icon.createWithResource(this, android.R.drawable.ic_menu_close_clear_cancel),
                    "قطع کن", stopPi
                ).build()
            )
            .build()
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(1, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        } else {
            startForeground(1, n)
        }
    }

    /** Swiping the app away must not stop sharing: the foreground service keeps running. */
    override fun onTaskRemoved(rootIntent: Intent?) {
        super.onTaskRemoved(rootIntent)
    }

    override fun onDestroy() {
        contentResolver.unregisterContentObserver(debuggingObserver)
        trackerRun = false
        tracker?.interrupt()
        tracker = null
        try { flushUsage() } catch (e: Exception) { /* ignore */ }
        startedAtMs = 0L
        udp?.stop()
        udp = null
        server?.stop()
        server = null
        wakeHandler.removeCallbacks(renewWakeLock)
        wakeLock?.let { if (it.isHeld) it.release() }
        wakeLock = null
        super.onDestroy()
    }
}
