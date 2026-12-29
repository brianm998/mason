// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.*
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import mason.monitor.*

/**
 * Task #4214, decision 4027: stands where a view will be until masond sends it. Nothing is drawn for
 * the first second, then a spinner; from 10 s the elapsed time too. [name] is the page's own name,
 * where it is not the view's.
 */
@Composable
internal fun ViewLoading(model: MonitorModel, view: AwaitedView, name: String? = null, modifier: Modifier = Modifier) {
    if (model.loadState(view) == null) return
    var ticks by remember { mutableStateOf(0) }
    val motion = LocalMotion.current
    // Task #4475: a desktop test counts a waiting `delay` as work, so a tick that starts over never lets its
    // clock go idle. The app turns motion on (reduced motion too, so the time still counts up); tests do not.
    if (motion.enabled) LaunchedEffect(view) { while (true) { delay(500); ticks++ } }
    // Read so that each tick draws again: the model's clock is not observed.
    ticks.let { }
    if (model.loadState(view) == ViewLoadState.Hidden) return
    val theme = LocalTheme.current
    Row(
        modifier.semantics(mergeDescendants = true) {}.testTag("loading:${view.id}"),
        horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        // A still hourglass with less motion asked for, and where motion is off (tests): a spinner never
        // lets a test's clock go idle.
        if (!motion.enabled || motion.reduced) Text("⌛", style = theme.body(color = theme.muted))
        else CircularProgressIndicator(Modifier.size(14.dp), color = theme.muted, strokeWidth = 2.dp)
        Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            Text(model.loadingText(view, name), style = theme.body(color = theme.muted))
            model.slowText(view)?.let { Text(it, style = theme.body(color = theme.muted)) }
        }
    }
}
