// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchLine
import mason.v1.TaskLanding

/** How a step reads in the strip. */
enum class StepChipState { Done, Current, Pending, Failed }

/** How a line or chip is painted: normal, the warn colour, or the alert colour. */
enum class StepStyle { Normal, Warn, Stuck }

data class StepChip(
    val id: String,
    val name: String,
    val state: StepChipState,
    /** "round 2", only for a step the batch entered again. */
    val round: String?,
    /** The stuck step: drawn in the alert colour. */
    val stuck: Boolean,
)

data class StepStripLine(val text: String, val style: StepStyle)

/**
 * The step strip of one live batch (#2661, the port of #2660): the planned steps, the current one's
 * progress, the time in it, and a stuck or waiting step. Null for a batch without `steps` (an older
 * daemon): the views then draw today's display.
 */
data class StepStripModel(
    /** Planned steps in order, skipped ones left out, one chip per step (a re-entered step once). */
    val chips: List<StepChip>,
    val currentName: String?,
    /** "step 3 of 9": the strip when there is no room for the row. */
    val narrowText: String?,
    /** "suite 2 of 5", "split run 3 of ~5". */
    val progressText: String?,
    /** 0..1 for the bar; null without progress. */
    val progressFraction: Double?,
    /** "In suites for 14 min (usually ~6 min)". */
    val timeText: String?,
    /** Under the current step: stuck reason first, then waiting, then time, then detail. */
    val lines: List<StepStripLine>,
    /** The batch's own style (header colour). */
    val style: StepStyle,
)

object LandingSteps {
    fun styleOf(severity: String): StepStyle = when (severity) {
        "stuck" -> StepStyle.Stuck
        "warn" -> StepStyle.Warn
        else -> StepStyle.Normal
    }

    fun model(b: BatchLine, nowMs: Long): StepStripModel? {
        if (b.steps.isEmpty()) return null
        val style = styleOf(b.severity)
        val cur = b.current_step
        val currentId = cur?.id ?: b.steps.lastOrNull { it.state == "current" }?.id
        val stuckId = if (style == StepStyle.Stuck) b.stuck_step.ifEmpty { currentId } else null

        val order = mutableListOf<String>()
        val last = HashMap<String, mason.v1.BatchStep>()
        val maxRound = HashMap<String, Int>()
        for (s in b.steps) {
            if (s.state == "skipped") continue
            if (s.id !in last) order += s.id
            last[s.id] = s
            maxRound[s.id] = maxOf(maxRound[s.id] ?: 0, s.round)
        }
        val chips = order.mapNotNull { id ->
            val s = last[id] ?: return@mapNotNull null
            val state = when (s.state) {
                "done" -> StepChipState.Done
                "current" -> StepChipState.Current
                "failed" -> StepChipState.Failed
                else -> StepChipState.Pending
            }
            val r = maxRound[id] ?: 0
            StepChip(id, s.name.ifEmpty { id }, state, if (r > 1) "round $r" else null, id == stuckId)
        }

        val name = cur?.let { it.name.ifEmpty { it.id } } ?: chips.firstOrNull { it.state == StepChipState.Current }?.name
        val narrow = if (cur != null && cur.total > 0) {
            "step ${cur.index} of ${cur.total}"
        } else {
            val i = chips.indexOfFirst { it.state == StepChipState.Current }
            if (i >= 0) "step ${i + 1} of ${chips.size}" else null
        }

        var progressText: String? = null
        var fraction: Double? = null
        val p = cur?.progress
        if (p != null) {
            val unit = if (p.unit.isEmpty()) "" else "${p.unit} "
            progressText = "$unit${p.done} of ${if (p.approximate) "~" else ""}${p.total}"
            if (p.total > 0) fraction = minOf(1.0, p.done.toDouble() / p.total.toDouble())
        }

        var timeText: String? = null
        if (cur != null && name != null && cur.entered_ms > 0) {
            var t = "In $name for ${Format.duration(if (nowMs > cur.entered_ms) nowMs - cur.entered_ms else 0)}"
            if (cur.typical_ms > 0) t += " (usually ~${maxOf(1L, cur.typical_ms / 60_000)} min)"
            timeText = t
        }

        val lines = mutableListOf<StepStripLine>()
        if (style != StepStyle.Normal && b.severity_reason.isNotEmpty()) lines += StepStripLine(b.severity_reason, style)
        cur?.waiting?.takeIf { it.isNotEmpty() }?.let { lines += StepStripLine("waiting: $it", StepStyle.Normal) }
        timeText?.let { lines += StepStripLine(it, StepStyle.Normal) }
        cur?.detail?.takeIf { it.isNotEmpty() }?.let { lines += StepStripLine(it, StepStyle.Normal) }

        return StepStripModel(chips, name, narrow, progressText, fraction, timeText, lines, style)
    }

    /** The time-in-phase line: per step when the daemon sends steps, else today's per-phase line. */
    fun timingLine(b: BatchLine, nowMs: Long): String =
        model(b, nowMs)?.timeText ?: phaseTiming(b)

    /** Today's per-phase line: "17 min (usually ~6 min)". */
    fun phaseTiming(b: BatchLine): String {
        var time = "${b.phase_ms / 60000} min"
        if (b.typical_ms > 0) time += " (usually ~${maxOf(1L, b.typical_ms / 60000)} min)"
        return time
    }

    /** "Nothing reported for 12 min" from `last_progress_ms`, null when the batch reported lately or has no run to watch. */
    fun nothingReported(b: BatchLine): String? =
        if (b.last_progress_ms > 0) "Nothing reported for ${Format.duration(b.last_progress_ms)}" else null

    /**
     * The step of a queued or batched task for its accessory line, unless it only repeats "queued"
     * (the same rule as the Swift card).
     */
    fun taskExtras(i: TaskLanding): String {
        val step = if (i.step_name.isEmpty() || i.step_name.lowercase() == "queued") "" else "${i.step_name} · "
        return when {
            // A finished batch's task on the batch page (#4285): only how it ended.
            i.status == "finished" -> i.standing
            i.status == "in_batch" -> if (i.standing.isEmpty()) i.step_name else "$step${i.standing}"
            i.position > 0 -> step + (if (i.why.isEmpty()) "queued #${i.position}" else "queued #${i.position}, ${i.why}")
            else -> step + i.why
        }
    }
}
