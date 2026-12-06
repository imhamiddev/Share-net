package dev.imhamiddev.sharenet

import android.Manifest
import android.app.Activity
import android.content.Intent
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
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView

class MainActivity : Activity() {

    private lateinit var title: TextView
    private lateinit var status: TextView
    private lateinit var stats: TextView
    private lateinit var button: Button
    private val handler = Handler(Looper.getMainLooper())
    private val ticker = object : Runnable {
        override fun run() {
            refresh()
            handler.postDelayed(this, 1000)
        }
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
        val sub = TextView(this).apply {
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
                else ProxyService.start(this@MainActivity)
                handler.postDelayed({ refresh() }, 300)
            }
        }
        val hint = TextView(this).apply {
            text = "۱) USB debugging را روشن کنید\n۲) گوشی را با کابل به PC وصل کنید\n۳) در برنامه ShareNet روی PC دکمه اتصال را بزنید"
            textSize = 13f
            setTextColor(Color.parseColor("#5E6A82"))
            gravity = Gravity.CENTER
            setPadding(0, dp(48), 0, 0)
        }

        root.addView(title)
        root.addView(sub)
        root.addView(status)
        root.addView(stats)
        root.addView(button, LinearLayout.LayoutParams(dp(240), dp(56)))
        root.addView(hint)
        setContentView(root)

        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
        }
        handleIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handleIntent(intent)
    }

    private fun handleIntent(i: Intent?) {
        if (i?.getBooleanExtra("autostart", false) == true && ProxyService.server == null) {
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
