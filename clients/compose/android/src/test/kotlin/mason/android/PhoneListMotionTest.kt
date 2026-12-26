// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.RowMotion
import mason.android.ui.phoneMotion
import mason.android.ui.rowKeys
import mason.android.ui.rowsMoved
import mason.monitor.Motion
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
}
