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

    /** The stored value of an Auto view. */
    const val AUTO_NAME = "auto"

    /** What Home keeps for its fixed sections when it shares its height among the stage lists (an estimate). */
    const val HOME_FIXED_RESERVE = 320.0

    /** How many rows of [size] fit [height] dp with the gap between them (at least 1). */
    fun rows(height: Double, size: TaskCardSize, zoom: Double = 1.0): Int {
        if (!height.isFinite() || height <= 0) return 1
        return max(1, ((height + GAP) / (size.height(zoom) + GAP)).toInt())
    }

    /**
     * Task #2990: the largest size whose columns (for [width]) times rows (for [height]) hold [count] cards; XS
     * when even that does not fit (the list then scrolls). [minRows] is the least rows the list is given.
     */
    fun autoSize(count: Int, width: Double, height: Double, minRows: Int = 1, zoom: Double = 1.0): TaskCardSize {
        for (size in TaskCardSize.entries.reversed()) {
            if (columns(width, size, zoom) * max(minRows, rows(height, size, zoom)) >= count) return size
        }
        return TaskCardSize.XS
    }

    /** How many cards of [size] fit a row of [width] dp with the gap between them (at least 1). */
    fun columns(width: Double, size: TaskCardSize, zoom: Double = 1.0): Int {
        if (!width.isFinite() || width <= 0) return 1
        return max(1, ((width + GAP) / (size.width(zoom) + GAP)).toInt())
    }

    /** A Landed column's card width: the size's width, at least 160 dp. */
    fun landedCardWidth(size: TaskCardSize, zoom: Double = 1.0): Double = max(160.0 * TaskCardLayout.clampZoom(zoom), size.width(zoom))

    /** The card of a landed task: the shared card's content, `done` tone, "landed 5 min ago" as its activity line. */
    fun landedContent(c: LandedCard, nowMs: Long): TaskCardContent {
        val t = TaskCardContent.of(c)
        return if (c.landed_ms > 0) t.copy(activity = "landed ${DeviceList.lastSeenText(c.landed_ms, nowMs)}") else t
    }
}

/**
 * Task #2990: keeps an Auto list from flickering. A new choice is taken when the count changed, or when it
 * came up on two passes in a row; it compares inputs, no timers.
 */
class TaskCardAutoHold {
    var shown: TaskCardSize? = null
        private set
    private var pending: TaskCardSize? = null
    private var count: Int? = null

    /** The size to show for this pass's [choice] over [n] cards. */
    fun update(choice: TaskCardSize, n: Int): TaskCardSize {
        val cur = shown
        val sameCount = count == n
        count = n
        if (cur == null || !sameCount) { shown = choice; pending = null; return choice }
        if (choice == cur) { pending = null; return cur }
        if (pending == choice) { shown = choice; pending = null; return choice }
        pending = choice
        return cur
    }
}
