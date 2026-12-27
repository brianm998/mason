// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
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
 * The one Express button of a project's landing card (#2820): owner devices only. It says "Resume testing"
 * while a pause is on, and is emphasised where the queue looks stuck.
 */
@Composable
internal fun ExpressButton(model: MonitorModel, project: String) {
    val c = model.landingCard(project) ?: return
    if ("express" !in model.landingCardActions(c)) return
    val label = model.expressLabel(c)
    val tag = Modifier.testTag("express:$project")
    if (activeTestingPause(c) != null) {
        OutlinedButton(onClick = { model.askResumeTesting(project) }, modifier = tag) { Text(label) }
        return
    }
    if (model.expressEmphasised(c)) Button(onClick = { model.askExpress(project) }, modifier = tag) { Text(label) }
    else OutlinedButton(onClick = { model.askExpress(project) }, modifier = tag) { Text(label) }
}

/** The one-line confirm of a task's or batch's Land now; [RootView] draws it once for the window. */
@Composable
internal fun LandNowHost(model: MonitorModel) {
    val target = model.landNowAsk ?: return
    AlertDialog(
        onDismissRequest = { model.cancelLandNow() },
        text = { Text(target.confirmText) },
        confirmButton = { Button(onClick = { model.confirmLandNow() }, modifier = Modifier.testTag("landnow-confirm")) { Text("Land now") } },
        dismissButton = { Button(onClick = { model.cancelLandNow() }) { Text("Cancel") } },
    )
}

/** Presents the Express dialog; [RootView] draws it once for the window. */
@Composable
internal fun ExpressHost(model: MonitorModel) {
    val ask = model.expressAsk ?: return
    val list = ask.screen == ExpressDialog.Screen.LandNow
    AlertDialog(
        onDismissRequest = { model.cancelExpress() },
        text = { ExpressDialogView(ask) { model.expressAsk = it } },
        confirmButton = {
            if (list) Button(onClick = { model.confirmExpress() }, enabled = ask.blocker == null, modifier = Modifier.testTag("express:confirm")) { Text("Land now") }
            else Button(onClick = { model.expressAsk = ask.copy(screen = ExpressDialog.Screen.LandNow) }, modifier = Modifier.testTag("express:choose-land-now")) { Text("Land now") }
        },
        dismissButton = {
            Row(horizontalArrangement = Arrangement.spacedBy(LocalTheme.current.spacingSmall)) {
                if (!list) {
                    if (ask.pauseActive) OutlinedButton(onClick = { model.expressChooseEndPause() }, modifier = Modifier.testTag("express:end-pause")) { Text("End the testing pause") }
                    else OutlinedButton(onClick = { model.expressChooseTestingPause() }, modifier = Modifier.testTag("express:choose-pause")) { Text("Testing pause") }
                }
                OutlinedButton(onClick = { model.cancelExpress() }, modifier = Modifier.testTag("express:cancel")) { Text("Cancel") }
            }
        },
    )
}

/** The dialog's body: the question, then the Land now list. A plain view over the dialog model so it can be drawn offscreen. */
@Composable
internal fun ExpressDialogView(d: ExpressDialog, change: (ExpressDialog) -> Unit) {
    val theme = LocalTheme.current
    Column(Modifier.heightIn(max = DIALOG_MAX_HEIGHT).verticalScroll(rememberScrollState()).testTag("express:dialog"), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Text("Express: ${d.project}", style = theme.title(), modifier = Modifier.testTag("express:title"))
        if (d.screen == ExpressDialog.Screen.Choose) {
            Text(ExpressDialog.QUESTION, style = theme.body(), modifier = Modifier.testTag("express:question"))
            return@Column
        }
        ExpressCheck("Check all", d.allChecked, "express:check-all") { change(d.setAll(it)) }
        if (d.batchRows.isNotEmpty()) {
            Text("Running batch ${d.runningBatch}", style = theme.body(FontWeight.SemiBold))
            d.batchRows.forEach { ExpressRowView(d, it, change) }
        }
        if (d.queuedRows.isNotEmpty()) {
            Text("Queued", style = theme.body(FontWeight.SemiBold))
            d.queuedRows.forEach { ExpressRowView(d, it, change) }
        }
        if (d.rows.isEmpty()) Text("Nothing is landing here.", style = theme.small(color = theme.muted))
        d.outcomeLines.forEach { Text(it, style = theme.small(color = theme.muted)) }
        d.blocker?.let { Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("express:blocker")) }
    }
}

@Composable
private fun ExpressRowView(d: ExpressDialog, r: ExpressRow, change: (ExpressDialog) -> Unit) {
    val theme = LocalTheme.current
    Row(verticalAlignment = Alignment.CenterVertically) {
        Checkbox(checked = r.task in d.checked, onCheckedChange = { change(d.toggle(r.task)) }, enabled = r.canLand, modifier = Modifier.testTag("express:task:${r.task}"))
        Column {
            Text("${r.key} ${r.title}", style = theme.body())
            Text(r.outcome, style = theme.small(color = theme.muted))
        }
    }
}

@Composable
private fun ExpressCheck(label: String, on: Boolean, tag: String, set: (Boolean) -> Unit) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        Checkbox(checked = on, onCheckedChange = set, modifier = Modifier.testTag(tag))
        Text(label, style = LocalTheme.current.body())
    }
}

/** The yellow "Testing paused" label of a paused project's landing card. */
@Composable
internal fun TestingPausedPill(model: MonitorModel, project: String) {
    val c = model.landingCard(project) ?: return
    if (activeTestingPause(c) == null) return
    val theme = LocalTheme.current
    Text(
        TestingPauseText.PAUSED_LABEL, style = theme.small(color = theme.attention).copy(fontWeight = FontWeight.Bold),
        modifier = Modifier.background(theme.attentionTint, androidx.compose.foundation.shape.RoundedCornerShape(50))
            .padding(horizontal = 8.dp, vertical = 2.dp).testTag("testing-paused:$project"),
    )
}

/** Resume testing's own confirmation: the pause's progress and what resuming does. */
@Composable
internal fun ResumeTestingDialogView(d: ResumeTestingDialog) {
    val theme = LocalTheme.current
    Column(Modifier.testTag("resume-testing:dialog"), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Text(d.title, style = theme.title())
        Text(d.progress, style = theme.body(FontWeight.SemiBold))
        d.consequences.forEach { Text(it, style = theme.body()) }
    }
}

/** Presents the Resume testing dialog. */
@Composable
internal fun ResumeTestingHost(model: MonitorModel) {
    val ask = model.resumeTestingAsk ?: return
    AlertDialog(
        onDismissRequest = { model.cancelResumeTesting() },
        text = { ResumeTestingDialogView(ask) },
        confirmButton = {
            Button(onClick = { model.confirmResumeTesting() }, modifier = Modifier.testTag("resume-testing:confirm")) { Text(ResumeTestingDialog.CONFIRM) }
        },
        dismissButton = {
            OutlinedButton(onClick = { model.cancelResumeTesting() }, modifier = Modifier.testTag("resume-testing:cancel")) { Text(ResumeTestingDialog.CANCEL) }
        },
    )
}
