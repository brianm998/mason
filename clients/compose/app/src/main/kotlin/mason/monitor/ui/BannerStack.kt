// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import mason.monitor.ShownRows

/**
 * What one banner draws. Build these outside composition: the lambda must keep what it captured,
 * so that a leaving row shows its last content.
 */
internal class BannerContent(val draw: @Composable () -> Unit)

/**
 * The banner rows, one under another, with a 1 dp line between neighbours. A row slides open as
 * it arrives and shut as it goes; see [ShownRows] for when nothing animates.
 */
@Composable
internal fun BannerStack(rows: List<Pair<String, BannerContent>>, epoch: Any?) {
    val theme = LocalTheme.current
    val motion = LocalMotion.current
    val holder = remember { ShownRows<BannerContent>() }
    Column {
        holder.update(rows, epoch, motion.normal > 0).forEachIndexed { i, row ->
            key(row.key) {
                val state = remember(holder.generation) { MutableTransitionState(!row.entering) }
                state.targetState = !row.leaving
                AnimatedVisibility(
                    state,
                    enter = expandVertically(motion.normalSpec()) + fadeIn(motion.normalSpec()),
                    exit = shrinkVertically(motion.normalSpec()) + fadeOut(motion.normalSpec()),
                ) {
                    Column {
                        if (i > 0) Box(Modifier.fillMaxWidth().height(1.dp).background(theme.border).testTag("row-divider:$i"))
                        row.value.draw()
                    }
                }
                if (row.leaving) LaunchedEffect(state.isIdle, state.currentState) {
                    if (state.isIdle && !state.currentState) holder.drop(row.key)
                }
            }
        }
    }
}
