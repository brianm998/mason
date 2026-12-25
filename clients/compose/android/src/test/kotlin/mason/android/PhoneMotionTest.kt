// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.SnapSpec
import androidx.compose.animation.core.TweenSpec
import mason.MasonTokens
import mason.android.ui.fastSpec
import mason.android.ui.moveSpec
import mason.android.ui.normalSpec
import mason.android.ui.phoneMotion
import mason.monitor.Motion
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PhoneMotionTest {
    private fun specs(m: Motion): List<FiniteAnimationSpec<Float>> = listOf(m.fastSpec(), m.normalSpec(), m.moveSpec())

    private fun assertSnaps(m: Motion) = specs(m).forEach { assertTrue(it is SnapSpec<*>) }

    @Test fun offSnaps() = assertSnaps(Motion())

    @Test fun onGivesTimedSpecs() {
        assertEquals(
            listOf(MasonTokens.motionFast, MasonTokens.motionNormal, MasonTokens.motionMove),
            specs(phoneMotion(1f)).map { (it as TweenSpec<*>).durationMillis },
        )
    }

    @Test fun aZeroAnimatorScaleSnaps() = assertSnaps(phoneMotion(0f))
}
