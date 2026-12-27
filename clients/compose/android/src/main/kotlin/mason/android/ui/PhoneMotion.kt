// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import mason.monitor.Motion
import mason.monitor.ShownRow
import mason.monitor.ShownRows
import mason.monitor.ui.animatePlacement
import mason.monitor.ui.distinctKeys
import mason.monitor.ui.moveSpec
import mason.monitor.ui.normalSpec

/** Off by default; see [Motion]. */
internal val LocalMotion = compositionLocalOf { Motion() }

/** The app's motion: on, and reduced when the system's animator duration scale is 0. */
internal fun phoneMotion(animatorScale: Float): Motion = Motion(enabled = true, reduced = animatorScale == 0f)

/** Turns motion on below. For the activity only. */
@Composable
internal fun PhoneMotionEnabled(animatorScale: Float, content: @Composable () -> Unit) {
    CompositionLocalProvider(LocalMotion provides phoneMotion(animatorScale), content = content)
}

/** A task row's identity: its task id, told apart by occurrence if a list repeats one. */
internal typealias RowKey = Pair<Long, Int>

internal fun rowKeys(ids: List<Long>): List<RowKey> = distinctKeys(ids)

/** How many of the rows that stay are at another position in [after] than in [before]. */
internal fun rowsMoved(before: List<RowKey>, after: List<RowKey>): Int {
    val was = before.withIndex().associate { (i, k) -> k to i }
    return after.withIndex().count { (i, k) -> was[k]?.let { it != i } == true }
}

/**
 * What one list of task rows animates (#3782). [update] takes each list as drawn. Nothing animates
 * on the first list, on another project's or on the first one of a new connection: [generation]
 * changes then, so that the rows are composed anew.
 */
internal class RowMotion {
    private var keys: List<RowKey>? = null
    private var project = ""
    private var connection = 0
    private var added: Set<RowKey> = emptySet()

    var generation = 0
        private set
    /** Rows slide to their new places. */
    var slide = false
        private set
    /** The rows that changed position in the latest list. */
    var moved = 0
        private set

    /** [next] is null while there is no list yet; the one after it is a first list. */
    fun update(next: List<RowKey>?, project: String, connection: Int, motion: Motion) {
        val last = keys.takeIf { project == this.project && connection == this.connection }
        keys = next
        this.project = project
        this.connection = connection
        if (next == null || last == null) {
            generation++
            slide = false
            moved = 0
            added = emptySet()
            return
        }
        moved = rowsMoved(last, next)
        slide = motion.move(moved) > 0
        added = if (motion.normal > 0) next.toSet() - last.toSet() else emptySet()
    }

    /** A row composed now fades in. */
    fun fades(key: RowKey): Boolean = key in added
}

/** One task's row in [shown]: it slides when its place changes, and fades in when it is new. */
@Composable
internal fun Modifier.movingRow(shown: RowMotion, key: RowKey): Modifier {
    val motion = LocalMotion.current
    // Decided once, when the row is first composed.
    val alpha = remember { Animatable(if (shown.fades(key)) 0f else 1f) }
    LaunchedEffect(alpha) { if (alpha.value != 1f) alpha.animateTo(1f, motion.normalSpec()) }
    val moved = shown.moved
    return animatePlacement(shown.slide) { motion.moveSpec(moved) }.graphicsLayer { this.alpha = alpha.value }
}

/** How many of the keys in both lists stand in another order among themselves. */
internal fun rowsReordered(before: List<String>, after: List<String>): Int {
    val kept = before.filter(after.toHashSet()::contains)
    val now = after.filter(before.toHashSet()::contains)
    return kept.indices.count { kept[it] != now.getOrNull(it) }
}

/**
 * What one list on the Landing page or Home's preview animates (#3783). A row that comes or goes
 * opens or shuts, so the rest follow it without a slide of their own; rows slide only when they
 * change order. Nothing animates on the first list or on another [update] epoch.
 */
internal class MovingRows<T> {
    private val shown = ShownRows<T>()
    private var last: List<Pair<String, T>> = emptyList()
    private var epoch: Any? = null

    val generation get() = shown.generation
    var slide = false
        private set
    var moved = 0
        private set

    fun update(next: List<Pair<String, T>>, epoch: Any, motion: Motion): List<ShownRow<T>> {
        // Composing the same list again must not cut a slide short.
        if (next != last || epoch != this.epoch) {
            moved = if (epoch == this.epoch) rowsReordered(last.map { it.first }, next.map { it.first }) else 0
            slide = moved > 0 && motion.move(moved) > 0
            last = next
            this.epoch = epoch
        }
        return shown.update(next, epoch, motion.normal > 0)
    }

    fun drop(key: String) = shown.drop(key)
}

/** [items] as keyed rows of the enclosing column: new ones fade in, gone ones fade out, reordered ones slide. */
@Composable
internal fun <T> MovingList(items: List<Pair<String, T>>, epoch: Any, row: @Composable (T, Boolean) -> Unit) {
    val motion = LocalMotion.current
    val list = remember { MovingRows<T>() }
    list.update(items, epoch, motion).forEach { r ->
        key(list.generation, r.key) {
            val state = remember { MutableTransitionState(!r.entering) }
            state.targetState = !r.leaving
            val moved = list.moved
            AnimatedVisibility(
                state,
                Modifier.animatePlacement(list.slide) { motion.moveSpec(moved) },
                enter = expandVertically(motion.normalSpec()) + fadeIn(motion.normalSpec()),
                exit = shrinkVertically(motion.normalSpec()) + fadeOut(motion.normalSpec()),
            ) { Column { row(r.value, r.leaving) } }
            if (r.leaving) LaunchedEffect(state.isIdle, state.currentState) {
                if (state.isIdle && !state.currentState) list.drop(r.key)
            }
        }
    }
}
