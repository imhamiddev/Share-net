package dev.imhamiddev.sharenet

import android.Manifest
import android.app.Activity
import android.app.DownloadManager
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.net.Uri
import android.provider.Settings
import android.widget.Toast
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView

class MainActivity : Activity() {

    private lateinit var title: TextView
    private lateinit var status: TextView
    private lateinit var stats: TextView
    private lateinit var button: Button
    private lateinit var updateBtn: Button
    private lateinit var sub: TextView
    private lateinit var hint: TextView
    private lateinit var gate: LinearLayout
    private var downloadId = -1L
    private val downloadReceiver = object : BroadcastReceiver() {
        override fun onReceive(ctx: Context, intent: Intent) {
            val id = intent.getLongExtra(DownloadManager.EXTRA_DOWNLOAD_ID, -1)
            if (id != downloadId) return
            val dm = getSystemService(Context.DOWNLOAD_SERVICE) as DownloadManager
            val uri = dm.getUriForDownloadedFile(id) ?: run {
                Toast.makeText(ctx, "دانلود ناموفق بود", Toast.LENGTH_LONG).show(); return
            }
            startActivity(
                Intent(Intent.ACTION_VIEW)
                    .setDataAndType(uri, "application/vnd.android.package-archive")
                    .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
            )
        }
    }
    private val handler = Handler(Looper.getMainLooper())
    private val ticker = object : Runnable {
        override fun run() {
            refresh()
            handler.postDelayed(this, 1000)
        }
    }

    /** Applies the bundled Vazirmatn font to every text in the view tree (bold stays bold). */
    private fun applyFont(v: View, regular: Typeface, bold: Typeface) {
        if (v is TextView) v.typeface = if (v.typeface?.isBold == true) bold else regular
        if (v is ViewGroup) for (i in 0 until v.childCount) applyFont(v.getChildAt(i), regular, bold)
    }

    private fun dp(v: Int) = (v * resources.displayMetrics.density).toInt()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.statusBarColor = Color.parseColor("#0B0F1A")
        window.navigationBarColor = Color.parseColor("#0B0F1A")

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            setBackgroundColor(Color.parseColor("#0B0F1A"))
            setPadding(dp(28), dp(28), dp(28), dp(28))
            layoutDirection = View.LAYOUT_DIRECTION_RTL
        }

        title = TextView(this).apply {
            text = "ShareNet"
            textSize = 30f
            typeface = Typeface.DEFAULT_BOLD
            setTextColor(Color.WHITE)
            gravity = Gravity.CENTER
        }
        sub = TextView(this).apply {
            text = "اشتراک اینترنت (و VPN) گوشی با کامپیوتر از طریق کابل"
            textSize = 14f
            setTextColor(Color.parseColor("#8A94A8"))
            gravity = Gravity.CENTER
            setPadding(0, dp(6), 0, dp(40))
        }
        status = TextView(this).apply {
            textSize = 20f
            typeface = Typeface.DEFAULT_BOLD
            gravity = Gravity.CENTER
        }
        stats = TextView(this).apply {
            textSize = 13f
            setTextColor(Color.parseColor("#8A94A8"))
            gravity = Gravity.CENTER
            setPadding(0, dp(10), 0, dp(40))
        }
        button = Button(this).apply {
            textSize = 17f
            setTextColor(Color.WHITE)
            typeface = Typeface.DEFAULT_BOLD
            isAllCaps = false
            setOnClickListener {
                if (ProxyService.server != null) ProxyService.stop(this@MainActivity)
                else if (ProxyService.usbDebuggingOn(this@MainActivity)) ProxyService.start(this@MainActivity)
                handler.postDelayed({ refresh() }, 300)
            }
        }
        hint = TextView(this).apply {
            text = "۱) USB debugging را روشن کنید\n۲) گوشی را با کابل به PC وصل کنید\n۳) در برنامه ShareNet روی PC دکمه اتصال را بزنید"
            textSize = 13f
            setTextColor(Color.parseColor("#5E6A82"))
            gravity = Gravity.CENTER
            setPadding(0, dp(48), 0, 0)
        }

        updateBtn = Button(this).apply {
            visibility = View.GONE
            textSize = 14f
            isAllCaps = false
            setTextColor(Color.WHITE)
            background = GradientDrawable().apply {
                cornerRadius = dp(14).toFloat()
                setColor(Color.parseColor("#2A3350"))
                setStroke(dp(1), Color.parseColor("#5B6CFF"))
            }
        }
        root.addView(updateBtn, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT, dp(52)).apply { bottomMargin = dp(28) })
        gate = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            visibility = View.GONE
            background = GradientDrawable().apply {
                cornerRadius = dp(20).toFloat()
                setColor(Color.parseColor("#1A1420"))
                setStroke(dp(1), Color.parseColor("#FF6B6B"))
            }
            setPadding(dp(20), dp(24), dp(20), dp(24))
            addView(TextView(context).apply {
                text = "USB debugging روشن نیست"
                textSize = 19f
                typeface = Typeface.DEFAULT_BOLD
                setTextColor(Color.parseColor("#FF9B9B"))
                gravity = Gravity.CENTER
            })
            addView(TextView(context).apply {
                text = "تا USB debugging روشن نشود، ShareNet فعال نمی‌شود.\n\n" +
                    "۱) تنظیمات ← درباره گوشی ← «شماره بیلد» را ۷ بار بزنید\n" +
                    "۲) به گزینه‌های توسعه‌دهنده بروید\n" +
                    "۳) USB debugging را روشن کنید\n" +
                    "۴) به این صفحه برگردید"
                textSize = 14f
                setTextColor(Color.parseColor("#C9CFDD"))
                setPadding(0, dp(14), 0, dp(18))
            })
            addView(Button(context).apply {
                text = "باز کردن تنظیمات توسعه‌دهنده"
                isAllCaps = false
                setTextColor(Color.WHITE)
                background = GradientDrawable().apply {
                    cornerRadius = dp(24).toFloat()
                    setColor(Color.parseColor("#5B6CFF"))
                }
                setOnClickListener { openDeveloperSettings() }
            }, LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, dp(50)))
        }
        root.addView(gate, LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT).apply { bottomMargin = dp(24) })
        root.addView(title)
        root.addView(sub)
        root.addView(status)
        root.addView(stats)
        root.addView(button, LinearLayout.LayoutParams(dp(240), dp(56)))
        root.addView(hint)
        setContentView(root)
        applyFont(root,
            Typeface.createFromAsset(assets, "fonts/Vazirmatn-Regular.ttf"),
            Typeface.createFromAsset(assets, "fonts/Vazirmatn-Bold.ttf"))

        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
        handleIntent(intent)

        if (Build.VERSION.SDK_INT >= 33) {
            registerReceiver(downloadReceiver, IntentFilter(DownloadManager.ACTION_DOWNLOAD_COMPLETE), Context.RECEIVER_EXPORTED)
        } else {
            registerReceiver(downloadReceiver, IntentFilter(DownloadManager.ACTION_DOWNLOAD_COMPLETE))
        }
        UpdateChecker.check(this) { info ->
            runOnUiThread {
                updateBtn.text = "نسخه جدید ${info.version} موجود است — دانلود و نصب"
                updateBtn.visibility = View.VISIBLE
                updateBtn.setOnClickListener { startUpdate(info) }
            }
        }
    }

    private fun startUpdate(info: UpdateInfo) {
        if (Build.VERSION.SDK_INT >= 26 && !packageManager.canRequestPackageInstalls()) {
            Toast.makeText(this, "اجازه نصب برنامه از این منبع را فعال کنید و دوباره بزنید", Toast.LENGTH_LONG).show()
            startActivity(
                Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:$packageName"))
            )
            return
        }
        val dm = getSystemService(Context.DOWNLOAD_SERVICE) as DownloadManager
        val req = DownloadManager.Request(Uri.parse(info.apkUrl))
            .setTitle("ShareNet ${info.version}")
            .setMimeType("application/vnd.android.package-archive")
            .setNotificationVisibility(DownloadManager.Request.VISIBILITY_VISIBLE_NOTIFY_COMPLETED)
            .setDestinationInExternalFilesDir(this, null, "ShareNet-update.apk")
        downloadId = dm.enqueue(req)
        updateBtn.text = "در حال دانلود…"
        updateBtn.isEnabled = false
    }

    override fun onDestroy() {
        try { unregisterReceiver(downloadReceiver) } catch (_: Exception) {}
        super.onDestroy()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleIntent(intent)
    }

    private fun openDeveloperSettings() {
        try {
            startActivity(Intent(Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS))
        } catch (e: Exception) {
            try { startActivity(Intent(Settings.ACTION_DEVICE_INFO_SETTINGS)) }
            catch (e2: Exception) { startActivity(Intent(Settings.ACTION_SETTINGS)) }
        }
    }

    private fun handleIntent(i: Intent?) {
        if (i?.getBooleanExtra("autostart", false) == true && ProxyService.server == null &&
            ProxyService.usbDebuggingOn(this)) {
            ProxyService.start(this)
        }
    }

    override fun onResume() {
        super.onResume()
        handler.post(ticker)
    }

    override fun onPause() {
        handler.removeCallbacks(ticker)
        super.onPause()
    }

    private fun refresh() {
        val adbOn = ProxyService.usbDebuggingOn(this)
        if (!adbOn && ProxyService.server != null) ProxyService.stop(this)
        val vis = if (adbOn) View.VISIBLE else View.GONE
        gate.visibility = if (adbOn) View.GONE else View.VISIBLE
        for (v in listOf<View>(title, sub, status, stats, button, hint)) v.visibility = vis
        if (!adbOn) return
        val s = ProxyService.server
        val running = s != null
        status.text = if (running) "فعال" else "غیرفعال"
        status.setTextColor(Color.parseColor(if (running) "#3DDC97" else "#FF6B6B"))
        stats.text = if (s != null) {
            "اتصال‌های فعال: ${s.activeConnections.get()}\n" +
                "آپلود: ${fmt(s.bytesUp.get())}   دانلود: ${fmt(s.bytesDown.get())}"
        } else "پروکسی روی پورت ${ProxyService.PORT} متوقف است"
        button.text = if (running) "توقف" else "شروع"
        button.background = GradientDrawable().apply {
            cornerRadius = dp(28).toFloat()
            setColor(Color.parseColor(if (running) "#2A3350" else "#5B6CFF"))
        }
    }

    private fun fmt(b: Long): String = when {
        b < 1024 -> "$b B"
        b < 1024 * 1024 -> "${b / 1024} KB"
        b < 1024L * 1024 * 1024 -> String.format("%.1f MB", b / 1048576.0)
        else -> String.format("%.2f GB", b / 1073741824.0)
    }
}
