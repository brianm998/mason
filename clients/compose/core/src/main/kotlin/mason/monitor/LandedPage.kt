// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.LandedCard
import mason.v1.LandedColumn
import mason.v1.LandedGroup

/** What the Landed page says, from the daemon's LANDED view: no grouping or ordering is decided here beyond newest first. */
object LandedPageData {
    /** A release heading, or null when the project has no release trains (no heading is drawn). */
    fun heading(g: LandedGroup): String? {
        if (g.release.isEmpty()) return null
        return if (g.tag.isNotEmpty() && g.tag != g.release) "${g.release} (${g.tag})" else g.release
    }

    /** A group's cards, newest landed first (the daemon's order is kept for equal times). */
    fun cards(g: LandedGroup): List<LandedCard> = g.cards.sortedByDescending { it.landed_ms }

    /** The footer of a column that left older tasks out, or null. */
    fun olderFooter(c: LandedColumn): String? = if (c.hidden > 0) "${c.hidden} older" else null

    fun cardText(c: LandedCard): String = "${c.key} ${c.title}".trim()

    const val EMPTY = "Nothing has landed yet."

    /** The label of the graph's trailing cell. */
    fun cellText(count: Int): String = "Landed $count ›"
}
