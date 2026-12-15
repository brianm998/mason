// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.TimelineView

/**
 * The pure layout of the Timeline page (#2622): a port of the Swift `TimelineGeometry` (#2621), same inputs,
 * same outputs, same rules, tested against the same the `.expected.json` files in `schemas/golden/timeline`.
 *
 * Rules, in order:
 * 1. Spans: `landed` and `canceled` are never bars. A span whose state is not in `visible` is dropped; a task
 *    with no visible bar is left out. An `end_ms` of 0 means "until now".
 * 2. A task occupies its row from the start of its first visible bar to
 *    - its last span is `landed`: the end of its last `landing` span (the start of `landed` when there is
 *      none) plus the badge width;
 *    - its last span is `canceled`: the start of that span (the tick);
 *    - otherwise `now` (in flight; Failed and Needs attention hold the row).
 *    Hidden stretches inside are blank; they never move the task to another row.
 * 3. Tasks that do not touch the window `[from, now]` are left out.
 * 4. Rows: tasks sorted by (occupied start, id); each takes the lowest row whose last occupant ended (badge
 *    included) plus the gap at or before this start.
 * 5. Positions are fractions 0..1 of the window; bars are clipped, hover times are real.
 */
object TimelineGeometry {
    /** The states drawn as bars, in legend order. */
    val barStates = listOf("queued", "exploring", "developing", "testing", "review", "landing",
        "needs_attention", "failed", "proposed", "deferred")
    /** Hidden at first: they last days and are not pipeline work. */
    val defaultHidden: Set<String> = setOf("proposed", "deferred")
    /** The badge's width as a fraction of the window, and the smallest gap between two tasks of a row. */
    const val BADGE_FRACTION = 1.0 / 60.0
    const val GAP_FRACTION = 1.0 / 400.0
    private const val HOUR = 3_600_000L

    data class Segment(
        val taskId: Long, val key: String, val title: String, val state: String,
        /** 0..1 of the window, clipped to it. */
        val x0: Double, val x1: Double,
        /** The real span, unclipped; [realEnd] is `now` for a running span. */
        val realStart: Long, val realEnd: Long, val running: Boolean,
        /** The task's first drawn bar: the key is written on it. */
        val first: Boolean,
    )

    /** A mark at one time in a task's row: the landed badge or the canceled tick. */
    data class Mark(val taskId: Long, val key: String, val x: Double, val ms: Long)

    class Row {
        val taskIds = mutableListOf<Long>()
        val segments = mutableListOf<Segment>()
        val badges = mutableListOf<Mark>()
        val ticks = mutableListOf<Mark>()
    }

    /** [day]: a day boundary (the label shows the date). */
    data class AxisTick(val ms: Long, val x: Double, val day: Boolean)

    data class Layout(val rows: List<Row>, val ticks: List<AxisTick>, val fromMs: Long, val nowMs: Long) {
        val isEmpty: Boolean get() = rows.isEmpty()
    }

    private class Bar(val state: String, val start: Long, val end: Long, val running: Boolean)
    private class Entry(val task: mason.v1.TimelineTask, val bars: List<Bar>, val start: Long) {
        var end: Long = 0
        var badgeAt: Long? = null
        var tickAt: Long? = null
    }

    /** [visible] holds the bar states to draw. [tzOffsetMs] aligns the axis ticks to local time. */
    fun layout(view: TimelineView, visible: Set<String>, fromMs: Long, nowMs: Long, tzOffsetMs: Long = 0): Layout {
        if (nowMs <= fromMs) return Layout(emptyList(), emptyList(), fromMs, nowMs)
        val window = (nowMs - fromMs).toDouble()
        val badgeMs = (window * BADGE_FRACTION).toLong()
        val gapMs = (window * GAP_FRACTION).toLong()
        val ticks = axisTicks(fromMs, nowMs, tzOffsetMs)

        val entries = mutableListOf<Entry>()
        for (t in view.tasks) {
            val bars = t.spans.mapNotNull { s ->
                if (s.state == "landed" || s.state == "canceled" || s.state !in visible) return@mapNotNull null
                val running = s.end_ms == 0L
                Bar(s.state, s.start_ms, if (running) nowMs else s.end_ms, running)
            }
            val firstBar = bars.firstOrNull() ?: continue
            val e = Entry(t, bars, firstBar.start)
            e.end = nowMs
            val last = t.spans.lastOrNull()
            if (last != null && last.state == "landed") {
                val landing = t.spans.lastOrNull { it.state == "landing" }
                val at = if (landing != null && landing.end_ms > 0) landing.end_ms else last.start_ms
                e.badgeAt = at
                e.end = at + badgeMs
            } else if (last != null && last.state == "canceled") {
                e.tickAt = last.start_ms
                e.end = last.start_ms
            }
            e.end = maxOf(e.end, e.start)
            if (e.end < fromMs || e.start > nowMs) continue
            entries += e
        }
        entries.sortWith(compareBy<Entry>({ it.start }, { it.task.id }))

        val rows = mutableListOf<Row>()
        val rowEnds = mutableListOf<Long>()
        fun x(ms: Long): Double = when {
            ms <= fromMs -> 0.0
            ms >= nowMs -> 1.0
            else -> (ms - fromMs).toDouble() / window
        }
        for (e in entries) {
            var r = rowEnds.indexOfFirst { it + gapMs <= e.start }
            if (r < 0) { r = rowEnds.size; rowEnds += 0L; rows += Row() }
            rowEnds[r] = e.end
            val row = rows[r]
            row.taskIds += e.task.id
            var first = true
            for (b in e.bars) {
                val x0 = x(b.start)
                val x1 = x(b.end)
                if (!(b.end > fromMs && b.start < nowMs && x1 > x0)) continue
                row.segments += Segment(e.task.id, e.task.key, e.task.title, b.state, x0, x1, b.start, b.end, b.running, first)
                first = false
            }
            e.badgeAt?.let { if (it in fromMs..nowMs) row.badges += Mark(e.task.id, e.task.key, x(it), it) }
            e.tickAt?.let { if (it in fromMs..nowMs) row.ticks += Mark(e.task.id, e.task.key, x(it), it) }
        }
        return Layout(rows, ticks, fromMs, nowMs)
    }

    /**
     * Axis ticks on whole hours of local time: 1 h up to 8 h of window, 3 h up to 36 h, 12 h up to 4 days,
     * then one day. A tick at local midnight is a `day` tick.
     */
    fun axisTicks(fromMs: Long, nowMs: Long, tzOffsetMs: Long = 0): List<AxisTick> {
        if (nowMs <= fromMs) return emptyList()
        val span = nowMs - fromMs
        val step = when {
            span <= 8 * HOUR -> HOUR
            span <= 36 * HOUR -> 3 * HOUR
            span <= 96 * HOUR -> 12 * HOUR
            else -> 24 * HOUR
        }
        var t = ((fromMs + tzOffsetMs) / step) * step
        if (t < fromMs + tzOffsetMs) t += step
        val out = mutableListOf<AxisTick>()
        while (t - tzOffsetMs <= nowMs) {
            val ms = t - tzOffsetMs
            out += AxisTick(ms, (ms - fromMs).toDouble() / (nowMs - fromMs).toDouble(), t % (24 * HOUR) == 0L)
            t += step
        }
        return out
    }

    // Hover text

    /** "1 h 12 min", "23 min", "45 s": the length of a stretch. */
    fun duration(ms: Long): String {
        val s = ms / 1000
        if (s < 60) return "$s s"
        val m = s / 60
        if (m < 60) return "$m min"
        val h = m / 60
        val rest = m % 60
        if (h < 24) return if (rest == 0L) "$h h" else "$h h $rest min"
        val d = h / 24
        val hh = h % 24
        return if (hh == 0L) "$d d" else "$d d $hh h"
    }

    /** "Needs attention" for `needs_attention`. */
    fun stateName(state: String): String = state.replace('_', ' ').replaceFirstChar { it.uppercase() }

    /**
     * "#123 Title — Testing — 1 h 12 min (10:04–11:16)"; a running stretch:
     * "#123 Title — Testing — 23 min so far (since 11:16)". [clock] formats a time of day.
     */
    fun hover(s: Segment, clock: (Long) -> String): String {
        val head = if (s.title.isEmpty()) s.key else "${s.key} ${s.title}"
        val len = duration(if (s.realEnd > s.realStart) s.realEnd - s.realStart else 0)
        if (s.running) return "$head — ${stateName(s.state)} — $len so far (since ${clock(s.realStart)})"
        return "$head — ${stateName(s.state)} — $len (${clock(s.realStart)}–${clock(s.realEnd)})"
    }

    fun hoverBadge(m: Mark, title: String, clock: (Long) -> String): String = "${m.key} $title — Landed (${clock(m.ms)})"

    fun hoverTick(m: Mark, clock: (Long) -> String): String = "${m.key} — Canceled (${clock(m.ms)})"
}

/** The Timeline page's own rules (the Swift `TimelineRules`), kept apart from the views so tests can read them. */
object TimelineRules {
    const val MIN_ZOOM = 1.0
    const val MAX_ZOOM = 24.0

    /** The spans the picker offers: 6 h, 24 h, 3 days, 7 days. */
    data class SpanChoice(val label: String, val ms: Long)
    val spans = listOf(SpanChoice("6 h", 6 * 3_600_000L), SpanChoice("24 h", 24 * 3_600_000L),
        SpanChoice("3 days", 72 * 3_600_000L), SpanChoice("7 days", 168 * 3_600_000L))
    const val DEFAULT_SPAN_MS = 24 * 3_600_000L

    /** "Nothing ran in the last 24 hours". */
    fun emptyText(spanMs: Long): String {
        val h = spanMs / 3_600_000
        val words = if (h >= 48) "${h / 24} days" else "$h hours"
        return "Nothing ran in the last $words"
    }

    fun clamp(zoom: Double): Double = minOf(MAX_ZOOM, maxOf(MIN_ZOOM, zoom))

    /** The key fits on a bar when the bar is wider than the text needs. */
    fun keyFits(key: String, width: Double, scale: Double): Boolean = width >= key.length * 7.5 * scale + 10

    /** "HH:mm" in local time. */
    fun clock(ms: Long): String =
        java.time.format.DateTimeFormatter.ofPattern("HH:mm").format(java.time.Instant.ofEpochMilli(ms).atZone(java.time.ZoneId.systemDefault()))

    /** The label under an axis tick: the date at midnight, else the time. */
    fun axisLabel(t: TimelineGeometry.AxisTick): String =
        java.time.format.DateTimeFormatter.ofPattern(if (t.day) "EEE d MMM" else "HH:mm")
            .format(java.time.Instant.ofEpochMilli(t.ms).atZone(java.time.ZoneId.systemDefault()))

    /** The local zone's offset at [ms], for aligning axis ticks to local time. */
    fun tzOffsetMs(ms: Long): Long = java.util.TimeZone.getDefault().getOffset(ms).toLong()
}
