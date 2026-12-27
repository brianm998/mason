// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector1D
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.foundation.layout.Box
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer

/** One line of a card: [value] is what it was last drawn with, so that a line on its way out still draws. */
internal class FadingLine<K, V>(val key: K, var value: V, val alpha: Animatable<Float, AnimationVector1D>) {
    var leaving = false
}

/**
 * The lines of a card (#3766): when the card's size changes, a line that appears fades in and a line that goes
 * fades out in its place. Every other change of the lines is immediate, as is the first value.
 */
internal class LineFades<K : Comparable<K>, V> {
    private var lines = listOf<FadingLine<K, V>>()
    private var size: Any? = null

    fun update(size: Any, next: List<Pair<K, V>>, fade: Boolean): List<FadingLine<K, V>> {
        val resized = this.size != null && this.size != size
        val first = this.size == null
        this.size = size
        val animate = fade && resized && !first
        val old = lines.associateBy { it.key }
        val kept = next.map { (k, v) ->
            val line = old[k]
            if (line == null) FadingLine(k, v, Animatable(if (animate) 0f else 1f))
            else line.also {
                it.value = v
                it.leaving = false
            }
        }
        val present = next.mapTo(HashSet()) { it.first }
        // A change of size decides afresh; otherwise a line already on its way out goes on fading.
        val gone = lines.filter { it.key !in present && (animate || (!resized && it.leaving)) }
        gone.forEach { it.leaving = true }
        lines = (kept + gone).sortedBy { it.key }
        return lines
    }

    fun drop(line: FadingLine<K, V>) { lines = lines - line }
}

/** Draws [lines] in the order of their keys, fading those a new [size] adds or takes away. */
@Composable
internal fun <K : Comparable<K>, V> Fading(
    size: Any,
    lines: List<Pair<K, V>>,
    spec: FiniteAnimationSpec<Float>,
    fade: Boolean,
    content: @Composable (K, V) -> Unit,
) {
    val state = remember { LineFades<K, V>() }
    var dropped by remember { mutableStateOf(0) }
    dropped // read: a line that has faded out leaves the composition
    for (line in state.update(size, lines, fade)) {
        key(line.key) {
            val leaving = line.leaving
            val alpha = line.alpha
            LaunchedEffect(alpha, leaving) {
                val goal = if (leaving) 0f else 1f
                if (alpha.value != goal) alpha.animateTo(goal, spec)
                if (leaving) { state.drop(line); dropped++ }
            }
            Box(Modifier.graphicsLayer { this.alpha = alpha.value }) { content(line.key, line.value) }
        }
    }
}
