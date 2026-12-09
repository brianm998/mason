// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CellState
import mason.v1.ProgressCell

/** One segment of a task graph card's progress bar: filled by [fraction] (0..1), lighter when [typical]. */
data class BarSegment(val fraction: Float, val typical: Boolean = false)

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
                CellState.PART -> when (val f = c.fill) {
                    is CellFill.Proportional -> BarSegment(f.fraction)
                    is CellFill.Typical -> BarSegment(f.fraction, typical = true)
                    CellFill.Outline -> BarSegment(0f)
                }
                else -> BarSegment(0f)
            }
        }
    }

    /** The card scale from which the running cell's count shows above the bar. */
    const val COUNT_SCALE = 1.5

    /** The running cell's count text, when the card is big enough and the step reports one. */
    fun countLabel(cells: List<ProgressCell>, scale: Double): String =
        if (scale < COUNT_SCALE) "" else cells.running?.countText ?: ""
}
