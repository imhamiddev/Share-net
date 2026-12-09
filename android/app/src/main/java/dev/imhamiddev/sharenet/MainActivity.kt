package dev.imhamiddev.sharenet

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.res.Configuration
import android.content.pm.PackageManager
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.Settings
import android.view.Gravity
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.animation.DecelerateInterpolator
import android.view.animation.OvershootInterpolator
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast

class MainActivity : Activity() {

    // ---- palette: white + orange
    private val cOrange = Color.parseColor("#FF7A1A")
    private val cOrangeHi = Color.parseColor("#FFA040")
    private val cOrangeLo = Color.parseColor("#FF6200")
    // theme colours: set in applyTheme() (light / dark)
    private var dark = false
    private var cBg = Color.WHITE
    private var cSurface = Color.WHITE
    private var cText = Color.parseColor("#1F2330")
    private var cMute = Color.parseColor("#7C8190")
    private var cDim = Color.parseColor("#A0A4B0")
    private var cCard = Color.parseColor("#FFF6EE")
    private var cLine = Color.parseColor("#F6E4D4")
    private var cSoft = Color.parseColor("#FFE9D6")

    private lateinit var orb: OrbView
    private lateinit var titleView: TextView
    private lateinit var subView: TextView
    private lateinit var mainGroup: LinearLayout
    private lateinit var statsCard: LinearLayout
    private lateinit var hintView: TextView
    private lateinit var gateCard: LinearLayout
    private lateinit var batteryCard: LinearLayout
    private lateinit var updateCard: LinearLayout
    private lateinit var updateText: TextView
    private lateinit var updateAction: TextView
    private lateinit var statDown: TextView
    private lateinit var statUp: TextView
    private lateinit var statConn: TextView

    private var updating = false
    private var lastRunning: Boolean? = null
    private var lastGate: Boolean? = null

    private val handler = Handler(Looper.getMainLooper())
    private val ticker = object : Runnable {
        override fun run() {
            refresh()
            handler.postDelayed(this, 1000)
        }
    }

    private fun applyTheme() {
        val pref = getSharedPreferences("ui", Context.MODE_PRIVATE).getInt("theme", 0) // 0 auto, 1 light, 2 dark
        val sysDark = (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
        dark = when (pref) { 1 -> false; 2 -> true; else -> sysDark }
        if (dark) {
            cBg = Color.parseColor("#14100D"); cSurface = Color.parseColor("#1D1713")
            cText = Color.parseColor("#F5EFE9"); cMute = Color.parseColor("#A89F96"); cDim = Color.parseColor("#7D756D")
            cCard = Color.parseColor("#241B14"); cLine = Color.parseColor("#3A2A1D"); cSoft = Color.parseColor("#3D2616")
        } else {
            cBg = Color.WHITE; cSurface = Color.WHITE
            cText = Color.parseColor("#1F2330"); cMute = Color.parseColor("#7C8190"); cDim = Color.parseColor("#A0A4B0")
            cCard = Color.parseColor("#FFF6EE"); cLine = Color.parseColor("#F6E4D4"); cSoft = Color.parseColor("#FFE9D6")
        }
    }

    private fun toggleTheme() {
        getSharedPreferences("ui", Context.MODE_PRIVATE).edit().putInt("theme", if (dark) 1 else 2).apply()
        recreate()
    }

    // ------------------------------------------------------------------ helpers
    private fun dp(v: Int) = (v * resources.displayMetrics.density).toInt()

    private fun rounded(color: Int, radiusDp: Int, strokeColor: Int? = null): GradientDrawable =
        GradientDrawable().apply {
            cornerRadius = dp(radiusDp).toFloat()
            setColor(color)
            if (strokeColor != null) setStroke(dp(1), strokeColor)
        }

    private fun orangeGradient(radiusDp: Int): GradientDrawable =
        GradientDrawable(GradientDrawable.Orientation.TL_BR, intArrayOf(cOrangeHi, cOrangeLo)).apply {
            cornerRadius = dp(radiusDp).toFloat()
        }

    private fun label(text: String, sp: Float, color: Int, bold: Boolean = false, gravity: Int = Gravity.CENTER): TextView =
        TextView(this).apply {
            this.text = text
            textSize = sp
            setTextColor(color)
            if (bold) typeface = Typeface.DEFAULT_BOLD
            this.gravity = gravity
            setLineSpacing(0f, 1.25f)
        }

    /** Press feedback: shrinks a little on touch and springs back. Clicks still go through. */
    private fun pressable(v: View) {
        v.setOnTouchListener { view, e ->
            when (e.actionMasked) {
                MotionEvent.ACTION_DOWN ->
                    view.animate().scaleX(0.96f).scaleY(0.96f).setDuration(100).setInterpolator(DecelerateInterpolator()).start()
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL ->
                    view.animate().scaleX(1f).scaleY(1f).setDuration(320).setInterpolator(OvershootInterpolator(2.6f)).start()
            }
            false
        }
    }

    private fun primaryButton(text: String, onClick: () -> Unit): TextView =
        label(text, 15f, Color.WHITE, bold = true).apply {
            background = orangeGradient(16)
            elevation = dp(6).toFloat()
            isClickable = true
            setOnClickListener { onClick() }
            pressable(this)
        }

    private fun softButton(text: String, onClick: () -> Unit): TextView =
        label(text, 13f, cOrangeLo, bold = true).apply {
            background = rounded(cSoft, 12)
            setPadding(dp(14), dp(8), dp(14), dp(8))
            isClickable = true
            setOnClickListener { onClick() }
            pressable(this)
        }

    private fun lp(w: Int, h: Int, top: Int = 0, bottom: Int = 0) =
        LinearLayout.LayoutParams(w, h).apply { topMargin = dp(top); bottomMargin = dp(bottom) }

    private fun swapText(tv: TextView, text: String) {
        if (tv.text.toString() == text) return
        if (!tv.isShown) { tv.text = text; return }
        tv.animate().alpha(0f).translationY(dp(6).toFloat()).setDuration(120).withEndAction {
            tv.text = text
            tv.translationY = -dp(6).toFloat()
            tv.animate().alpha(1f).translationY(0f).setDuration(200).start()
        }.start()
    }

    private fun setShown(v: View, show: Boolean) {
        if (show) {
            if (v.visibility == View.VISIBLE && v.alpha == 1f) return
            v.animate().cancel()
            if (v.visibility != View.VISIBLE) {
                v.alpha = 0f
                v.translationY = dp(14).toFloat()
                v.visibility = View.VISIBLE
            }
            v.animate().alpha(1f).translationY(0f).setDuration(280).setInterpolator(DecelerateInterpolator()).start()
        } else {
            if (v.visibility == View.GONE) return
            v.animate().cancel()
            v.animate().alpha(0f).translationY(dp(10).toFloat()).setDuration(180)
                .withEndAction { v.visibility = View.GONE }.start()
        }
    }

    private fun applyFont(v: View, regular: Typeface, bold: Typeface) {
        if (v is TextView) {
            v.typeface = if (v.typeface?.isBold == true) bold else regular
            // Persian text that starts with a Latin word must still be right-to-left
            v.textDirection = View.TEXT_DIRECTION_RTL
        }
        if (v is ViewGroup) for (i in 0 until v.childCount) applyFont(v.getChildAt(i), regular, bold)
    }

    // ------------------------------------------------------------------ UI
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        applyTheme()
        window.statusBarColor = cBg
        window.navigationBarColor = cBg
        var flags = 0
        if (!dark) {
            flags = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR
            if (Build.VERSION.SDK_INT >= 26) flags = flags or View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR
        }
        window.decorView.systemUiVisibility = flags

        val content = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutDirection = View.LAYOUT_DIRECTION_RTL
            setPadding(dp(22), dp(20), dp(22), dp(24))
        }

        // top bar: brand
        val top = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        top.addView(View(this).apply { background = orangeGradient(6) }, LinearLayout.LayoutParams(dp(12), dp(12)).apply { marginStart = dp(8) })
        top.addView(label("ShareNet", 20f, cText, bold = true))
        top.addView(View(this), LinearLayout.LayoutParams(0, 1, 1f))
        top.addView(ThemeToggle(this, dark).apply { setOnClickListener { toggleTheme() } })
        content.addView(top, lp(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, bottom = 6))

        // update banner
        updateText = label("", 13f, cText, bold = true, gravity = Gravity.START or Gravity.CENTER_VERTICAL)
        updateAction = softButton("بروزرسانی") {}
        updateCard = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = rounded(cCard, 16, cLine)
            setPadding(dp(16), dp(10), dp(10), dp(10))
            visibility = View.GONE
            addView(updateText, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
            addView(updateAction)
        }
        content.addView(updateCard, lp(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, top = 8, bottom = 4))

        // main group
        orb = OrbView(this, dark).apply {
            setOnClickListener {
                if (ProxyService.server != null) ProxyService.stop(this@MainActivity)
                else if (ProxyService.usbDebuggingOn(this@MainActivity)) startWithCableCheck()
                handler.postDelayed({ refresh() }, 250)
            }
        }
        titleView = label("خاموشه", 28f, cText, bold = true)
        subView = label("", 14f, cMute)
        statDown = label("۰", 16f, cText, bold = true)
        statUp = label("۰", 16f, cText, bold = true)
        statConn = label("۰", 16f, cText, bold = true)
        fun stat(valueView: TextView, name: String) = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER
            addView(valueView)
            addView(label(name, 11f, cMute))
        }
        statsCard = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            background = rounded(cCard, 18, cLine)
            setPadding(dp(8), dp(14), dp(8), dp(14))
            visibility = View.GONE
            addView(stat(statDown, "دانلود"), LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
            addView(stat(statUp, "آپلود"), LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
            addView(stat(statConn, "اتصال"), LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        }
        hintView = label("گوشی رو با کابل به کامپیوتر وصل کن", 13f, cMute)

        mainGroup = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            addView(orb, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            addView(titleView, lp(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT, top = 2))
            addView(subView, lp(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT, top = 4, bottom = 22))
            addView(statsCard, lp(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
            addView(hintView, lp(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT, top = 6))
        }
        content.addView(mainGroup, lp(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, top = 6))

        // USB debugging gate
        val gateBadge = label("!", 26f, cOrangeLo, bold = true).apply { background = rounded(cSoft, 28) }
        gateCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            background = rounded(cCard, 22, cLine)
            setPadding(dp(22), dp(26), dp(22), dp(22))
            visibility = View.GONE
            addView(gateBadge, LinearLayout.LayoutParams(dp(56), dp(56)))
            addView(label("USB debugging خاموشه", 20f, cText, bold = true), lp(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT, top = 14))
            addView(
                label(
                    "بدون اون، ShareNet کار نمی‌کنه. خیلی ساده روشنش می‌کنی:\n\n" +
                        "۱) توی «درباره گوشی» روی «شماره بیلد» ۷ بار بزن\n" +
                        "۲) وارد «گزینه‌های توسعه‌دهنده» شو\n" +
                        "۳) USB debugging رو روشن کن",
                    14f, cMute, gravity = Gravity.START
                ),
                lp(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, top = 8, bottom = 18)
            )
            addView(primaryButton("باز کردن تنظیمات") { openDeveloperSettings() }, lp(ViewGroup.LayoutParams.MATCH_PARENT, dp(50)))
        }
        content.addView(gateCard, lp(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, top = 24))

        // battery / background card
        batteryCard = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = rounded(cSurface, 18, cLine)
            elevation = dp(2).toFloat()
            setPadding(dp(18), dp(16), dp(18), dp(16))
            visibility = View.GONE
            addView(label("وسط کار قطع نشه", 15f, cText, bold = true, gravity = Gravity.START))
            addView(
                label(
                    "با قفل شدن گوشی، اندروید ممکنه برنامه رو ببنده. محدودیت باتری رو برای ShareNet بردار تا همیشه روشن بمونه.",
                    12.5f, cMute, gravity = Gravity.START
                ),
                lp(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, top = 4)
            )
            addView(
                label(
                    "گوشی شیائومی، اوپو، وان‌پلاس یا سامسونگ داری؟ توی تنظیمات برنامه، «اجرای خودکار» رو هم روشن کن.",
                    11.5f, Color.parseColor("#A0A4B0"), gravity = Gravity.START
                ),
                lp(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, top = 6, bottom = 12)
            )
            addView(primaryButton("برداشتن محدودیت") { askBatteryExemption() }, lp(ViewGroup.LayoutParams.MATCH_PARENT, dp(46)))
        }
        content.addView(batteryCard, lp(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, top = 22))

        val scroll = ScrollView(this).apply {
            isFillViewport = true
            overScrollMode = View.OVER_SCROLL_NEVER
            setBackgroundColor(cBg)
            addView(content, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
        }
        setContentView(scroll)
        applyFont(
            scroll,
            Typeface.createFromAsset(assets, "fonts/Vazirmatn-Regular.ttf"),
            Typeface.createFromAsset(assets, "fonts/Vazirmatn-Bold.ttf")
        )

        // entrance: the top-level blocks glide in one after another
        for (i in 0 until content.childCount) {
            val v = content.getChildAt(i)
            if (v.visibility != View.VISIBLE) continue
            v.alpha = 0f
            v.translationY = dp(18).toFloat()
            v.animate().alpha(1f).translationY(0f).setStartDelay(60L * i).setDuration(420)
                .setInterpolator(DecelerateInterpolator()).start()
        }

        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
        handleIntent(intent)

        UpdateChecker.check(this) { info ->
            runOnUiThread {
                updateText.text = "نسخه ${info.version} اومده"
                updateAction.setOnClickListener { startUpdate(info) }
                setShown(updateCard, true)
            }
        }
    }

    private fun startUpdate(info: UpdateInfo) {
        if (Build.VERSION.SDK_INT >= 26 && !packageManager.canRequestPackageInstalls()) {
            Toast.makeText(this, "اجازه نصب از این منبع رو روشن کن و دوباره بزن", Toast.LENGTH_LONG).show()
            startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:$packageName")))
            return
        }
        if (updating) return
        updating = true
        updateAction.isEnabled = false
        updateAction.text = "۰٪"
        UpdateChecker.downloadAndInstall(
            this, info,
            onProgress = { pct ->
                runOnUiThread { updateAction.text = if (pct >= 100) "نصب…" else fa(pct.toLong()) + "٪" }
            },
            onError = { msg ->
                runOnUiThread {
                    updating = false
                    updateAction.isEnabled = true
                    updateAction.text = "بروزرسانی"
                    Toast.makeText(this, msg, Toast.LENGTH_LONG).show()
                }
            }
        )
    }

    override fun onDestroy() {
        // no delayed refresh may touch the views of a screen that is gone
        handler.removeCallbacksAndMessages(null)
        super.onDestroy()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleIntent(intent)
    }

    /** Sharing only works through the USB cable, so say so instead of starting with nothing plugged in. */
    private fun startWithCableCheck() {
        if (ProxyService.usbCableConnected(this)) {
            ProxyService.start(this)
            return
        }
        android.app.AlertDialog.Builder(this)
            .setTitle("کابل وصل نیست")
            .setMessage("گوشی با کابل USB به کامپیوتر وصل نیست. اول کابل رو وصل کن و بعد دوباره دکمه رو بزن.")
            .setPositiveButton("باشه", null)
            // some phones do not report the cable state; let the user go on anyway
            .setNegativeButton("به هر حال شروع کن") { _, _ ->
                ProxyService.start(this)
                handler.postDelayed({ refresh() }, 250)
            }
            .show()
    }

    private fun openDeveloperSettings() {
        try {
            startActivity(Intent(Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS))
        } catch (e: Exception) {
            try { startActivity(Intent(Settings.ACTION_DEVICE_INFO_SETTINGS)) }
            catch (e2: Exception) { startActivity(Intent(Settings.ACTION_SETTINGS)) }
        }
    }

    private fun batteryExempt(): Boolean {
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        return pm.isIgnoringBatteryOptimizations(packageName)
    }

    private fun askBatteryExemption() {
        try {
            startActivity(
                Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName"))
            )
        } catch (e: Exception) {
            try { startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)) }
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
        // the system installer was closed without installing: let the user try again
        if (updating && updateAction.text.toString() == "نصب…") {
            updating = false
            updateAction.isEnabled = true
            updateAction.text = "بروزرسانی"
        }
        handler.post(ticker)
    }

    override fun onPause() {
        handler.removeCallbacks(ticker)
        super.onPause()
    }

    private fun refresh() {
        val adbOn = ProxyService.usbDebuggingOn(this)
        if (!adbOn && ProxyService.server != null) ProxyService.stop(this)

        val gate = !adbOn
        if (lastGate != gate) {
            lastGate = gate
            setShown(gateCard, gate)
            setShown(mainGroup, !gate)
        }
        // the card shows only while Android may still kill us in the background
        setShown(batteryCard, adbOn && !batteryExempt())
        if (!adbOn) return

        val s = ProxyService.server
        val running = s != null
        if (lastRunning != running) {
            lastRunning = running
            orb.setOn(running)
            setShown(statsCard, running)
            setShown(hintView, !running)
        }
        swapText(titleView, if (running) "روشنه" else "خاموشه")
        swapText(subView, if (running) "کامپیوتر می‌تونه از اینترنت گوشی استفاده کنه" else "برای شروع روی دکمه بزن")
        titleView.setTextColor(if (running) cOrangeLo else cText)
        if (s != null) {
            statDown.text = fmt(s.bytesDown.get())
            statUp.text = fmt(s.bytesUp.get())
            statConn.text = fa(s.activeConnections.get().toLong())
        }
    }

    private fun fa(n: Long): String =
        n.toString().map { if (it in '0'..'9') ('۰' + (it - '0')) else it }.joinToString("")

    private fun fmt(b: Long): String = when {
        b < 1024 -> "${fa(b)} B"
        b < 1024 * 1024 -> "${fa(b / 1024)} KB"
        b < 1024L * 1024 * 1024 -> String.format(java.util.Locale.US, "%.1f MB", b / 1048576.0)
        else -> String.format(java.util.Locale.US, "%.2f GB", b / 1073741824.0)
    }
}
