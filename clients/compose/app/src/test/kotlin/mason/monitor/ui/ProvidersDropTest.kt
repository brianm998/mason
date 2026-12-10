// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import kotlin.test.Test
import kotlin.test.assertEquals

/** Where a dragged card lands, from the heights of the cards it passes. */
class ProvidersDropTest {
    private val names = listOf("a", "b", "c")
    private val h = { _: String -> 100 }

    @Test fun smallDragStays() = assertEquals(1, dropIndex(names, 1, 40f, h))
    @Test fun dragDownPastHalf() = assertEquals(2, dropIndex(names, 1, 60f, h))
    @Test fun dragUpToTop() = assertEquals(0, dropIndex(names, 2, -250f, h))
    @Test fun neverLeavesTheList() = assertEquals(2, dropIndex(names, 1, 900f, h))
}

/** Dragging sideways in the row layout uses the card width as the step. */
class ProvidersDropRowTest {
    private val names = listOf("a", "b", "c")
    private val w = { _: String -> 336 }

    @Test fun dragRightOnePlace() = assertEquals(1, dropIndex(names, 0, 200f, w))
    @Test fun dragLeftToFirst() = assertEquals(0, dropIndex(names, 2, -600f, w))
    @Test fun dragLabelFollowsDrop() = assertEquals(
        "Top priority", mason.monitor.ProviderOrder.dragLabel(2, dropIndex(names, 2, -600f, w)),
    )
}
