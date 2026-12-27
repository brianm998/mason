// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.MovingRows
import mason.android.ui.PhoneLandingItem
import mason.android.ui.RowMotion
import mason.android.ui.phoneLandingItems
import mason.android.ui.phoneMotion
import mason.android.ui.rowKeys
import mason.android.ui.rowsMoved
import mason.android.ui.rowsReordered
import mason.monitor.Motion
import mason.v1.BatchLine
import mason.v1.DebtLine
import mason.v1.LandingView
import mason.v1.TaskRow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PhoneListMotionTest {
    private val on = phoneMotion(1f)

    private fun keys(vararg ids: Long) = rowKeys(ids.toList())

    private fun opened(vararg ids: Long, motion: Motion = on) = RowMotion().apply { update(keys(*ids), "", 1, motion) }

    @Test fun rowKeysAreUnique() {
        val k = keys(1, 2, 1, 1)
        assertEquals(k.size, k.toSet().size)
    }

    @Test fun countsTheRowsThatChangedPlace() {
        assertEquals(0, rowsMoved(keys(1, 2, 3), keys(1, 2, 3)))
        assertEquals(2, rowsMoved(keys(1, 2, 3), keys(2, 3)))
        assertEquals(2, rowsMoved(keys(1, 2, 3), keys(2, 1, 3)))
        assertEquals(0, rowsMoved(keys(1, 2), keys(1, 2, 3)))
    }

    @Test fun theFirstListAnimatesNothing() {
        val m = opened(1, 2)
        assertFalse(m.slide)
        assertFalse(m.fades(keys(1)[0]))
    }

    @Test fun aChangedListSlidesAndFadesOnlyTheNewRow() {
        val m = opened(1, 2)
        val generation = m.generation
        m.update(keys(3, 2), "", 1, on)
        assertTrue(m.slide)
        assertEquals(generation, m.generation)
        assertTrue(m.fades(keys(3)[0]))
        assertFalse(m.fades(keys(2)[0]))
    }

    @Test fun motionOffOrReducedSnaps() {
        for (motion in listOf(Motion(), phoneMotion(0f))) {
            val m = opened(1, 2, motion = motion)
            m.update(keys(3, 2, 1), "", 1, motion)
            assertFalse(m.slide)
            assertFalse(m.fades(keys(3)[0]))
        }
    }

    @Test fun moreThanTheLimitMovingSnaps() {
        fun slides(moving: Int): Boolean {
            val ids = LongArray(moving + 1) { it.toLong() }
            val m = opened(*ids)
            m.update(rowKeys(ids.drop(1)), "", 1, on)
            assertEquals(moving, m.moved)
            return m.slide
        }
        assertTrue(slides(Motion.MOVE_LIMIT))
        assertFalse(slides(Motion.MOVE_LIMIT + 1))
    }

    @Test fun anotherProjectConnectionOrAMissingListStartsOver() {
        val changes = listOf<(RowMotion) -> Unit>(
            { it.update(keys(2, 1, 3), "other", 1, on) },
            { it.update(keys(2, 1, 3), "", 2, on) },
            { it.update(null, "", 1, on); it.update(keys(2, 1, 3), "", 1, on) },
        )
        for (change in changes) {
            val m = opened(1, 2)
            val generation = m.generation
            change(m)
            assertNotEquals(generation, m.generation)
            assertFalse(m.slide)
            assertFalse(m.fades(keys(3)[0]))
        }
    }

    private fun landing(queue: List<Long>, batches: List<Long> = emptyList(), debts: List<Long> = emptyList(), phase: String = "verifying") =
        phoneLandingItems(LandingView(
            queue = queue.map { TaskRow(id = it) },
            batches = batches.map { BatchLine(id = it, phase = phase) },
            debts = debts.map { DebtLine(id = it) },
        ))

    private fun shownLanding(motion: Motion = on, vararg lists: List<Pair<String, PhoneLandingItem>>) =
        MovingRows<PhoneLandingItem>().let { rows -> rows to lists.map { rows.update(it, "" to 1, motion) }.last() }

    @Test fun landingKeysAreUniqueAcrossQueueBatchesAndDebtsWithTheSameNumbers() {
        val k = landing(listOf(1, 2), listOf(1, 2), listOf(1, 2)).map { it.first }
        assertEquals(listOf("h:queue", "q:1", "q:2", "h:batches", "b:1", "b:2", "h:debts", "d:1", "d:2"), k)
        assertEquals(listOf("h:queue", "q:none"), landing(emptyList()).map { it.first })
    }

    @Test fun aTaskLeavingTheQueueShutsItsRowAndNothingElseSlides() {
        val (rows, shown) = shownLanding(on, landing(listOf(1, 2), listOf(7)), landing(listOf(2), listOf(7)))
        assertEquals(listOf("q:1"), shown.filter { it.leaving }.map { it.key })
        assertFalse(shown.any { it.entering })
        assertFalse(rows.slide)
        rows.drop("q:1")
        assertEquals(landing(listOf(2), listOf(7)).map { it.first }, rows.update(landing(listOf(2), listOf(7)), "" to 1, on).map { it.key })
    }

    @Test fun onlyAReorderSlidesAndANewPhaseTextAnimatesNothing() {
        assertEquals(0, rowsReordered(listOf("a", "b", "c"), listOf("b", "c", "d")))
        assertEquals(2, rowsReordered(listOf("a", "b", "c"), listOf("b", "a", "c")))
        val reordered = landing(listOf(2, 1), listOf(7))
        val (rows, _) = shownLanding(on, landing(listOf(1, 2), listOf(7)), reordered)
        assertTrue(rows.slide)
        rows.update(reordered, "" to 1, on)
        assertTrue(rows.slide)
        val shown = rows.update(landing(listOf(2, 1), listOf(7), phase = "red"), "" to 1, on)
        assertFalse(rows.slide)
        assertFalse(shown.any { it.entering || it.leaving })
    }

    @Test fun landingSnapsFirstWithMotionOffOrReducedAndOnAnotherProjectOrConnection() {
        val before = landing(listOf(1, 2))
        val after = landing(listOf(3, 2, 1))
        val (first, opened) = shownLanding(on, before)
        assertFalse(first.slide || opened.any { it.entering })
        for (motion in listOf(Motion(), phoneMotion(0f))) {
            val (rows, shown) = shownLanding(motion, before, after)
            assertFalse(rows.slide)
            assertEquals(after.map { it.first }, shown.map { it.key })
            assertFalse(shown.any { it.entering || it.leaving })
        }
        for (epoch in listOf("other" to 1, "" to 2)) {
            val (rows, _) = shownLanding(on, before)
            val shown = rows.update(after, epoch, on)
            assertFalse(rows.slide || shown.any { it.entering || it.leaving })
        }
    }
}
