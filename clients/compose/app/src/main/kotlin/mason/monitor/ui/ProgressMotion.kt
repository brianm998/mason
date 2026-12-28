// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.remember

/**
 * A progress fraction as it is shown (task #3774): it grows over the normal spec and goes down at once, so a bar
 * never runs backwards. The first value is shown at once; a caller starts over with `key`. Call the result in the
 * layout or draw phase, so that a frame does not recompose.
 */
@Composable
internal fun rememberGrowing(target: Float): () -> Float {
    val motion = LocalMotion.current
    if (motion.normal == 0) return { target }
    val shown = remember { Animatable(target) }
    LaunchedEffect(target) {
        if (target > shown.value) shown.animateTo(target, motion.normalSpec()) else shown.snapTo(target)
    }
    // The smaller of the two: a lower target shows in this frame, before the effect has run.
    return { minOf(shown.value, target) }
}
