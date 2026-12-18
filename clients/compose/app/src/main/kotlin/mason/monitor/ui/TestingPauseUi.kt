// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*

/**
 * The Testing pause button of a project (#2816): owner devices only, and where the daemon offers it
 * (`offer_testing_pause`) or, with [always], whenever no pause is on. It opens the dialog.
 */
@Composable
internal fun TestingPauseButton(model: MonitorModel, project: String, always: Boolean = false) {
    val c = model.landingCard(project) ?: return
    if (!model.canTestingPause(c, always)) return
    OutlinedButton(onClick = { model.askTestingPause(project) }, modifier = Modifier.testTag("testing-pause:$project")) { Text("Testing pause") }
}

/** One banner per paused project, with End the testing pause (confirmed first, owner only). */
@Composable
internal fun TestingPauseBanners(model: MonitorModel) {
    model.testingPauseBanners().forEach { b ->
        TestingPauseBannerView(b.text, b.project, b.canEnd) { model.askEndTestingPause(b.project) }
    }
}

/** The banner itself, a plain view so it can be drawn offscreen. */
@Composable
internal fun TestingPauseBannerView(text: String, project: String, canEnd: Boolean, end: () -> Unit) {
    val theme = LocalTheme.current
    Row(
        Modifier.padding(theme.spacing).testTag("testing-pause-banner:$project"),
        horizontalArrangement = Arrangement.spacedBy(theme.spacing),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text("$project: $text", style = theme.body(color = theme.attention), modifier = Modifier.weight(1f, fill = false))
        if (canEnd) OutlinedButton(onClick = end, modifier = Modifier.testTag("testing-pause-end:$project")) { Text("End the testing pause") }
    }
}

/** Presents the dialog and the end confirm; put it once on a page. */
@Composable
internal fun TestingPauseHost(model: MonitorModel) {
    ExpressHost(model)
    val ask = model.testingPauseAsk
    if (ask != null) {
        AlertDialog(
            onDismissRequest = { model.cancelTestingPause() },
            text = { TestingPauseDialogView(ask) { model.testingPauseAsk = it } },
            confirmButton = {
                Button(onClick = { model.confirmTestingPause() }, enabled = ask.blocker == null, modifier = Modifier.testTag("testing-pause:confirm")) { Text("Testing pause") }
            },
            dismissButton = {
                OutlinedButton(onClick = { model.cancelTestingPause() }, modifier = Modifier.testTag("testing-pause:cancel")) { Text("Cancel") }
            },
        )
    }
    ResumeTestingHost(model)
    val end = model.endTestingPauseAsk
    if (end != null) {
        AlertDialog(
            onDismissRequest = { model.cancelEndTestingPause() },
            text = { Text(TestingPauseDialog.END_CONFIRM) },
            confirmButton = {
                Button(onClick = { model.confirmEndTestingPause() }, modifier = Modifier.testTag("testing-pause-end-confirm")) { Text("End the testing pause") }
            },
            dismissButton = { OutlinedButton(onClick = { model.cancelEndTestingPause() }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun Choice(label: String, selected: Boolean, tag: String, onClick: () -> Unit) {
    OutlinedButton(onClick = onClick, modifier = Modifier.testTag(tag)) { Text((if (selected) "● " else "○ ") + label) }
}

/** The body scrolls inside this height so the dialog's buttons stay in view. */
internal val DIALOG_MAX_HEIGHT = 420.dp

/** The dialog's body: the question, the cost, the options. A plain view over the dialog model so it can be drawn offscreen. */
@Composable
internal fun TestingPauseDialogView(d: TestingPauseDialog, change: (TestingPauseDialog) -> Unit) {
    val theme = LocalTheme.current
    Column(Modifier.heightIn(max = DIALOG_MAX_HEIGHT).verticalScroll(rememberScrollState()).testTag("testing-pause:dialog"), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Text(d.title, style = theme.title(), modifier = Modifier.testTag("testing-pause:title"))
        Text(d.cost, style = theme.body(color = theme.attention))
        d.estimate?.let { Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("testing-pause:estimate")) }

        Text("Scope", style = theme.body(FontWeight.SemiBold))
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            TestingPauseDialog.SCOPES.forEach { (k, label) -> Choice(label, d.scope == k, "testing-pause:scope:$k") { change(d.copy(scope = k)) } }
        }
        Text(d.scopeNote(d.scope), style = theme.small(color = theme.muted))

        Text("Which tasks", style = theme.body(FontWeight.SemiBold))
        TestingPauseDialog.SETS.forEach { (k, label) ->
            Column {
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically) {
                    Choice(label, d.setKind == k, "testing-pause:set:$k") { change(d.copy(setKind = k)) }
                    Text(d.summary(k), style = theme.small(color = theme.muted), modifier = Modifier.testTag("testing-pause:count:$k"))
                }
                d.importantLines(k).forEach { Text(it, style = theme.small(color = theme.muted), modifier = Modifier.padding(start = 24.dp)) }
            }
        }

        Text("Batch size", style = theme.body(FontWeight.SemiBold))
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            TestingPauseDialog.BATCH_CHOICES.forEach { n -> Choice("$n", d.batchSize == n, "testing-pause:batch:$n") { change(d.copy(batchSize = n)) } }
        }
        Text("At most", style = theme.body(FontWeight.SemiBold))
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            d.hourChoices.forEach { h -> Choice("$h h", d.hours == h, "testing-pause:hours:$h") { change(d.copy(hours = h)) } }
        }
        Text("☑ ${TestingPauseDialog.FULL_TEST_LABEL} (required)", style = theme.body(), modifier = Modifier.testTag("testing-pause:full-test"))
        d.blocker?.let { Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("testing-pause:blocker")) }
    }
}
