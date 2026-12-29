// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import mason.monitor.*
import mason.v1.IntakeRefine

/**
 * The Intake page (#1753): issues from the trackers of every project, grouped by what each needs
 * next. Issue text is plain text: no link in it is followed.
 */
@Composable
fun IntakePage(model: MonitorModel) {
    val theme = LocalTheme.current
    val groups = model.intakeGroups()
    var open by remember { mutableStateOf<String?>(null) }
    var note by remember { mutableStateOf("") }
    var dismissReason by remember { mutableStateOf("") }
    var asking by remember { mutableStateOf<IntakeEntry?>(null) }
    var confirmPost by remember { mutableStateOf(false) }
    var editing by remember { mutableStateOf<List<IntakePartEdit>>(emptyList()) }
    val uri = LocalUriHandler.current

    fun act(name: String, e: IntakeEntry) {
        when (name) {
            "Enqueue" -> if (e.task != 0L) model.intakeApprove(e.task, explore = true) else model.intakeTake(e.project, e.number, queued = true)
            "Propose" -> model.intakeTake(e.project, e.number, queued = false)
            "Refine" -> { model.intakeRefine(e.task, note); note = "" }
            "Answer" -> { model.intakeNote(e.task, note, post = false); note = "" }
            "Add note" -> { asking = e; confirmPost = note.isNotBlank() }
            "Ask reporter" -> {
                val b = e.brief
                if (b != null && note.isEmpty()) note = Intake.askReporterText(b) else { asking = e; confirmPost = note.isNotBlank() }
            }
            "Approve", "Approve anyway" -> model.intakeApprove(e.task, explore = name == "Approve anyway")
            "Approve and explore", "Approve as one" -> model.intakeApprove(e.task, explore = true)
            "Approve split" -> model.intakeApproveSplit(e.task)
            "Dismiss" -> if (e.task != 0L) model.reject(e.task, dismissReason) else model.intakeDismiss(e.project, e.number, dismissReason)
            "Reject" -> model.reject(e.task, dismissReason)
            "Open issue" -> if (e.url.isNotEmpty()) runCatching { uri.openUri(e.url) }
        }
    }

    Scrolling(model) {
        Column(Modifier.testTag("intake-page"), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
            Section(SectionPages.title("intake")) {
                if (model.sidebar == null) ViewLoading(model, mason.monitor.AwaitedView.Sidebar, SectionPages.title("intake"))
                else if (groups.isEmpty()) Text("Nothing is waiting in intake.", style = theme.body(color = theme.muted))
                if (model.intakeNeedsYouCount > 0) {
                    Text("${model.intakeNeedsYouCount} need you", style = theme.body(FontWeight.SemiBold, theme.attention),
                        modifier = Modifier.testTag("intake:needs-you-count"))
                }
                groups.forEach { (g, entries) ->
                    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                        Text("${g.title} (${entries.size})", style = theme.body(FontWeight.SemiBold),
                            modifier = Modifier.testTag("intake-group:${g.key}"))
                        entries.forEach { e ->
                            EntryRow(model, e, open == e.id) { open = if (open == e.id) null else e.id }
                            if (open == e.id) {
                                Detail(model, e, note, { note = it }, dismissReason, { dismissReason = it }, editing, { editing = it }, ::act)
                            }
                        }
                    }
                }
            }
        }
    }

    asking?.let { e ->
        fun send(post: Boolean) {
            if (e.task != 0L) model.intakeNote(e.task, note, post)
            note = ""
            asking = null
        }
        if (confirmPost) AlertDialog(
            onDismissRequest = { asking = null },
            title = { Text("Post this note to the issue?") },
            text = { Text("Everyone who can read the issue will see it.", style = theme.body()) },
            confirmButton = { TextButton({ send(true) }, modifier = Modifier.testTag("intake-post")) { Text("Post to issue") } },
            dismissButton = {
                Row {
                    TextButton({ send(false) }, modifier = Modifier.testTag("intake-private")) { Text("Keep it private") }
                    TextButton({ asking = null }) { Text("Cancel") }
                }
            },
        )
    }
}

@Composable
private fun EntryRow(model: MonitorModel, e: IntakeEntry, isOpen: Boolean, toggle: () -> Unit) {
    val theme = LocalTheme.current
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), modifier = Modifier.clickable(onClick = toggle).testTag(e.id)) {
        Text(e.project, style = theme.body(color = theme.muted), maxLines = 1)
        Text("#${e.number}", style = theme.body(FontWeight.SemiBold), maxLines = 1)
        Text(e.title, style = theme.body(), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
        if (e.outsider) Text("outside", style = theme.small(color = theme.attention), maxLines = 1)
        if (e.author.isNotEmpty()) Text(e.author, style = theme.body(color = theme.muted), maxLines = 1)
        if (e.createdMs > 0) {
            val now = model.daemonNow()
            Text(Format.duration(if (now > e.createdMs) now - e.createdMs else 0), style = theme.body(color = theme.muted), maxLines = 1)
        }
        e.labels.forEach { Text(it, style = theme.small(color = theme.muted), maxLines = 1) }
        if (e.summary.isNotEmpty()) Text(e.summary, style = theme.body(color = theme.muted), maxLines = 1, overflow = TextOverflow.Ellipsis)
        Text(if (isOpen) "▾" else "▸", style = theme.body(color = theme.muted))
    }
}

@Composable
private fun Detail(
    model: MonitorModel, e: IntakeEntry,
    note: String, setNote: (String) -> Unit,
    reason: String, setReason: (String) -> Unit,
    editing: List<IntakePartEdit>, setEditing: (List<IntakePartEdit>) -> Unit,
    act: (String, IntakeEntry) -> Unit,
) {
    val theme = LocalTheme.current
    Column(Modifier.padding(start = theme.spacingLarge), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        if (e.body.isNotEmpty()) Text(e.body, style = theme.body())
        e.brief?.let { Brief(it) }
        if (e.task != 0L) Link("Open the task and its chat") { model.go(Page.Task(e.task)) }
        if (model.canAct) {
            val brief = e.brief
            if (e.group == IntakeGroup.Split && brief != null) SplitEditor(model, e, brief, editing, setEditing)
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                Intake.buttons(e, splitSupported = true).forEach { n ->
                    Pill(n, modifier = Modifier.testTag("intake-action:$n:${e.id}")) { act(n, e) }
                }
            }
            if (e.task != 0L) {
                OutlinedTextField(note, setNote, label = { Text("Note") },
                    modifier = Modifier.fillMaxWidth().testTag("intake-note:${e.id}"))
            }
            if (e.group == IntakeGroup.New || e.group == IntakeGroup.Proposed || e.group == IntakeGroup.NeedsYou) {
                OutlinedTextField(reason, setReason, label = { Text("Reason for dismissing") }, singleLine = true,
                    modifier = Modifier.fillMaxWidth().testTag("intake-reason:${e.id}"))
            }
        }
    }
}

@Composable
private fun Brief(b: IntakeRefine) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            Text("Brief: ${b.verdict.ifEmpty { b.marker }}", style = theme.body(FontWeight.SemiBold))
            if (b.stale) Text("stale", style = theme.body(color = theme.attention), modifier = Modifier.testTag("intake-stale"))
            if (b.earlier_briefs > 0) Text("${b.earlier_briefs} earlier", style = theme.body(color = theme.muted))
        }
        if (b.why.isNotEmpty()) Text(b.why, style = theme.body())
        if (b.questions_for_owner.isNotEmpty()) {
            Text("For you", style = theme.body(FontWeight.SemiBold))
            b.questions_for_owner.forEach { Text("• $it", style = theme.body()) }
        }
        if (b.questions_for_reporter.isNotEmpty()) {
            Text("For the reporter", style = theme.body(FontWeight.SemiBold))
            b.questions_for_reporter.forEach { Text("• $it", style = theme.body()) }
        }
        if (b.verdict == "needs_owner") Text("${b.retries_left} automatic re-refines left", style = theme.body(color = theme.muted))
        b.parts.forEachIndexed { i, p -> Text("${i + 1}. ${p.title}", style = theme.body()) }
    }
}

/** The parts of a split: rename, remove, then keep. Approve split uses what was kept. */
@Composable
private fun SplitEditor(model: MonitorModel, e: IntakeEntry, b: IntakeRefine, editing: List<IntakePartEdit>, setEditing: (List<IntakePartEdit>) -> Unit) {
    val theme = LocalTheme.current
    val parts = editing.ifEmpty { b.parts.map(::IntakePartEdit) }
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        parts.forEachIndexed { i, p ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                OutlinedTextField(p.title, { v -> setEditing(parts.mapIndexed { j, x -> if (j == i) x.copy(title = v) else x }) },
                    singleLine = true, modifier = Modifier.weight(1f).testTag("intake-part-title:$i"))
                Pill("Remove", modifier = Modifier.testTag("intake-part-remove:$i")) {
                    setEditing(parts.mapIndexed { j, x -> if (j == i) x.copy(drop = true) else x })
                }
                if (p.drop) Text("removed", style = theme.body(color = theme.muted))
            }
        }
        Pill("Save parts", modifier = Modifier.testTag("intake-split-save")) {
            model.intakeSaveSplit(e.task, parts)
            setEditing(emptyList())
        }
    }
}
