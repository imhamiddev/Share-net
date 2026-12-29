package dev.imhamiddev.sharenet

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Typeface
import android.view.View

/** The 7-day usage bars on the statistics page: today's bar is orange, the others are dark. */
class BarChartView(
    context: Context,
    private val accent: Int,
    private val barColor: Int,
    private val lineColor: Int,
    private val textColor: Int,
    private val mutedColor: Int,
    private val regular: Typeface,
    private val bold: Typeface
) : View(context) {

    constructor(context: Context) : this(
        context, Color.rgb(255, 122, 26), Color.DKGRAY, Color.GRAY, Color.BLACK,
        Color.GRAY, Typeface.DEFAULT, Typeface.DEFAULT_BOLD
    )

    data class Item(val label: String, val frac: Float, val text: String, val today: Boolean)

    private var items: List<Item> = emptyList()
    private val d = resources.displayMetrics.density
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val rect = RectF()

    private var progress = 1f
    private val reveal = ValueAnimator.ofFloat(0f, 1f).apply {
        duration = 440
        interpolator = android.view.animation.DecelerateInterpolator()
        addUpdateListener {
            progress = it.animatedValue as Float
            invalidate()
        }
    }

    fun setItems(list: List<Item>) {
        if (items == list) return
        val first = items.isEmpty()
        items = list
        contentDescription = list.joinToString("، ") { "${it.label} ${it.text.ifEmpty { "۰" }}" }
        if (first && isShown) reveal.start() else invalidate()
    }

    override fun onDetachedFromWindow() {
        reveal.cancel()
        progress = 1f
        super.onDetachedFromWindow()
    }

    override fun onMeasure(w: Int, h: Int) {
        setMeasuredDimension(resolveSize((300 * d).toInt(), w), resolveSize((170 * d).toInt(), h))
    }

    override fun onDraw(c: Canvas) {
        if (items.isEmpty()) return
        val n = items.size
        val slot = width.toFloat() / n
        val barW = minOf(slot * 0.42f, 22 * d)
        val topPad = 16 * d
        val labelH = 22 * d
        val maxH = height - topPad - labelH - 6 * d
        paint.textAlign = Paint.Align.CENTER
        paint.style = Paint.Style.STROKE
        paint.strokeWidth = d
        paint.color = lineColor
        c.drawLine(0f, height - labelH + 4 * d, width.toFloat(), height - labelH + 4 * d, paint)
        for ((i, it) in items.withIndex()) {
            val cx = slot * i + slot / 2f
            val phase = (progress * 1.3f - i * 0.3f / n).coerceIn(0f, 1f)
            val h = 3 * d + (maxH - 3 * d).coerceAtLeast(0f) * it.frac.coerceIn(0f, 1f) * phase
            val bottom = height - labelH
            rect.set(cx - barW / 2f, bottom - h, cx + barW / 2f, bottom)
            paint.style = Paint.Style.FILL
            paint.color = if (it.today) accent else barColor
            c.drawRoundRect(rect, barW / 2f, barW / 2f, paint)
            paint.style = Paint.Style.FILL
            // the amount is only written above today's bar
            if (it.today && it.text.isNotEmpty()) {
                paint.typeface = bold
                paint.textSize = 11 * d
                paint.color = accent
                val edge = (paint.measureText(it.text) / 2 + d).coerceAtMost(width / 2f)
                c.drawText(it.text, cx.coerceIn(edge, width - edge), bottom - h - 6 * d, paint)
            }
            // day letter below
            paint.typeface = if (it.today) bold else regular
            paint.textSize = 11.5f * d
            paint.color = if (it.today) textColor else mutedColor
            c.drawText(it.label, cx, height - 5 * d, paint)
        }
    }
}
