// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.MasonTokens
import kotlin.test.Test
import kotlin.test.assertEquals

class MotionTest {
    private fun durations(m: Motion) = listOf(m.fast, m.normal, m.move)

    @Test fun offByDefault() {
        assertEquals(listOf(0, 0, 0), durations(Motion()))
    }

    @Test fun onTakesTheTokens() {
        assertEquals(
            listOf(MasonTokens.motionFast, MasonTokens.motionNormal, MasonTokens.motionMove),
            durations(Motion(enabled = true)),
        )
    }

    @Test fun reducedIsAtOnce() {
        assertEquals(listOf(0, 0, 0), durations(Motion(enabled = true, reduced = true)))
    }

    @Test fun tooManyItemsMoveAtOnce() {
        val on = Motion(enabled = true)
        assertEquals(150, Motion.MOVE_LIMIT)
        assertEquals(MasonTokens.motionMove, on.move(Motion.MOVE_LIMIT))
        assertEquals(0, on.move(Motion.MOVE_LIMIT + 1))
    }
}
