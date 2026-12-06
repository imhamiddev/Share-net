package dev.imhamiddev.sharenet

import android.animation.ArgbEvaluator
import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RadialGradient
import android.graphics.RectF
import android.graphics.Shader
import android.view.MotionEvent
import android.view.View
import android.view.animation.DecelerateInterpolator
import android.view.animation.LinearInterpolator
import android.view.animation.OvershootInterpolator
import kotlin.math.min

/** The big round power button: breathing rings, colour morph and a press / bounce feel. */
class OrbView(context: Context, private val dark: Boolean = false) : View(context) {

    private val orange = Color.parseColor("#FF7A1A")
    private val orangeHi = Color.parseColor("#FFA040")
    private val orangeLo = Color.parseColor("#FF6200")
    private val offFill = Color.parseColor(if (dark) "#2C2118" else "#FFF1E5")
    private val offIcon = orange // the power icon is orange in both states (white on the orange disc when on)

    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val argb = ArgbEvaluator()
    private val density = resources.displayMetrics.density

    private var t = 0f      // 0 = off, 1 = on
    private var pulse = 0f  // 0..1 looping
    private var tAnim: ValueAnimator? = null

    private val pulser = ValueAnimator.ofFloat(0f, 1f).apply {
        duration = 2400
        repeatCount = ValueAnimator.INFINITE
        interpolator = LinearInterpolator()
        addUpdateListener {
            pulse = it.animatedValue as Float
            invalidate()
        }
    }

    init {
        setLayerType(LAYER_TYPE_SOFTWARE, null) // needed for the soft shadow
        isClickable = true
    }

    private fun dp(v: Float) = v * density

    fun setOn(on: Boolean, animate: Boolean = true) {
        val target = if (on) 1f else 0f
        if (t == target) return
        tAnim?.cancel()
        if (!animate) {
            t = target
            invalidate()
            return
        }
        tAnim = ValueAnimator.ofFloat(t, target).apply {
            duration = 450
            interpolator = DecelerateInterpolator()
            addUpdateListener {
                t = it.animatedValue as Float
                invalidate()
            }
            start()
        }
        bounce()
    }

    private fun bounce() {
        animate().cancel()
        scaleX = 0.9f
        scaleY = 0.9f
        animate().scaleX(1f).scaleY(1f).setDuration(480).setInterpolator(OvershootInterpolator(3.2f)).start()
    }

    override fun onTouchEvent(e: MotionEvent): Boolean {
        when (e.actionMasked) {
            MotionEvent.ACTION_DOWN ->
                animate().scaleX(0.93f).scaleY(0.93f).setDuration(110).setInterpolator(DecelerateInterpolator()).start()
            MotionEvent.ACTION_UP -> {
                animate().scaleX(1f).scaleY(1f).setDuration(380).setInterpolator(OvershootInterpolator(3f)).start()
                if (e.x in 0f..width.toFloat() && e.y in 0f..height.toFloat()) performClick()
            }
            MotionEvent.ACTION_CANCEL ->
                animate().scaleX(1f).scaleY(1f).setDuration(200).start()
        }
        return true
    }

    override fun performClick(): Boolean = super.performClick()

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (!pulser.isStarted) pulser.start()
    }

    override fun onDetachedFromWindow() {
        pulser.cancel()
        tAnim?.cancel()
        super.onDetachedFromWindow()
    }

    override fun onWindowVisibilityChanged(visibility: Int) {
        super.onWindowVisibilityChanged(visibility)
        if (visibility == VISIBLE) {
            if (!pulser.isStarted) pulser.start()
        } else {
            pulser.cancel()
        }
    }

    override fun onDraw(c: Canvas) {
        val cx = width / 2f
        val cy = height / 2f
        val r = min(width, height) / 2f * 0.58f

        // breathing rings (faint when off, stronger when on)
        paint.style = Paint.Style.STROKE
        paint.strokeWidth = dp(1.5f)
        paint.color = orange
        for (i in 0..1) {
            val ph = (pulse + i * 0.5f) % 1f
            val a = (1f - ph) * (0.10f + 0.28f * t)
            paint.alpha = (a * 255).toInt()
            c.drawCircle(cx, cy, r + ph * r * 0.55f, paint)
        }

        // soft halo
        paint.style = Paint.Style.FILL
        paint.alpha = 255
        val haloA = (0.30f * t * 255).toInt()
        paint.shader = RadialGradient(
            cx, cy, r * 1.45f,
            intArrayOf(Color.argb(haloA, 255, 122, 26), Color.TRANSPARENT), null, Shader.TileMode.CLAMP
        )
        c.drawCircle(cx, cy, r * 1.45f, paint)
        paint.shader = null

        // body: grey when off, orange gradient when on
        paint.setShadowLayer(dp(18f), 0f, dp(8f), Color.argb((70 + 60 * t).toInt(), 120, 80, 40))
        paint.color = offFill
        paint.alpha = ((1f - t) * 255).toInt()
        c.drawCircle(cx, cy, r, paint)
        paint.clearShadowLayer()
        paint.setShadowLayer(dp(22f), 0f, dp(10f), Color.argb((120 * t).toInt(), 255, 106, 0))
        paint.shader = android.graphics.LinearGradient(
            cx - r, cy - r, cx + r, cy + r, orangeHi, orangeLo, Shader.TileMode.CLAMP
        )
        paint.alpha = (t * 255).toInt()
        c.drawCircle(cx, cy, r, paint)
        paint.shader = null
        paint.clearShadowLayer()

        // power glyph
        val ri = r * 0.36f
        paint.style = Paint.Style.STROKE
        paint.strokeCap = Paint.Cap.ROUND
        paint.strokeWidth = dp(5f)
        paint.alpha = 255
        paint.color = argb.evaluate(t, offIcon, Color.WHITE) as Int
        val oy = ri * 0.06f
        c.drawArc(RectF(cx - ri, cy - ri + oy, cx + ri, cy + ri + oy), -50f, 280f, false, paint)
        c.drawLine(cx, cy - ri * 1.05f, cx, cy - ri * 0.08f, paint)
        paint.style = Paint.Style.FILL
    }

    override fun onMeasure(w: Int, h: Int) {
        val size = dp(250f).toInt()
        setMeasuredDimension(resolveSize(size, w), resolveSize(size, h))
    }
}
