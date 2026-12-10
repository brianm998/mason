// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Task 2260: where a dragged provider card lands (2-D) and which drop strip is green; the Swift cases of task 2259. */
class ProviderDropTest {
    private fun r(x: Float, y: Float, w: Float, h: Float) = CardBounds(x, y, x + w, y + h)
    private fun p(x: Float, y: Float) = CardPoint(x, y)

    // Two rows of 100x100 cards, 20 apart: 0 1 2 on top, 3 4 below.
    private val grid = listOf(
        r(0f, 0f, 100f, 100f), r(120f, 0f, 100f, 100f), r(240f, 0f, 100f, 100f),
        r(0f, 120f, 100f, 100f), r(120f, 120f, 100f, 100f),
    )

    @Test fun sameRowLeftAndRight() {
        assertEquals(2, ProviderOrder.dropIndex(grid, p(250f, 50f), 1))
        assertEquals(0, ProviderOrder.dropIndex(grid, p(10f, 50f), 1))
        assertEquals(1, ProviderOrder.dropIndex(grid, p(150f, 50f), 1))
    }

    @Test fun nextRow() {
        assertEquals(3, ProviderOrder.dropIndex(grid, p(50f, 150f), 1))
        assertEquals(4, ProviderOrder.dropIndex(grid, p(150f, 210f), 0))
        // In the gap between rows, nearer the lower one.
        assertEquals(3, ProviderOrder.dropIndex(grid, p(50f, 115f), 2))
    }

    @Test fun beforeFirstAndPastLast() {
        assertEquals(0, ProviderOrder.dropIndex(grid, p(0f, 0f), 3))
        // Right of the last card, in the empty end of the second row: the nearest slot is the last.
        assertEquals(4, ProviderOrder.dropIndex(grid, p(240f, 210f), 0))
        // A one-column list: the gap between two cards resolves to the nearer one.
        val list = listOf(r(0f, 0f, 300f, 80f), r(0f, 100f, 300f, 200f))
        assertEquals(1, ProviderOrder.dropIndex(list, p(150f, 95f), 0))
        assertEquals(1, ProviderOrder.dropIndex(list, p(150f, 299f), 0))
    }

    @Test fun outsideStaysAtFrom() {
        assertEquals(1, ProviderOrder.dropIndex(grid, p(500f, 50f), 1))
        assertEquals(2, ProviderOrder.dropIndex(grid, p(50f, -10f), 2))
        assertEquals(4, ProviderOrder.dropIndex(grid, p(50f, 400f), 4))
        assertEquals(3, ProviderOrder.dropIndex(emptyList(), p(1f, 1f), 3))
    }

    @Test fun stripState() {
        // Not moved yet: green with no text above the dragged card's own slot, plain elsewhere.
        for (i in 0 until 4) {
            val s = ProviderOrder.stripState(i, 2, 2)
            assertEquals(i == 2, s.highlighted)
            assertNull(s.text)
        }
        assertTrue(ProviderOrder.stripState(0, 2, 0).highlighted)
        assertEquals("Top priority", ProviderOrder.stripState(0, 2, 0).text)
        assertEquals("Increase priority", ProviderOrder.stripState(1, 3, 1).text)
        assertEquals("Reduce priority", ProviderOrder.stripState(3, 1, 3).text)
        assertTrue(ProviderOrder.stripState(3, 1, 3).highlighted)
        for ((from, to) in listOf(2 to 0, 3 to 1, 1 to 3)) {
            for (i in 0 until 5) {
                if (i == to) continue
                val s = ProviderOrder.stripState(i, from, to)
                assertFalse(s.highlighted, "$from->$to strip $i")
                assertNull(s.text)
            }
        }
    }
}
