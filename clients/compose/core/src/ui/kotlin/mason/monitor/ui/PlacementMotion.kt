// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector2D
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.VectorConverter
import androidx.compose.foundation.layout.offset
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
import kotlin.math.roundToInt

/**
 * Moves the element to each new place in its parent with [spec] instead of a jump. When [enabled]
 * is false it goes straight there, and slides from its last place once enabled again.
 *
 * Compiled into the desktop app and into the Android app, like the rest of this folder.
 */
internal fun Modifier.animatePlacement(enabled: Boolean, spec: () -> FiniteAnimationSpec<IntOffset>): Modifier = composed {
    val scope = rememberCoroutineScope()
    val on by rememberUpdatedState(enabled)
    val timing by rememberUpdatedState(spec)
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
            if (a.targetValue != t) scope.launch { a.animateTo(t, timing()) }
            a.value - t
        }
}

private class PlacementAnimation {
    /** The place in the parent, as state so that a new place re-runs the offset. */
    var target by mutableStateOf<IntOffset?>(null)
    var last: IntOffset? = null
    var anim: Animatable<IntOffset, AnimationVector2D>? = null
}
