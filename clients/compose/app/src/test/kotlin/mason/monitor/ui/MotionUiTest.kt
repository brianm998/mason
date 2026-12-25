// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.SnapSpec
import androidx.compose.animation.core.TweenSpec
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.runComposeUiTest
import mason.MasonTokens
import mason.monitor.Motion
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertIs

/** The local and its specs, composed offscreen (nothing appears on the screen). */
@OptIn(ExperimentalTestApi::class)
class MotionUiTest {
    private fun specs(m: Motion): List<FiniteAnimationSpec<Float>> = listOf(m.fastSpec(), m.normalSpec(), m.moveSpec())

    private fun assertSnaps(m: Motion) = specs(m).forEach { assertIs<SnapSpec<Float>>(it) }

    @Test fun theDefaultLocalSnaps() = runComposeUiTest {
        var seen: Motion? = null
        setContent { seen = LocalMotion.current }
        waitForIdle()
        assertSnaps(seen!!)
    }

    @Test fun enabledGivesTimedSpecs() = runComposeUiTest {
        var seen: Motion? = null
        setContent { CompositionLocalProvider(LocalReduceMotion provides false) { MotionEnabled { seen = LocalMotion.current } } }
        waitForIdle()
        assertEquals(
            listOf(MasonTokens.motionFast, MasonTokens.motionNormal, MasonTokens.motionMove),
            specs(seen!!).map { assertIs<TweenSpec<Float>>(it).durationMillis },
        )
        assertIs<SnapSpec<Float>>(seen!!.moveSpec<Float>(Motion.MOVE_LIMIT + 1))
    }

    @Test fun reducedSnapsAgain() = runComposeUiTest {
        var seen: Motion? = null
        setContent { CompositionLocalProvider(LocalReduceMotion provides true) { MotionEnabled { seen = LocalMotion.current } } }
        waitForIdle()
        assertSnaps(seen!!)
    }
}
