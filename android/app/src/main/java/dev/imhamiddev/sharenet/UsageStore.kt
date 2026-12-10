package dev.imhamiddev.sharenet

import android.content.Context
import org.json.JSONArray
import java.util.TimeZone

/**
 * Usage statistics, kept only on this phone (SharedPreferences): per day, how much data was shared
 * and for how long sharing was on. Nothing is ever sent anywhere.
 */
object UsageStore {
    private const val PREF = "usage"
    private const val KEY = "days"
    private const val KEEP_DAYS = 400L

    private class Day(val day: Long, var up: Long, var down: Long, var secs: Long, var sessions: Long)

    class Bar(val label: String, val bytes: Long, val frac: Float, val today: Boolean)

    class Snapshot(
        val bars: List<Bar>,
        val todayBytes: Long, val todaySecs: Long,
        val weekBytes: Long, val weekSecs: Long,
        val allBytes: Long, val allSecs: Long,
        val sessions: Long
    )

    private val LABELS = arrayOf("ش", "۱ش", "۲ش", "۳ش", "۴ش", "۵ش", "ج") // Saturday first

    /** The current local day number (changes at local midnight). */
    private fun today(): Long {
        val now = System.currentTimeMillis()
        return Math.floorDiv(now + TimeZone.getDefault().getOffset(now), 86_400_000L)
    }

    private fun load(c: Context): MutableList<Day> {
        val out = ArrayList<Day>()
        try {
            val raw = c.applicationContext.getSharedPreferences(PREF, Context.MODE_PRIVATE).getString(KEY, null) ?: return out
            val arr = JSONArray(raw)
            for (i in 0 until arr.length()) {
                val a = arr.getJSONArray(i)
                out.add(Day(a.getLong(0), a.getLong(1), a.getLong(2), a.getLong(3), a.getLong(4)))
            }
        } catch (_: Exception) {
            // a damaged file simply starts the statistics again
        }
        return out
    }

    private fun save(c: Context, days: List<Day>) {
        val arr = JSONArray()
        for (d in days) {
            arr.put(JSONArray().put(d.day).put(d.up).put(d.down).put(d.secs).put(d.sessions))
        }
        c.applicationContext.getSharedPreferences(PREF, Context.MODE_PRIVATE).edit().putString(KEY, arr.toString()).apply()
    }

    private fun dayOf(days: MutableList<Day>, d: Long): Day {
        days.firstOrNull { it.day == d }?.let { return it }
        val n = Day(d, 0, 0, 0, 0)
        days.add(n)
        days.removeAll { it.day <= d - KEEP_DAYS }
        days.sortBy { it.day }
        return n
    }

    @Synchronized
    fun add(c: Context, up: Long, down: Long, secs: Long) {
        if (up <= 0 && down <= 0 && secs <= 0) return
        val days = load(c)
        val d = dayOf(days, today())
        d.up += up.coerceAtLeast(0)
        d.down += down.coerceAtLeast(0)
        d.secs += secs.coerceAtLeast(0)
        save(c, days)
    }

    @Synchronized
    fun newSession(c: Context) {
        val days = load(c)
        dayOf(days, today()).sessions += 1
        save(c, days)
    }

    @Synchronized
    fun reset(c: Context) {
        c.applicationContext.getSharedPreferences(PREF, Context.MODE_PRIVATE).edit().remove(KEY).apply()
    }

    @Synchronized
    fun snapshot(c: Context): Snapshot {
        val days = load(c)
        val t = today()
        val bars = ArrayList<Bar>()
        var weekBytes = 0L
        var weekSecs = 0L
        var biggest = 0L
        val raw = ArrayList<Triple<Long, Long, Long>>() // day, bytes, secs
        for (k in 6 downTo 0) {
            val dn = t - k
            val d = days.firstOrNull { it.day == dn }
            val b = if (d == null) 0L else d.up + d.down
            raw.add(Triple(dn, b, d?.secs ?: 0L))
            weekBytes += b
            weekSecs += d?.secs ?: 0L
            if (b > biggest) biggest = b
        }
        for ((dn, b, _) in raw) {
            val frac = if (biggest == 0L) 0f else (b.toDouble() / biggest.toDouble()).toFloat()
            bars.add(Bar(LABELS[Math.floorMod(dn + 5, 7L).toInt()], b, frac, dn == t))
        }
        val td = days.firstOrNull { it.day == t }
        var allBytes = 0L
        var allSecs = 0L
        var sessions = 0L
        for (d in days) {
            allBytes += d.up + d.down
            allSecs += d.secs
            sessions += d.sessions
        }
        return Snapshot(
            bars,
            if (td == null) 0L else td.up + td.down, td?.secs ?: 0L,
            weekBytes, weekSecs, allBytes, allSecs, sessions
        )
    }
}
