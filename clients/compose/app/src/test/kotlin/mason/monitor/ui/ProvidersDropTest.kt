// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import mason.monitor.CardPoint
import mason.monitor.ProviderOrder
import kotlin.test.Test
import kotlin.test.assertEquals

/**
 * Where a dragged card lands (task 2260): the pointer, starting at the middle of the card at [from]
 * and moved by (dx, dy), tested in 2-D against the slots the page lays out.
 */
private fun drop(slots: List<ProviderSlot>, from: Int, dx: Float, dy: Float): Int {
    val s = slots[from]
    val p = CardPoint(s.x + s.width / 2f + dx, s.y + s.height / 2f + dy)
    return ProviderOrder.dropIndex(slots.map { it.bounds() }, p, from)
}

/** The narrow list: one column of cards 100 tall. */
class ProvidersDropTest {
    private val slots = providerSlots(listOf(100, 100, 100), columns = 1, width = 300, gapX = 0, gapY = 0, strip = 0)

    @Test fun smallDragStays() = assertEquals(1, drop(slots, 1, 0f, 40f))
    @Test fun dragDownPastHalf() = assertEquals(2, drop(slots, 1, 0f, 60f))
    @Test fun dragUpToTop() = assertEquals(0, drop(slots, 2, 0f, -250f))
    @Test fun neverLeavesTheList() = assertEquals(2, drop(slots, 1, 0f, 140f))
    // Released outside the cards: the card goes back to where it was.
    @Test fun outsideGoesBack() = assertEquals(1, drop(slots, 1, 0f, 900f))

    @Test fun slotsOfAColumn() {
        val s = providerSlots(listOf(80, 120), columns = 1, width = 300, gapX = 16, gapY = 8, strip = 24)
        assertEquals(listOf(ProviderSlot(0, 0, 300, 104), ProviderSlot(0, 112, 300, 144)), s)
    }
}

/** The row layout: cards 320 wide, 16 apart. */
class ProvidersDropRowTest {
    private val slots = providerSlots(listOf(200, 200, 200), columns = 3, width = 320, gapX = 16, gapY = 16, strip = 0)

    @Test fun dragRightOnePlace() = assertEquals(1, drop(slots, 0, 200f, 0f))
    @Test fun dragLeftToFirst() = assertEquals(0, drop(slots, 2, -600f, 0f))
    @Test fun dragLabelFollowsDrop() = assertEquals("Top priority", ProviderOrder.dragLabel(2, drop(slots, 2, -600f, 0f)))

    /** Two to a row: a drag straight down to the next row lands there, not one place to the right. */
    @Test fun dragDownToTheNextRow() {
        val two = providerSlots(listOf(200, 150, 180), columns = 2, width = 320, gapX = 16, gapY = 16, strip = 24)
        assertEquals(ProviderSlot(0, 240, 320, 204), two[2])
        assertEquals(2, drop(two, 0, 0f, 240f))
        assertEquals("Reduce priority", ProviderOrder.dragLabel(0, drop(two, 0, 0f, 240f)))
    }
}
