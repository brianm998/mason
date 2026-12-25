// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector2D
import androidx.compose.animation.core.EaseInOut
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.snap
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.layout.offset
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.unit.IntOffset
import kotlinx.coroutines.launch
import mason.monitor.Motion
import kotlin.math.roundToInt

/** Off by default; see [Motion]. */
internal val LocalMotion = compositionLocalOf { Motion() }

/** Turns motion on below, honouring [LocalReduceMotion]. For the app's window roots only, not `RootView`, which tests compose. */
@Composable
internal fun MotionEnabled(content: @Composable () -> Unit) {
    CompositionLocalProvider(LocalMotion provides Motion(enabled = true, reduced = LocalReduceMotion.current), content = content)
}

internal fun <T> Motion.fastSpec(): FiniteAnimationSpec<T> = timed(fast)

internal fun <T> Motion.normalSpec(): FiniteAnimationSpec<T> = timed(normal)

/** For [count] items changing place at once. */
internal fun <T> Motion.moveSpec(count: Int = 1): FiniteAnimationSpec<T> = timed(move(count))

private fun <T> timed(milliseconds: Int): FiniteAnimationSpec<T> =
    if (milliseconds > 0) tween(milliseconds, easing = EaseInOut) else snap()

/**
 * Moves the element to each new place in its parent with a spring instead of a jump. When [enabled]
 * is false (the dragged card, which follows the pointer) it goes straight there, and slides from
 * its last place once enabled again. [spec] is how it moves.
 */
internal fun Modifier.animatePlacement(
    enabled: Boolean,
    spec: FiniteAnimationSpec<IntOffset> = spring(stiffness = Spring.StiffnessMediumLow),
): Modifier = composed {
    val scope = rememberCoroutineScope()
    val on by rememberUpdatedState(enabled)
    val how by rememberUpdatedState(spec)
    val holder = remember { PlacementAnimation() }
    onPlaced { holder.target = it.positionInParent().let { p -> IntOffset(p.x.roundToInt(), p.y.roundToInt()) } }
        .offset {
            val t = holder.target ?: return@offset IntOffset.Zero
            if (!on) {
                holder.anim = null
                holder.last = t
                return@offset IntOffset.Zero
            }
            val a = holder.anim ?: Animatable(holder.last ?: t, IntOffset.VectorConverter).also { holder.anim = it }
            if (a.targetValue != t) scope.launch { a.animateTo(t, how) }
            a.value - t
        }
}

private class PlacementAnimation {
    /** The place in the parent, as state so that a new place re-runs the offset. */
    var target by mutableStateOf<IntOffset?>(null)
    var last: IntOffset? = null
    var anim: Animatable<IntOffset, AnimationVector2D>? = null
}
