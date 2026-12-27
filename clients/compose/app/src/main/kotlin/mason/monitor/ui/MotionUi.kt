// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.spring
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.ui.Modifier
import mason.monitor.Motion

/** Off by default; see [Motion]. */
internal val LocalMotion = compositionLocalOf { Motion() }

/** Turns motion on below, honouring [LocalReduceMotion]. For the app's window roots only, not `RootView`, which tests compose. */
@Composable
internal fun MotionEnabled(content: @Composable () -> Unit) {
    CompositionLocalProvider(LocalMotion provides Motion(enabled = true, reduced = LocalReduceMotion.current), content = content)
}

/**
 * [animatePlacement] with the desktop's spring. [enabled] is false for the dragged card, which
 * follows the pointer.
 */
internal fun Modifier.animatePlacement(enabled: Boolean): Modifier =
    animatePlacement(enabled) { spring(stiffness = Spring.StiffnessMediumLow) }
