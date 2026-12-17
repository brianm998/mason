// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.LandedCard
import kotlin.math.max

/**
 * Task #2222 (mirror of the Swift `TaskCardGrid`, #2219): the card grid of the stage pages and the Landed
 * page. One size per page, kept as `taskCard.size.<view>`; M on the stage pages, S on Landed.
 */
object TaskCardGrid {
    /** The gap between cards, both ways, in dp. */
    const val GAP = 12.0

    /** The preference view of a stage page ("section.queued"). */
    fun sectionView(name: String): String = "section.$name"
    const val LANDED_VIEW = "landed"

    /** The preference view of one of Home's stage lists ("home.developing"). */
    fun homeView(state: String): String = "home.$state"
    val HOME_DEFAULT = TaskCardSize.S
    val SECTION_DEFAULT = TaskCardSize.M
    val LANDED_DEFAULT = TaskCardSize.S

    /** How many cards of [size] fit a row of [width] dp with the gap between them (at least 1). */
    fun columns(width: Double, size: TaskCardSize): Int {
        if (!width.isFinite() || width <= 0) return 1
        return max(1, ((width + GAP) / (size.width + GAP)).toInt())
    }

    /** A Landed column's card width: the size's width, at least 160 dp. */
    fun landedCardWidth(size: TaskCardSize): Double = max(160.0, size.width)

    /** The card of a landed task: the shared card's content, `done` tone, "landed 5 min ago" as its activity line. */
    fun landedContent(c: LandedCard, nowMs: Long): TaskCardContent {
        val t = TaskCardContent.of(c)
        return if (c.landed_ms > 0) t.copy(activity = "landed ${DeviceList.lastSeenText(c.landed_ms, nowMs)}") else t
    }
}
