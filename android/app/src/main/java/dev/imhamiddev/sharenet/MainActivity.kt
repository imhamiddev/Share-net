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
import android.os.SystemClock
import android.provider.Settings
import android.transition.TransitionManager
import android.view.Gravity
import android.animation.ObjectAnimator
import android.animation.PropertyValuesHolder
import android.animation.StateListAnimator
import android.view.View
import android.view.ViewGroup
import android.view.animation.DecelerateInterpolator
import android.view.animation.OvershootInterpolator
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import org.json.JSONObject
import java.net.HttpURLConnection
import java.net.URL
import java.util.Locale

class MainActivity : Activity() {

    // ---- design: near-black surfaces, one orange accent (light theme uses the same layout)
    private val cAcc = Color.parseColor("#FF7A1A")
    private val cOnAcc = Color.parseColor("#190C00")
    private val cAccSoft = Color.argb(40, 255, 122, 26)
    private var dark = true
    private var cBg = Color.BLACK
    private var cCard = Color.BLACK
    private var cLine = Color.BLACK
    private var cText = Color.WHITE
    private var cMute = Color.GRAY
    private var cDim = Color.GRAY
    private var cSoft = Color.BLACK
    private var cInset = Color.BLACK
    private val cErr = Color.parseColor("#FF9C8A")

    private lateinit var regularTf: Typeface
    private lateinit var boldTf: Typeface

    private lateinit var orb: OrbView
    private lateinit var statusChip: TextView
    private lateinit var timerView: TextView
    private lateinit var subView: TextView
    private lateinit var mainGroup: LinearLayout
    private lateinit var hintView: TextView
    private lateinit var gateCard: LinearLayout
    private lateinit var batteryCard: LinearLayout
    private lateinit var updateCard: LinearLayout
    private lateinit var updateText: TextView
    private lateinit var updateAction: TextView
    private lateinit var flagBox: TextView
    private lateinit var ipCountryView: TextView
    private lateinit var ipTextView: TextView
    private lateinit var downView: TextView
    private lateinit var upView: TextView

    // statistics page
    private lateinit var chart: BarChartView
    private lateinit var weekTotalView: TextView
    private lateinit var stToday: TextView
    private lateinit var stWeek: TextView
    private lateinit var stAll: TextView
    private lateinit var stSessions: TextView

    // settings page
    private lateinit var batteryStatus: TextView
    private lateinit var batteryButton: TextView

    private lateinit var navBar: LinearLayout
    private val navItems = ArrayList<LinearLayout>()
    private val pages = ArrayList<View>()
    private var tab = 0

    private var updating = false
    private var lastRunning: Boolean? = null
    private var lastGate: Boolean? = null
    private var lastStatsAt = 0L
    private var exempt = false

    // the public IP the computer will appear with (the phone's own IP), and its country
    private var ipText = ""
    private var ipCountry = ""
    private var ipCc = ""
    private var ipFetchedAt = 0L
    private var ipBusy = false
    private var ipSession: Socks5Server? = null
    private lateinit var refreshBtn: View

    // live speed
    private var rateServer: Socks5Server? = null
    private var rateUp = 0L
    private var rateDown = 0L
    private var rateT = 0L

    private val handler = Handler(Looper.getMainLooper())
    private val ticker = object : Runnable {
        override fun run() {
            refresh()
            handler.postDelayed(this, 1000)
        }
    }

    private fun applyTheme() {
        // 1 light, 2 dark, 3 follow the phone; nothing chosen yet = dark (the design is dark first)
        val pref = getSharedPreferences("ui", Context.MODE_PRIVATE).getInt("theme", 0)
        val sysDark = (resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK) == Configuration.UI_MODE_NIGHT_YES
        dark = when (pref) { 1 -> false; 3 -> sysDark; else -> true }
        if (dark) {
            cBg = Color.parseColor("#0A0A0B"); cCard = Color.parseColor("#141415"); cLine = Color.parseColor("#242427")
            cText = Color.parseColor("#FFFFFF"); cMute = Color.parseColor("#8E8E93"); cDim = Color.parseColor("#5C5C61")
            cSoft = Color.parseColor("#1D1D20"); cInset = Color.parseColor("#0C0C0D")
        } else {
            cBg = Color.parseColor("#F5F5F7"); cCard = Color.WHITE; cLine = Color.parseColor("#E6E6EA")
            cText = Color.parseColor("#141416"); cMute = Color.parseColor("#6F6F76"); cDim = Color.parseColor("#A4A4AB")
            cSoft = Color.parseColor("#EDEDF0"); cInset = Color.parseColor("#F2F2F5")
        }
    }

    private fun setThemePref(v: Int) {
        getSharedPreferences("ui", Context.MODE_PRIVATE).edit().putInt("theme", v).apply()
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

    private fun circleBg(color: Int): GradientDrawable =
        GradientDrawable().apply { shape = GradientDrawable.OVAL; setColor(color) }

    private fun label(text: String, sp: Float, color: Int, bold: Boolean = false, gravity: Int = Gravity.CENTER): TextView =
        TextView(this).apply {
            this.text = text
            textSize = sp
            setTextColor(color)
            if (bold) typeface = Typeface.DEFAULT_BOLD
            this.gravity = gravity
            setLineSpacing(0f, 1.25f)
        }

    private fun icon(res: Int, color: Int, sizeDp: Int): ImageView =
        ImageView(this).apply {
            setImageResource(res)
            setColorFilter(color)
            layoutParams = LinearLayout.LayoutParams(dp(sizeDp), dp(sizeDp))
        }

    /** A round badge with an icon in it. */
    private fun iconCircle(res: Int, iconColor: Int, bg: Int, sizeDp: Int, iconDp: Int): FrameLayout =
        FrameLayout(this).apply {
            background = circleBg(bg)
            addView(
                ImageView(this@MainActivity).apply { setImageResource(res); setColorFilter(iconColor) },
                FrameLayout.LayoutParams(dp(iconDp), dp(iconDp), Gravity.CENTER)
            )
            layoutParams = LinearLayout.LayoutParams(dp(sizeDp), dp(sizeDp))
        }

    /** Press feedback: shrinks a little on touch and springs back. Clicks still go through. */
    private fun pressable(v: View) {
        v.isFocusable = true
        fun scale(target: Float) = ObjectAnimator.ofPropertyValuesHolder(
            v, PropertyValuesHolder.ofFloat(View.SCALE_X, target), PropertyValuesHolder.ofFloat(View.SCALE_Y, target)
        )
        v.stateListAnimator = StateListAnimator().apply {
            addState(intArrayOf(android.R.attr.state_pressed, android.R.attr.state_enabled), scale(0.96f).apply {
                duration = 100
                interpolator = DecelerateInterpolator()
            })
            addState(intArrayOf(), scale(1f).apply {
                duration = 300
                interpolator = OvershootInterpolator(2f)
            })
        }
    }

    private fun primaryButton(text: String, onClick: () -> Unit): TextView =
        label(text, 15f, cOnAcc, bold = true).apply {
            background = rounded(cAcc, 30)
            isClickable = true
            setOnClickListener { onClick() }
            pressable(this)
        }

    private fun softButton(text: String, onClick: () -> Unit): TextView =
        label(text, 13f, cAcc, bold = true).apply {
            background = rounded(cSoft, 30)
            setPadding(dp(16), dp(9), dp(16), dp(9))
            isClickable = true
            setOnClickListener { onClick() }
            pressable(this)
        }

    private fun card(radiusDp: Int = 26): LinearLayout =
        LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            background = rounded(cCard, radiusDp, cLine)
        }

    private fun lp(w: Int, h: Int, top: Int = 0, bottom: Int = 0) =
        LinearLayout.LayoutParams(w, h).apply { topMargin = dp(top); bottomMargin = dp(bottom) }

    private val MATCH = ViewGroup.LayoutParams.MATCH_PARENT
    private val WRAP = ViewGroup.LayoutParams.WRAP_CONTENT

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

    private fun page(content: View): ScrollView =
        ScrollView(this).apply {
            isFillViewport = true
            overScrollMode = View.OVER_SCROLL_NEVER
            setBackgroundColor(cBg)
            addView(content, FrameLayout.LayoutParams(MATCH, WRAP))
        }

    private fun pageColumn(): LinearLayout =
        LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            layoutDirection = View.LAYOUT_DIRECTION_RTL
            setPadding(dp(20), dp(18), dp(20), dp(20))
        }

    private fun title(text: String): TextView =
        label(text, 22f, cText, bold = true, gravity = Gravity.START or Gravity.CENTER_VERTICAL)

    private fun flagEmoji(cc: String): String {
        if (cc.length != 2) return ""
        val a = cc.uppercase(Locale.US)
        if (a[0] !in 'A'..'Z' || a[1] !in 'A'..'Z') return ""
        return String(Character.toChars(0x1F1E6 + (a[0] - 'A'))) + String(Character.toChars(0x1F1E6 + (a[1] - 'A')))
    }

    private fun clock(ms: Long): String {
        val s = (ms / 1000).coerceAtLeast(0)
        return String.format(Locale.US, "%02d:%02d:%02d", s / 3600, (s % 3600) / 60, s % 60)
    }

    private fun clockShort(secs: Long): String =
        String.format(Locale.US, "%d:%02d:%02d", secs / 3600, (secs % 3600) / 60, secs % 60)

    // ------------------------------------------------------------------ UI
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        applyTheme()
        regularTf = Typeface.createFromAsset(assets, "fonts/Vazirmatn-Regular.ttf")
        boldTf = Typeface.createFromAsset(assets, "fonts/Vazirmatn-Bold.ttf")
        window.statusBarColor = cBg
        window.navigationBarColor = cBg
        var flags = 0
        if (!dark) {
            flags = View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR
            if (Build.VERSION.SDK_INT >= 26) flags = flags or View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR
        }
        window.decorView.systemUiVisibility = flags

        val home = buildHome()
        val stats = buildStats()
        val settings = buildSettings()
        pages.add(home); pages.add(stats); pages.add(settings)

        val host = FrameLayout(this)
        for ((i, p) in pages.withIndex()) {
            p.visibility = if (i == 0) View.VISIBLE else View.GONE
            host.addView(p, FrameLayout.LayoutParams(MATCH, MATCH))
        }

        navBar = buildNav()
        val navWrap = FrameLayout(this).apply {
            setBackgroundColor(cBg)
            setPadding(dp(16), dp(4), dp(16), dp(12))
            addView(navBar, FrameLayout.LayoutParams(WRAP, WRAP, Gravity.CENTER_HORIZONTAL))
        }

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(cBg)
            addView(host, LinearLayout.LayoutParams(MATCH, 0, 1f))
            addView(navWrap, LinearLayout.LayoutParams(MATCH, WRAP))
        }
        setContentView(root)
        applyFont(root, regularTf, boldTf)
        // numbers and addresses always read left to right
        timerView.textDirection = View.TEXT_DIRECTION_LTR
        ipTextView.textDirection = View.TEXT_DIRECTION_LTR
        downView.textDirection = View.TEXT_DIRECTION_LTR
        upView.textDirection = View.TEXT_DIRECTION_LTR
        for (tv in listOf(stToday, stWeek, stAll, stSessions, weekTotalView)) {
            tv.textDirection = View.TEXT_DIRECTION_LTR
        }
        selectTab(0, false)

        // entrance: the top-level blocks of the home page glide in one after another
        val homeCol = (home.getChildAt(0) as LinearLayout)
        for (i in 0 until homeCol.childCount) {
            val v = homeCol.getChildAt(i)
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
        if (savedInstanceState == null) handleIntent(intent)

        UpdateChecker.check(this) { info ->
            runOnUiThread {
                if (isDestroyed || isFinishing) return@runOnUiThread
                updateText.text = getString(R.string.update_available, info.version)
                updateAction.setOnClickListener { startUpdate(info) }
                setShown(updateCard, true)
            }
        }
    }

    // ---- bottom navigation pill
    private fun buildNav(): LinearLayout {
        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            layoutDirection = View.LAYOUT_DIRECTION_RTL
            gravity = Gravity.CENTER
            background = rounded(cCard, 34, cLine)
            setPadding(dp(8), dp(8), dp(8), dp(8))
        }
        val icons = intArrayOf(R.drawable.ic_home, R.drawable.ic_stats, R.drawable.ic_settings)
        val names = arrayOf("خانه", "آمار", "تنظیمات")
        for (i in 0..2) {
            val item = LinearLayout(this).apply {
                orientation = LinearLayout.HORIZONTAL
                gravity = Gravity.CENTER
                isClickable = true
                isFocusable = true
                contentDescription = names[i]
                setPadding(dp(14), 0, dp(14), 0)
                setOnClickListener { selectTab(i, true) }
                addView(icon(icons[i], cMute, 22).apply { tag = "icon" })
                addView(
                    label(names[i], 13f, cOnAcc, bold = true).apply {
                        tag = "label"
                        visibility = View.GONE
                    },
                    LinearLayout.LayoutParams(WRAP, WRAP).apply { marginStart = dp(8) }
                )
            }
            pressable(item)
            navItems.add(item)
            bar.addView(item, LinearLayout.LayoutParams(WRAP, dp(48)).apply { marginStart = dp(2); marginEnd = dp(2) })
        }
        return bar
    }

    private fun styleNav() {
        for ((i, item) in navItems.withIndex()) {
            val active = i == tab
            item.isSelected = active
            item.background = if (active) rounded(cAcc, 30) else null
            val ic = item.findViewWithTag<ImageView>("icon")
            ic?.setColorFilter(if (active) cOnAcc else cMute)
            val lb = item.findViewWithTag<TextView>("label")
            lb?.visibility = if (active) View.VISIBLE else View.GONE
        }
    }

    private fun selectTab(i: Int, animate: Boolean) {
        if (animate && i == tab) return
        if (animate) TransitionManager.beginDelayedTransition(navBar)
        tab = i
        styleNav()
        for ((k, p) in pages.withIndex()) {
            if (k == i) {
                p.visibility = View.VISIBLE
                if (animate) {
                    p.alpha = 0f
                    p.translationY = dp(8).toFloat()
                    p.animate().alpha(1f).translationY(0f).setDuration(220)
                        .setInterpolator(DecelerateInterpolator()).start()
                } else {
                    p.alpha = 1f
                }
            } else {
                p.animate().cancel()
                p.visibility = View.GONE
            }
        }
        if (i == 0 && animate) {
            rateServer = null
            refresh()
        }
        if (i == 1) fillStats()
        if (i == 2) fillSettings()
    }

    // ---- home
    private fun buildHome(): ScrollView {
        val content = pageColumn()

        // top bar: brand + theme switch
        val top = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
        }
        top.addView(
            iconCircle(R.drawable.ic_bolt, cOnAcc, cAcc, 34, 18),
            LinearLayout.LayoutParams(dp(34), dp(34)).apply { marginEnd = dp(10) }
        )
        top.addView(label("ShareNet", 19f, cText, bold = true))
        content.addView(top, lp(MATCH, WRAP, bottom = 6))

        // update banner
        updateText = label("", 13f, cText, bold = true, gravity = Gravity.START or Gravity.CENTER_VERTICAL)
        updateAction = softButton("بروزرسانی") {}
        updateCard = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = rounded(cCard, 26, cLine)
            setPadding(dp(18), dp(10), dp(10), dp(10))
            visibility = View.GONE
            addView(updateText, LinearLayout.LayoutParams(0, WRAP, 1f))
            addView(updateAction)
        }
        content.addView(updateCard, lp(MATCH, WRAP, top = 8, bottom = 4))

        // ---- main group
        // card: flag + country + IP (shows the phone's state while sharing is off)
        flagBox = label("●", 22f, cDim).apply { background = circleBg(cSoft) }
        ipCountryView = label("ShareNet", 15f, cText, bold = true, gravity = Gravity.START)
        ipTextView = label("", 12f, cMute, gravity = Gravity.START)
        refreshBtn = iconCircle(R.drawable.ic_refresh, cAcc, cSoft, 46, 20).apply {
            isFocusable = true
            contentDescription = "تازه‌سازی آی‌پی"
            isClickable = true
            setOnClickListener { fetchIpInfo(true) }
            pressable(this)
        }
        val infoCard = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = rounded(cCard, 40, cLine)
            setPadding(dp(12), dp(11), dp(12), dp(11))
            addView(flagBox, LinearLayout.LayoutParams(dp(46), dp(46)).apply { marginEnd = dp(12) })
            addView(
                LinearLayout(this@MainActivity).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(ipCountryView)
                    addView(ipTextView)
                },
                LinearLayout.LayoutParams(0, WRAP, 1f)
            )
            addView(refreshBtn)
        }

        statusChip = label("خاموشه", 13.5f, cMute, bold = true).apply {
            background = rounded(cSoft, 30)
            setPadding(dp(18), dp(7), dp(18), dp(7))
        }
        timerView = label(getString(R.string.timer_zero), 52f, cDim, bold = true)
        orb = OrbView(this, dark).apply {
            setOnClickListener {
                if (ProxyService.server != null) ProxyService.stop(this@MainActivity)
                else if (ProxyService.usbDebuggingOn(this@MainActivity)) startWithCableCheck()
                handler.postDelayed({ refresh() }, 250)
            }
        }
        subView = label("", 13f, cMute)

        downView = label("0 B/s", 15f, cText, bold = true, gravity = Gravity.START)
        upView = label("0 B/s", 15f, cText, bold = true, gravity = Gravity.START)
        fun rateCell(res: Int, name: String, value: TextView) = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER
            addView(iconCircle(res, cAcc, cAccSoft, 36, 18), LinearLayout.LayoutParams(dp(36), dp(36)).apply { marginEnd = dp(10) })
            addView(
                LinearLayout(this@MainActivity).apply {
                    orientation = LinearLayout.VERTICAL
                    addView(label(name, 11.5f, cMute, gravity = Gravity.START))
                    addView(value)
                }
            )
        }
        val speedCard = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = rounded(cCard, 30, cLine)
            setPadding(dp(8), dp(14), dp(8), dp(14))
            addView(rateCell(R.drawable.ic_down, "دانلود", downView), LinearLayout.LayoutParams(0, WRAP, 1f))
            addView(View(this@MainActivity).apply { setBackgroundColor(cLine) }, LinearLayout.LayoutParams(dp(1), dp(36)))
            addView(rateCell(R.drawable.ic_up, "آپلود", upView), LinearLayout.LayoutParams(0, WRAP, 1f))
        }
        hintView = label("گوشی رو با کابل به کامپیوتر وصل کن", 12.5f, cMute)

        mainGroup = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            gravity = Gravity.CENTER_HORIZONTAL
            addView(infoCard, lp(MATCH, WRAP, top = 6))
            addView(statusChip, lp(WRAP, WRAP, top = 22))
            addView(timerView, lp(WRAP, WRAP, top = 4))
            addView(orb, lp(WRAP, WRAP, top = 0))
            addView(subView, lp(WRAP, WRAP, top = 0, bottom = 18))
            addView(speedCard, lp(MATCH, WRAP))
            addView(hintView, lp(WRAP, WRAP, top = 10))
        }
        content.addView(mainGroup, lp(MATCH, WRAP, top = 2))

        // USB debugging gate
        gateCard = card(30).apply {
            gravity = Gravity.CENTER_HORIZONTAL
            setPadding(dp(22), dp(26), dp(22), dp(22))
            visibility = View.GONE
            addView(label("!", 26f, cAcc, bold = true).apply { background = circleBg(cSoft) }, LinearLayout.LayoutParams(dp(56), dp(56)))
            addView(label("USB debugging خاموشه", 20f, cText, bold = true), lp(WRAP, WRAP, top = 14))
            addView(
                label(
                    "بدون اون، ShareNet کار نمی‌کنه. خیلی ساده روشنش می‌کنی:\n\n" +
                        "۱) توی «درباره گوشی» روی «شماره بیلد» ۷ بار بزن\n" +
                        "۲) وارد «گزینه‌های توسعه‌دهنده» شو\n" +
                        "۳) USB debugging رو روشن کن",
                    14f, cMute, gravity = Gravity.START
                ),
                lp(MATCH, WRAP, top = 8, bottom = 18)
            )
            addView(primaryButton("باز کردن تنظیمات") { openDeveloperSettings() }, lp(MATCH, dp(52)))
        }
        content.addView(gateCard, lp(MATCH, WRAP, top = 24))

        // battery / background card
        batteryCard = card(26).apply {
            setPadding(dp(18), dp(16), dp(18), dp(16))
            visibility = View.GONE
            addView(label("وسط کار قطع نشه", 15f, cText, bold = true, gravity = Gravity.START))
            addView(
                label(
                    "با قفل شدن گوشی، اندروید ممکنه برنامه رو ببنده. محدودیت باتری رو برای ShareNet بردار تا همیشه روشن بمونه.",
                    12.5f, cMute, gravity = Gravity.START
                ),
                lp(MATCH, WRAP, top = 4)
            )
            addView(
                label(
                    "گوشی شیائومی، اوپو، وان‌پلاس یا سامسونگ داری؟ توی تنظیمات برنامه، «اجرای خودکار» رو هم روشن کن.",
                    11.5f, cDim, gravity = Gravity.START
                ),
                lp(MATCH, WRAP, top = 6, bottom = 12)
            )
            addView(primaryButton("تنظیمات باتری") { askBatteryExemption() }, lp(MATCH, dp(48)))
        }
        content.addView(batteryCard, lp(MATCH, WRAP, top = 16))

        return page(content)
    }

    // ---- statistics
    private fun statRow(name: String): Pair<LinearLayout, TextView> {
        val value = label("", 14f, cText, bold = true, gravity = Gravity.END or Gravity.CENTER_VERTICAL)
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(18), dp(15), dp(18), dp(15))
            addView(label(name, 14f, cMute, gravity = Gravity.START or Gravity.CENTER_VERTICAL), LinearLayout.LayoutParams(0, WRAP, 1f))
            addView(value)
        }
        return Pair(row, value)
    }

    private fun divider(): View = View(this).apply { setBackgroundColor(cLine) }

    private fun buildStats(): ScrollView {
        val col = pageColumn()
        col.addView(title("آمار"), lp(MATCH, WRAP, bottom = 18))

        // the number that matters, then the last 7 days
        weekTotalView = label("0 B", 40f, cText, bold = true, gravity = Gravity.START)
        col.addView(weekTotalView)
        col.addView(LinearLayout(this).apply {
            gravity = Gravity.CENTER_VERTICAL
            addView(icon(R.drawable.ic_clock, cMute, 16))
            addView(label("مصرف ۷ روز اخیر", 13f, cMute, gravity = Gravity.START),
                LinearLayout.LayoutParams(WRAP, WRAP).apply { marginStart = dp(6) })
        }, lp(MATCH, WRAP, bottom = 14))
        chart = BarChartView(this, cAcc, cSoft, cLine, cText, cMute, regularTf, boldTf)
        col.addView(chart, lp(MATCH, WRAP, bottom = 22))

        // plain rows instead of a pile of cards
        val (r1, v1) = statRow("امروز"); stToday = v1
        val (r2, v2) = statRow("۷ روز اخیر"); stWeek = v2
        val (r3, v3) = statRow("از اول تا الان"); stAll = v3
        val (r4, v4) = statRow("تعداد اتصال‌ها"); stSessions = v4
        val list = card(24).apply {
            addView(r1); addView(divider(), LinearLayout.LayoutParams(MATCH, dp(1)))
            addView(r2); addView(divider(), LinearLayout.LayoutParams(MATCH, dp(1)))
            addView(r3); addView(divider(), LinearLayout.LayoutParams(MATCH, dp(1)))
            addView(r4)
        }
        col.addView(list, lp(MATCH, WRAP))

        col.addView(
            label("پاک کردن آمار", 13f, cErr, gravity = Gravity.START).apply {
                setPadding(dp(4), dp(10), dp(4), dp(10))
                isClickable = true
                setOnClickListener {
                    android.app.AlertDialog.Builder(this@MainActivity)
                        .setTitle("پاک کردن آمار")
                        .setMessage("همه‌ی آمار مصرف و زمان اتصال پاک می‌شه. مطمئنی؟")
                        .setPositiveButton("پاک کن") { _, _ ->
                            UsageStore.reset(this@MainActivity)
                            fillStats()
                        }
                        .setNegativeButton("نه", null)
                        .show()
                }
            },
            lp(WRAP, WRAP, top = 14)
        )
        col.addView(label("آمار فقط روی همین گوشی ذخیره می‌شه", 11f, cDim, gravity = Gravity.START), lp(MATCH, WRAP, top = 2))
        return page(col)
    }

    private fun fillStats() {
        lastStatsAt = SystemClock.elapsedRealtime()
        val s = UsageStore.snapshot(this)
        chart.setItems(s.bars.map { b ->
            BarChartView.Item(
                b.label, b.frac,
                when {
                    b.bytes <= 0L -> ""
                    b.bytes < 1048576L -> "<1M"
                    b.bytes < 1073741824L -> String.format(Locale.US, "%.0fM", b.bytes / 1048576.0)
                    else -> String.format(Locale.US, "%.1fG", b.bytes / 1073741824.0)
                },
                b.today
            )
        })
        weekTotalView.text = fmt(s.weekBytes)
        stToday.text = getString(R.string.usage_and_time, fmt(s.todayBytes), clockShort(s.todaySecs))
        stWeek.text = getString(R.string.usage_and_time, fmt(s.weekBytes), clockShort(s.weekSecs))
        stAll.text = getString(R.string.usage_and_time, fmt(s.allBytes), clockShort(s.allSecs))
        stSessions.text = s.sessions.toString()
    }

    // ---- settings
    private fun buildSettings(): ScrollView {
        val col = pageColumn()
        col.addView(title("تنظیمات"), lp(MATCH, WRAP, bottom = 12))

        // appearance: three icons (dark, light, like the phone)
        val pref = getSharedPreferences("ui", Context.MODE_PRIVATE).getInt("theme", 0)
        val current = when (pref) { 1 -> 1; 3 -> 3; else -> 2 }
        fun themeIcon(res: Int, value: Int, desc: String) = FrameLayout(this).apply {
            background = rounded(if (current == value) cAcc else cSoft, 30)
            contentDescription = desc
            isClickable = true
            setOnClickListener { if (current != value) setThemePref(value) }
            addView(
                ImageView(this@MainActivity).apply { setImageResource(res); setColorFilter(if (current == value) cOnAcc else cMute) },
                FrameLayout.LayoutParams(dp(24), dp(24), Gravity.CENTER)
            )
            pressable(this)
        }
        val themeCard = card(28).apply {
            setPadding(dp(16), dp(14), dp(16), dp(14))
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            addView(label("ظاهر برنامه", 15f, cText, bold = true, gravity = Gravity.START), LinearLayout.LayoutParams(0, WRAP, 1f))
            addView(themeIcon(R.drawable.ic_moon, 2, "dark"), LinearLayout.LayoutParams(dp(52), dp(44)).apply { marginStart = dp(6) })
            addView(themeIcon(R.drawable.ic_sun, 1, "light"), LinearLayout.LayoutParams(dp(52), dp(44)).apply { marginStart = dp(6) })
            addView(themeIcon(R.drawable.ic_phone, 3, "system"), LinearLayout.LayoutParams(dp(52), dp(44)).apply { marginStart = dp(6) })
        }
        col.addView(themeCard, lp(MATCH, WRAP, bottom = 10))

        // background running
        batteryStatus = label("", 12.5f, cMute, gravity = Gravity.START)
        batteryButton = primaryButton("تنظیمات باتری") { askBatteryExemption() }
        val batCard = card(28).apply {
            setPadding(dp(16), dp(16), dp(16), dp(16))
            addView(label("اجرا در پس‌زمینه", 15f, cText, bold = true, gravity = Gravity.START))
            addView(batteryStatus, lp(MATCH, WRAP, top = 6, bottom = 12))
            addView(batteryButton, lp(MATCH, dp(48)))
        }
        col.addView(batCard, lp(MATCH, WRAP, bottom = 10))

        // USB debugging
        val usbCard = card(28).apply {
            setPadding(dp(16), dp(16), dp(16), dp(16))
            addView(label("USB debugging", 15f, cText, bold = true, gravity = Gravity.START))
            addView(
                label("ShareNet فقط وقتی کار می‌کنه که USB debugging روشن باشه و گوشی با کابل به کامپیوتر وصل باشه.", 12.5f, cMute, gravity = Gravity.START),
                lp(MATCH, WRAP, top = 6, bottom = 12)
            )
            addView(softButton("باز کردن تنظیمات توسعه‌دهنده") { openDeveloperSettings() }, lp(MATCH, WRAP))
        }
        col.addView(usbCard, lp(MATCH, WRAP, bottom = 10))

        // about
        val ver = try { packageManager.getPackageInfo(packageName, 0).versionName ?: "" } catch (e: Exception) { "" }
        fun linkRow(name: String, url: String): LinearLayout = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(4), dp(12), dp(4), dp(12))
            isClickable = true
            setOnClickListener {
                try { startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url))) }
                catch (e: Exception) { Toast.makeText(this@MainActivity, url, Toast.LENGTH_LONG).show() }
            }
            addView(label(name, 14f, cText, gravity = Gravity.START), LinearLayout.LayoutParams(0, WRAP, 1f))
            addView(label(url.removePrefix("https://"), 11.5f, cMute).apply { textDirection = View.TEXT_DIRECTION_LTR })
            addView(icon(R.drawable.ic_link, cAcc, 18), LinearLayout.LayoutParams(dp(18), dp(18)).apply { marginStart = dp(10) })
        }
        val aboutCard = card(28).apply {
            setPadding(dp(16), dp(16), dp(16), dp(8))
            addView(label("درباره ShareNet", 15f, cText, bold = true, gravity = Gravity.START))
            addView(label("نسخه $ver", 12.5f, cMute, gravity = Gravity.START), lp(MATCH, WRAP, top = 4, bottom = 6))
            addView(divider(), LinearLayout.LayoutParams(MATCH, dp(1)))
            addView(linkRow("مخزن پروژه", "https://github.com/imhamiddev/Share-net"))
            addView(divider(), LinearLayout.LayoutParams(MATCH, dp(1)))
            addView(linkRow("سازنده", "https://github.com/imhamiddev"))
        }
        col.addView(aboutCard, lp(MATCH, WRAP))
        return page(col)
    }

    private fun fillSettings() {
        val ok = batteryExempt()
        batteryStatus.text = if (ok) "محدودیت باتری برای ShareNet برداشته شده."
        else "اندروید ممکنه با قفل شدن گوشی برنامه رو ببنده. محدودیت باتری رو بردار."
        batteryButton.visibility = if (ok) View.GONE else View.VISIBLE
    }

    // ---- public IP + country flag of the phone's connection
    private fun fetchIpInfo(force: Boolean) {
        val session = ProxyService.server ?: return
        val now = SystemClock.elapsedRealtime()
        if (ipBusy) return
        if (!force && ipFetchedAt != 0L && now - ipFetchedAt < 120_000L) return
        ipBusy = true
        refreshBtn.isEnabled = false
        refreshBtn.animate().rotationBy(360f).alpha(0.55f).setDuration(480).start()
        Thread {
            var result: Triple<String, String, String>? = null
            var conn: HttpURLConnection? = null
            try {
                conn = URL("https://ipwho.is/?fields=success,ip,country,country_code").openConnection() as HttpURLConnection
                conn.connectTimeout = 7000
                conn.readTimeout = 7000
                if (conn.responseCode == 200) {
                    val body = conn.inputStream.readTextLimited(4096)
                    val j = JSONObject(body)
                    if (j.optBoolean("success", false)) {
                        val ip = j.optString("ip", "")
                        val okIp = ip.length in 3..45 && ip.all { it.isDigit() || it == '.' || it == ':' || it in 'a'..'f' || it in 'A'..'F' }
                        val country = j.optString("country", "").filter { !it.isISOControl() }.take(60)
                        val cc = j.optString("country_code", "").filter { it in 'A'..'Z' || it in 'a'..'z' }.take(2)
                        if (okIp) {
                            result = Triple(ip, country, cc)
                        }
                    }
                }
            } catch (_: Exception) {
                // offline: keep what we had
            } finally {
                try { conn?.disconnect() } catch (_: Exception) {}
            }
            runOnUiThread {
                if (isDestroyed || isFinishing || ipSession !== session || ProxyService.server !== session) return@runOnUiThread
                result?.let { (ip, country, cc) ->
                    ipText = ip
                    ipCountry = country
                    ipCc = cc
                }
                ipFetchedAt = SystemClock.elapsedRealtime()
                ipBusy = false
                refreshBtn.isEnabled = true
                refreshBtn.animate().alpha(1f).setDuration(160).start()
                refresh()
            }
        }.start()
    }

    private fun startUpdate(info: UpdateInfo) {
        if (Build.VERSION.SDK_INT >= 26 && !packageManager.canRequestPackageInstalls()) {
            Toast.makeText(this, "اجازه نصب از این منبع رو روشن کن و دوباره بزن", Toast.LENGTH_LONG).show()
            try {
                startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:$packageName")))
            } catch (_: RuntimeException) {
                Toast.makeText(this, "اجازه نصب رو از تنظیمات گوشی فعال کن", Toast.LENGTH_LONG).show()
            }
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
            startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
            Toast.makeText(this, "همه برنامه‌ها رو انتخاب کن و بهینه‌سازی ShareNet رو خاموش کن", Toast.LENGTH_LONG).show()
        } catch (_: RuntimeException) {
            startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName")))
        }
    }

    private fun handleIntent(i: Intent?) {
        // The launcher is public. Only the permission-protected alias can start sharing.
        if (i == null || i.component?.className != "$packageName.AdbStart") return
        if (i.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return
        if (ProxyService.server == null && ProxyService.usbDebuggingOn(this)) ProxyService.start(this)
    }

    override fun onResume() {
        super.onResume()
        // the system installer was closed without installing: let the user try again
        if (updating && updateAction.text.toString() == "نصب…") {
            updating = false
            updateAction.isEnabled = true
            updateAction.text = "بروزرسانی"
        }
        exempt = batteryExempt()
        if (tab == 2) fillSettings()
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
        setShown(batteryCard, adbOn && !exempt)
        if (tab == 1 && SystemClock.elapsedRealtime() - lastStatsAt >= 5000) fillStats()
        if (!adbOn) return

        val s = ProxyService.server
        val running = s != null
        if (ipSession !== s || lastRunning == null) {
            ipSession = s
            ipBusy = false
            ipFetchedAt = 0L
            ipText = ""
            ipCc = ""
            ipCountry = ""
            refreshBtn.animate().cancel()
            refreshBtn.isEnabled = running
            refreshBtn.alpha = if (running) 1f else 0.4f
        }
        if (lastRunning != running) {
            orb.setOn(running, animate = lastRunning != null)
            lastRunning = running
            setShown(hintView, !running)
            statusChip.text = if (running) "روشنه" else "خاموشه"
            statusChip.setTextColor(if (running) cAcc else cMute)
            statusChip.background = rounded(if (running) cAccSoft else cSoft, 30)
            swapText(subView, if (running) "کامپیوتر می‌تونه از اینترنت گوشی استفاده کنه" else "برای شروع روی دکمه بزن")
            timerView.setTextColor(if (running) cText else cDim)
        }

        if (tab != 0) return
        if (s != null) {
            val started = ProxyService.startedAtMs
            timerView.text = if (started > 0L) clock(SystemClock.elapsedRealtime() - started) else getString(R.string.timer_zero)

            // live speed from the byte counters
            val now = SystemClock.elapsedRealtime()
            val up = s.bytesUp.get()
            val down = s.bytesDown.get()
            if (rateServer === s && now > rateT) {
                val dt = (now - rateT) / 1000.0
                upView.text = fmtRate(((up - rateUp).coerceAtLeast(0L)) / dt)
                downView.text = fmtRate(((down - rateDown).coerceAtLeast(0L)) / dt)
            } else {
                upView.text = fmtRate(0.0)
                downView.text = fmtRate(0.0)
            }
            rateServer = s; rateUp = up; rateDown = down; rateT = now

            // flag + country + IP
            fetchIpInfo(false)
            val emoji = flagEmoji(ipCc)
            if (ipText.isNotEmpty()) {
                flagBox.text = if (emoji.isNotEmpty()) emoji else "●"
                flagBox.setTextColor(if (emoji.isNotEmpty()) cText else cAcc)
                ipCountryView.text = if (ipCountry.isNotEmpty()) ipCountry else "آیپی گوشی"
                ipTextView.text = ipText
            } else {
                flagBox.text = "●"
                flagBox.setTextColor(cAcc)
                ipCountryView.text = if (ipBusy) "در حال گرفتن آیپی…" else "آی‌پی پیدا نشد، دوباره بزن"
                ipTextView.text = ""
            }
        } else {
            rateServer = null
            timerView.text = getString(R.string.timer_zero)
            upView.text = fmtRate(0.0)
            downView.text = fmtRate(0.0)
            flagBox.text = "●"
            flagBox.setTextColor(cDim)
            ipCountryView.text = "اشتراک خاموشه"
            ipTextView.text = ""
        }
        syncIpLine()
    }

    private fun fa(n: Long): String =
        n.toString().map { if (it in '0'..'9') ('۰' + (it - '0')) else it }.joinToString("")

    private fun syncIpLine() {
        ipTextView.visibility = if (ipTextView.text.isEmpty()) View.GONE else View.VISIBLE
    }

    private fun fmtRate(bps: Double): String = when {
        bps < 1024.0 -> String.format(Locale.US, "%.0f B/s", bps)
        bps < 1048576.0 -> String.format(Locale.US, "%.0f KB/s", bps / 1024.0)
        else -> String.format(Locale.US, "%.1f MB/s", bps / 1048576.0)
    }

    private fun fmt(b: Long): String = when {
        b < 1024 -> "$b B"
        b < 1024 * 1024 -> "${b / 1024} KB"
        b < 1024L * 1024 * 1024 -> String.format(Locale.US, "%.1f MB", b / 1048576.0)
        else -> String.format(Locale.US, "%.2f GB", b / 1073741824.0)
    }
}
