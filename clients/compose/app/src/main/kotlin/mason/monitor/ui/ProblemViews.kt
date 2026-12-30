// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*

/**
 * One row per red problem of a project card (task 3294): the line, and to its right the control that
 * follows the problem's diagnosis. The rules are in core (`ProjectProblemRow`, `ProblemControl`).
 */
@Composable
internal fun ProblemRows(model: MonitorModel, c: ProjectCardContent) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        c.problems.forEach { row ->
            val tag = "problem:${c.project}:${row.key}"
            Row(Modifier.fillMaxWidth().testTag(tag), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text(
                    row.line,
                    style = theme.body(color = if (c.healthLevel == "error") theme.attention else theme.slow).copy(fontWeight = FontWeight.SemiBold),
                    modifier = Modifier.weight(1f).let { m -> if (row.open.isEmpty()) m else m.clickable { model.openHealth(row.open) } }.testTag("$tag:line"),
                )
                val control = model.problemControl(c.project, row)
                val address = model.problemAddress(c.project, row)
                when {
                    control is ProblemControl.Fix ->
                        OutlinedButton(onClick = { model.fixProblem(c.project, row.key) }, enabled = model.canAct, modifier = Modifier.testTag("$tag:fix")) { Text(control.label) }
                    control is ProblemControl.MakeFixes ->
                        OutlinedButton(onClick = { model.openProblemSheet(c.project, row.key, control.id) }, enabled = model.canAct, modifier = Modifier.testTag("$tag:make-fixes")) { Text(control.label) }
                    address != null ->
                        Link(control.label, theme.small(), Modifier.testTag("$tag:link")) { model.open(address) }
                    else -> Text(control.label, style = theme.small(color = theme.muted), modifier = Modifier.testTag("$tag:status"))
                }
            }
        }
        model.problemNotice?.takeIf { it.isNotEmpty() }?.let { Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("problem-notice")) }
    }
}

/** The Make fixes sheet: the agent's plan and evidence, and an option's buttons; a code change offers its three routes. */
@Composable
internal fun ProblemSheetHost(model: MonitorModel) {
    val sheet = model.problemSheet ?: return
    val theme = LocalTheme.current
    val view = model.diagnosisView?.takeIf { it.id == sheet.diagnosis.toString() }
    val card = view?.let { ProblemCardContent.parse(it.card) }
    AlertDialog(
        onDismissRequest = { model.closeProblemSheet() },
        title = { Text(card?.ask ?: "Make fixes") },
        text = {
            Column(Modifier.testTag("problem-sheet"), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                if (card == null) {
                    Text("Reading the diagnosis…", style = theme.small(color = theme.muted))
                } else {
                    if (card.why.isNotEmpty()) Text(card.why, style = theme.body())
                    card.evidence.forEach { Text("• $it", style = theme.small(color = theme.muted)) }
                    card.options.forEach { o ->
                        val fix = o.fix
                        Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                            Text(o.label + if (o.recommended) " (recommended)" else "", style = theme.body(FontWeight.SemiBold))
                            if (fix != null) {
                                fix.parts.forEach { Text(it.title, style = theme.small(color = theme.muted)) }
                                card.routeChoices(fix).forEach { r ->
                                    OutlinedButton(
                                        onClick = { model.answerProblem(sheet.project, sheet.key, o.index + 1, r.route) },
                                        enabled = !sheet.sending && model.canAct,
                                        modifier = Modifier.testTag("problem-sheet:route:${o.index}:${r.route}"),
                                    ) { Text(r.title + (if (r.recommended) " (recommended)" else "") + (if (r.note.isNotEmpty()) " · ${r.note}" else "")) }
                                }
                            } else {
                                OutlinedButton(
                                    onClick = { model.answerProblem(sheet.project, sheet.key, o.index + 1, null) },
                                    enabled = !sheet.sending && model.canAct,
                                    modifier = Modifier.testTag("problem-sheet:option:${o.index}"),
                                ) { Text(o.label) }
                            }
                        }
                    }
                }
                if (sheet.error.isNotEmpty()) Text(sheet.error, style = theme.small(color = theme.attention), modifier = Modifier.testTag("problem-sheet:error"))
            }
        },
        confirmButton = {},
        dismissButton = { TextButton(onClick = { model.closeProblemSheet() }, modifier = Modifier.testTag("problem-sheet:close")) { Text("Close") } },
    )
}

/** One diagnosis session (`mason://diagnosis/<id>`): subject, model, state, the live transcript, the card when ready and Talk to it. */
@Composable
fun DiagnosisPage(model: MonitorModel, id: String) {
    val theme = LocalTheme.current
    val view = model.diagnosisView?.takeIf { it.id == id }
    Scrolling(model, ready = true) {
        Text("Diagnosis $id", style = theme.title(), modifier = Modifier.testTag("diagnosis:title"))
        if (view == null) {
            Text("Waiting for the diagnosis…", style = theme.small(color = theme.muted), modifier = Modifier.testTag("diagnosis:waiting"))
        } else if (view.missing) {
            Text("No diagnosis $id was found.", style = theme.body(), modifier = Modifier.testTag("diagnosis:missing"))
        } else {
            val facts = listOf(view.subject, view.ran_on, view.state).filter { it.isNotEmpty() }.joinToString(" · ")
            Text(facts, style = theme.body(FontWeight.SemiBold), modifier = Modifier.testTag("diagnosis:facts"))
            ChatTranscript(model, model.diagnosisTranscript, Modifier.fillMaxWidth().height(420.dp).testTag("diagnosis:transcript"))
            ProblemCardContent.parse(view.card)?.let { card ->
                Column(Modifier.testTag("diagnosis:card"), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                    Text(card.ask, style = theme.body(FontWeight.SemiBold))
                    if (card.why.isNotEmpty()) Text(card.why, style = theme.body())
                    card.evidence.forEach { Text("• $it", style = theme.small(color = theme.muted)) }
                    card.options.forEach { Text("${it.index + 1}. ${it.label}" + if (it.recommended) " (recommended)" else "", style = theme.body()) }
                }
            }
            OutlinedButton(onClick = { model.talkToDiagnosis(id) }, enabled = model.canAct, modifier = Modifier.testTag("diagnosis:talk")) { Text("Talk to it") }
            HandoffNoticeLine(model) { it.origin == SessionOrigin.Diagnosis(id) }
            model.diagnosisChatError?.let { Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("diagnosis:chat-error")) }
        }
    }
}
