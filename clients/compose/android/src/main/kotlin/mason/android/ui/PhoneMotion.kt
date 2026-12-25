// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.animation.core.EaseInOut
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.compositionLocalOf
import mason.monitor.Motion

/** Off by default; see [Motion]. */
internal val LocalMotion = compositionLocalOf { Motion() }

/** The app's motion: on, and reduced when the system's animator duration scale is 0. */
internal fun phoneMotion(animatorScale: Float): Motion = Motion(enabled = true, reduced = animatorScale == 0f)

/** Turns motion on below. For the activity only. */
@Composable
internal fun PhoneMotionEnabled(animatorScale: Float, content: @Composable () -> Unit) {
    CompositionLocalProvider(LocalMotion provides phoneMotion(animatorScale), content = content)
}

internal fun <T> Motion.fastSpec(): FiniteAnimationSpec<T> = timed(fast)

internal fun <T> Motion.normalSpec(): FiniteAnimationSpec<T> = timed(normal)

/** For [count] items changing place at once. */
internal fun <T> Motion.moveSpec(count: Int = 1): FiniteAnimationSpec<T> = timed(move(count))

private fun <T> timed(milliseconds: Int): FiniteAnimationSpec<T> =
    if (milliseconds > 0) tween(milliseconds, easing = EaseInOut) else snap()
