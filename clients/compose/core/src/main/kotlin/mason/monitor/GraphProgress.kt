// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CellState
import mason.v1.ProgressCell

/** One segment of a task graph card's progress bar: filled by [fraction] (0..1), lighter when [typical]. */
data class BarSegment(
    val fraction: Float,
    val typical: Boolean = false,
    /** Hairline positions (0..1, between a develop step's todo items); empty elsewhere. */
    val ticks: List<Float> = emptyList(),
    /** The bright edge of a running segment's fill (#2210); null for a step that is not running. */
    val tip: BarTip? = null,
)

/**
 * The live tip of a running segment: at the edge of the fill (the segment's left edge when there is
 * no total), flashing when [updatedAtMs] moves and fading over [staleAfterMs].
 */
data class BarTip(val position: Float, val updatedAtMs: Long, val staleAfterMs: Long) {
    /** 1 at the update, falling linearly to 0 at [staleAfterMs] (0 when it never updated). */
    fun opacity(nowMs: Long): Float {
        if (updatedAtMs <= 0 || staleAfterMs <= 0) return 0f
        val age = maxOf(0L, nowMs - updatedAtMs)
        return maxOf(0f, 1f - age.toFloat() / staleAfterMs)
    }

    /** True for the moment after an update; never under reduced motion, where only [opacity] shows. */
    fun flashing(nowMs: Long, reduceMotion: Boolean): Boolean =
        !reduceMotion && updatedAtMs > 0 && nowMs >= updatedAtMs && nowMs - updatedAtMs < FLASH_MS

    companion object {
        /** How long the flash lasts, in ms. */
        const val FLASH_MS = 600L
    }
}

/** The progress bar along the bottom of a task graph card: one segment per pipeline step. Never an estimated percentage. */
object GraphProgress {
    /** A task in one of these states has finished: its card shows no bar. */
    val FINISHED = setOf("landed", "failed", "canceled")

    /** No cells, or a finished task, gives an empty list (no bar). */
    fun segments(cells: List<ProgressCell>, state: String): List<BarSegment> {
        if (cells.isEmpty() || state in FINISHED) return emptyList()
        return cells.map { c ->
            when (c.state) {
                CellState.FILLED -> BarSegment(1f)
                CellState.PART -> partSegment(c)
                else -> BarSegment(0f)
            }
        }
    }

    private fun partSegment(c: ProgressCell): BarSegment {
        var seg = when (val f = c.fill) {
            is CellFill.Proportional -> BarSegment(f.fraction)
            is CellFill.Typical -> BarSegment(f.fraction, typical = true)
            CellFill.Outline -> BarSegment(0f)
        }
        var track = c.fill == CellFill.Outline
        val todo = todoFraction(c)
        if (todo != null) {
            val n = c.todo.size
            seg = BarSegment(todo, ticks = if (n > 1) (1 until n).map { it.toFloat() / n } else emptyList())
            track = false
        }
        if (c.updated_at_ms > 0) {
            seg = seg.copy(tip = BarTip(if (track) 0f else seg.fraction, c.updated_at_ms, c.stale_after_ms))
        }
        return seg
    }

    /**
     * A develop step's todo items split its segment into equal shares; a running check's count fills
     * the current item's share. Never an estimate: without a count the item is empty. Null when the
     * cell is not a develop step with a plan.
     */
    fun todoFraction(c: ProgressCell): Float? {
        val n = c.todo.size
        if (c.step != "develop" || n == 0) return null
        val done = c.todo.count { it.status == "done" }
        var share = 0f
        if (c.checks.any { it.result.isEmpty() } && c.todo.any { it.status != "done" }) {
            val sub = c.subs.firstOrNull { it.total > 0 }
            if (sub != null) share = minOf(1f, sub.done.toFloat() / sub.total)
        }
        return minOf(1f, (done + share) / n)
    }

    /** The card scale from which the running cell's count shows above the bar. */
    const val COUNT_SCALE = 1.5

    /** The running cell's count text, when the card is big enough and the step reports one. */
    fun countLabel(cells: List<ProgressCell>, scale: Double): String =
        if (scale < COUNT_SCALE) "" else cells.running?.countText ?: ""
}
