package dev.imhamiddev.sharenet

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.view.View

/** Small orange light/dark switch icon: a sun in dark mode (tap for light), a moon in light mode. */
class ThemeToggle(context: Context, private val dark: Boolean) : View(context) {
    private val orange = Color.parseColor("#FF7A1A")
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)
    private val d = resources.displayMetrics.density

    init { isClickable = true; contentDescription = "theme" }

    override fun onMeasure(w: Int, h: Int) {
        val s = (44 * d).toInt()
        setMeasuredDimension(s, s)
    }

    override fun onDraw(c: Canvas) {
        val cx = width / 2f
        val cy = height / 2f
        paint.color = orange
        paint.strokeCap = Paint.Cap.ROUND
        if (dark) {
            // sun
            paint.style = Paint.Style.FILL
            c.drawCircle(cx, cy, 4.6f * d, paint)
            paint.style = Paint.Style.STROKE
            paint.strokeWidth = 1.8f * d
            for (i in 0 until 8) {
                val a = Math.toRadians(i * 45.0)
                val r1 = 7.6f * d
                val r2 = 10f * d
                c.drawLine(
                    cx + (r1 * Math.cos(a)).toFloat(), cy + (r1 * Math.sin(a)).toFloat(),
                    cx + (r2 * Math.cos(a)).toFloat(), cy + (r2 * Math.sin(a)).toFloat(), paint
                )
            }
        } else {
            // crescent moon
            val r = 8.6f * d
            val outer = Path().apply { addCircle(cx, cy, r, Path.Direction.CW) }
            val cut = Path().apply { addCircle(cx + 4.6f * d, cy - 3.6f * d, r * 0.86f, Path.Direction.CW) }
            outer.op(cut, Path.Op.DIFFERENCE)
            paint.style = Paint.Style.FILL
            c.drawPath(outer, paint)
        }
    }
}
