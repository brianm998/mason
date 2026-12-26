// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.core.EaseInOut
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.tween
import mason.monitor.Motion

internal fun <T> Motion.fastSpec(): FiniteAnimationSpec<T> = timed(fast)

internal fun <T> Motion.normalSpec(): FiniteAnimationSpec<T> = timed(normal)

/** For [count] items changing place at once. */
internal fun <T> Motion.moveSpec(count: Int = 1): FiniteAnimationSpec<T> = timed(move(count))

private fun <T> timed(milliseconds: Int): FiniteAnimationSpec<T> =
    if (milliseconds > 0) tween(milliseconds, easing = EaseInOut) else snap()
