// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.MaterialTheme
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

/** One red problem row of a phone project card: the line and the control that follows its diagnosis (task 3294). */
@Composable
internal fun PhoneProblemRows(model: MonitorModel, c: ProjectCardContent, onOpen: (Page) -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        for (row in c.problems) {
            val tag = "problem:${c.project}:${row.key}"
            Row(Modifier.fillMaxWidth().testTag(tag), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    row.line, style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.weight(1f).let { m -> if (row.open.isEmpty()) m else m.clickable { Page.from(row.open)?.let(onOpen) } },
                )
                val control = model.problemControl(c.project, row)
                val address = model.problemAddress(c.project, row)
                when {
                    control is ProblemControl.Fix ->
                        OutlinedButton(onClick = { model.fixProblem(c.project, row.key) }, enabled = model.canAct, modifier = Modifier.testTag("$tag:fix")) { Text(control.label) }
                    control is ProblemControl.MakeFixes ->
                        OutlinedButton(onClick = { model.openProblemSheet(c.project, row.key, control.id) }, enabled = model.canAct, modifier = Modifier.testTag("$tag:make-fixes")) { Text(control.label) }
                    address != null ->
                        Text(control.label, Modifier.clickable { Page.from(address)?.let(onOpen) }.testTag("$tag:link"), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.primary)
                    else -> Text(control.label, Modifier.testTag("$tag:status"), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
        model.problemNotice?.takeIf { it.isNotEmpty() }?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
    }
}

/** The Make fixes sheet: the plan, the evidence and an option's buttons; a code change offers its three routes. */
@Composable
internal fun PhoneProblemSheet(model: MonitorModel) {
    val sheet = model.problemSheet ?: return
    val view = model.diagnosisView?.takeIf { it.id == sheet.diagnosis.toString() }
    val card = view?.let { ProblemCardContent.parse(it.card) }
    AlertDialog(
        onDismissRequest = { model.closeProblemSheet() },
        title = { Text(card?.ask ?: "Make fixes") },
        text = {
            Column(Modifier.testTag("problem-sheet"), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (card == null) {
                    Text("Reading the diagnosis…", style = MaterialTheme.typography.bodySmall)
                } else {
                    if (card.why.isNotEmpty()) Text(card.why, style = MaterialTheme.typography.bodyMedium)
                    card.evidence.forEach { Text("• $it", style = MaterialTheme.typography.bodySmall) }
                    card.options.forEach { o ->
                        val fix = o.fix
                        Text(o.label + if (o.recommended) " (recommended)" else "", style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
                        if (fix != null) {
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
                if (sheet.error.isNotEmpty()) Text(sheet.error, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error)
            }
        },
        confirmButton = {},
        dismissButton = { TextButton(onClick = { model.closeProblemSheet() }) { Text("Close") } },
    )
}

/**
 * The diagnosis page (`mason://diagnosis/<id>`): subject, model, state, the transcript so far and
 * the card when ready. The phone has no chat page, so Talk to it is left to the Mac or desktop monitor.
 */
@Composable
fun PhoneDiagnosisPage(model: MonitorModel, id: String) {
    val view = model.diagnosisView?.takeIf { it.id == id }
    Column(Modifier.fillMaxWidth().padding(16.dp).testTag("diagnosis:page"), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        when {
            view == null -> Text("Waiting for the diagnosis…")
            view.missing -> Text("No diagnosis $id was found.")
            else -> {
                Text(listOf(view.subject, view.ran_on, view.state).filter { it.isNotEmpty() }.joinToString(" · "), fontWeight = FontWeight.SemiBold)
                for (m in model.diagnosisMessages) {
                    if (m.text.isNotEmpty()) Text(m.text, Modifier.testTag("diagnosis:line:${m.id}"), style = MaterialTheme.typography.bodyMedium)
                }
                ProblemCardContent.parse(view.card)?.let { card ->
                    Text(card.ask, fontWeight = FontWeight.SemiBold)
                    if (card.why.isNotEmpty()) Text(card.why)
                    card.evidence.forEach { Text("• $it", style = MaterialTheme.typography.bodySmall) }
                    card.options.forEach { Text("${it.index + 1}. ${it.label}" + if (it.recommended) " (recommended)" else "") }
                }
                Text("Talking to it opens on the Mac or desktop monitor.", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
    }
}
