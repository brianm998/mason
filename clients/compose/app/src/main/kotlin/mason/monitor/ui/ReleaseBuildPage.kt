// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import mason.monitor.*
import mason.v1.ReleaseView

/**
 * The release build page (#1702): progress, CI runs, a log tail, the failure box with the buttons
 * that are safe for the outcome, artifacts, notes, the draft and the train's history. The daemon
 * pushes the view while the page is open, so the log tail follows without a poll. There is no
 * Publish control: publishing is the owner's step on GitHub. [readOnly] is the phone's view.
 */
@Composable
fun ReleaseBuildPage(model: MonitorModel, id: Long, readOnly: Boolean = false) {
    val theme = LocalTheme.current
    val v = model.releaseBuild?.takeIf { it.id == id }
    Scrolling(model, ready = v != null) {
        TextButton(onClick = { model.goBack() }, modifier = Modifier.testTag("release-build-back")) { Text("Back") }
        when {
            v == null -> Text("Loading build $id…", style = theme.body(color = theme.muted))
            !v.found -> Text("No build has the id $id.", style = theme.body(color = theme.attention))
            else -> Content(model, v, readOnly)
        }
    }
}

@Composable
private fun ColumnScope.Content(model: MonitorModel, v: ReleaseView, readOnly: Boolean) {
    val theme = LocalTheme.current
    val uri = LocalUriHandler.current
    Text(ReleaseBuild.headline(v), style = theme.title(), modifier = Modifier.testTag(ReleaseBuild.id("headline")))
    Text(if (ReleaseBuild.isRunning(v)) "running" else v.outcome, style = theme.body(color = theme.muted), modifier = Modifier.testTag(ReleaseBuild.id("outcome")))
    model.releaseRetryReplies[v.id]?.takeIf { it.isNotEmpty() }?.let {
        Text(it, style = theme.body(), modifier = Modifier.testTag(ReleaseBuild.id("retry-reply")))
    }
    val f = ReleaseBuild.failure(v)
    if (f != null) {
        Column(
            Modifier.fillMaxWidth().background(theme.attention.copy(alpha = 0.08f), RoundedCornerShape(theme.radius)).padding(theme.spacing)
                .testTag(ReleaseBuild.id("failure")),
            verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
        ) {
            if (f.step.isNotEmpty()) Text("Failed at ${f.step}", style = theme.body(color = theme.attention))
            f.messages.forEach { Text(it, style = theme.body()) }
            LogLines(f.lines)
            Text(f.nextAction, style = theme.body(), modifier = Modifier.testTag(ReleaseBuild.id("next-action")))
            if (!readOnly) Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                ReleaseBuild.buttons(v).forEach { a ->
                    TextButton(onClick = { model.pressRelease(a, v) }, modifier = Modifier.testTag(ReleaseBuild.id(a.id))) { Text(a.label) }
                }
            }
        }
    }
    Section("Progress") {
        v.steps.forEachIndexed { i, s -> Text(ReleaseBuild.stepLine(s), style = theme.body(), modifier = Modifier.testTag(ReleaseBuild.id("step:$i"))) }
        if (v.steps.isEmpty()) Text("No step has started.", style = theme.small(color = theme.muted))
    }
    Section("CI runs") {
        v.runs.forEach { r ->
            if (r.url.isNotEmpty()) Link(ReleaseBuild.runText(r)) { runCatching { uri.openUri(r.url) } }
            else Text(ReleaseBuild.runText(r), style = theme.body())
        }
        Text(ReleaseBuild.JOBS_MISSING, style = theme.small(color = theme.muted))
    }
    if (f == null && v.log_tail.isNotEmpty()) Section("Log") { LogLines(v.log_tail) }
    Section("Artifacts") {
        v.artifacts.forEach { Text("${it.name} · ${it.location}", style = theme.body()) }
        if (v.artifacts.isEmpty()) Text("None yet.", style = theme.small(color = theme.muted))
    }
    Downloads(model, v)
    Notes(model, v, readOnly)
    Section("Draft") {
        Text("Visibility: ${ReleaseBuild.visibilityText(v)}", style = theme.body(), modifier = Modifier.testTag(ReleaseBuild.id("visibility")))
        val link = ReleaseBuild.draftLink(v)
        if (link != null) Link(ReleaseBuild.DRAFT_LABEL, modifier = Modifier.testTag(ReleaseBuild.id("draft-link"))) { runCatching { uri.openUri(link) } }
        else Text(ReleaseBuild.DRAFT_MISSING, style = theme.small(color = theme.muted), modifier = Modifier.testTag(ReleaseBuild.id("draft-missing")))
    }
    Section("History") {
        ReleaseBuild.history(v).forEach { g ->
            Row(Modifier.semantics(mergeDescendants = true) {}.testTag(ReleaseBuild.id("history:${g.version}")), horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text(g.version, style = theme.body())
                g.builds.forEach { b -> Link(b.text) { if (b.id != v.id) model.go(Page.Release(b.id)) } }
            }
        }
        if (!readOnly && model.isOwner) Cleanup(model, v)
    }
}

@Composable
private fun LogLines(lines: List<String>) {
    val theme = LocalTheme.current
    Column(Modifier.testTag(ReleaseBuild.id("log"))) { lines.forEach { Text(it, style = theme.small(color = theme.muted)) } }
}

@Composable
private fun Downloads(model: MonitorModel, v: ReleaseView) {
    val theme = LocalTheme.current
    when (val st = ReleaseBuild.downloadsState(v)) {
        ReleaseBuild.DownloadsState.Hidden -> {}
        ReleaseBuild.DownloadsState.NotPublic -> Section("Downloads") {
            Text(ReleaseBuild.NOT_PUBLIC_TEXT, style = theme.body(color = theme.muted), modifier = Modifier.testTag(ReleaseBuild.id("downloads-not-public")))
        }
        is ReleaseBuild.DownloadsState.Shown -> {
            val d = v.downloads ?: return
            val color = if (st.greyed) theme.muted else theme.text
            Section("Downloads") {
                Text(ReleaseBuild.downloadsLine(d), style = theme.body(color = color), modifier = Modifier.testTag(ReleaseBuild.id("downloads-total")))
                d.assets.forEach {
                    Text(ReleaseBuild.assetLine(it), style = theme.body(color = color), modifier = Modifier.testTag(ReleaseBuild.id("downloads-asset:${it.id}")))
                }
                DownloadsChart(ReleaseBuild.downloadBars(d), ReleaseBuild.id("downloads-chart"), st.greyed)
                Link(ReleaseBuild.downloadsLinkText(v), modifier = Modifier.testTag(ReleaseBuild.id("downloads-link"))) { model.go(Page.Downloads) }
            }
        }
    }
}

@Composable
private fun Notes(model: MonitorModel, v: ReleaseView, readOnly: Boolean) {
    val theme = LocalTheme.current
    var editing by remember { mutableStateOf(false) }
    var text by remember { mutableStateOf("") }
    var confirm by remember { mutableStateOf(false) }
    Section("Notes") {
        if (v.notes.isEmpty()) Text("No notes yet.", style = theme.small(color = theme.muted))
        else Text(v.notes, style = theme.body(), modifier = Modifier.testTag(ReleaseBuild.id("notes")))
        if (v.notes_edited) Text("Edited by you.", style = theme.small(color = theme.muted))
        if (readOnly) return@Section
        if (editing) {
            OutlinedTextField(text, { text = it }, modifier = Modifier.fillMaxWidth().testTag(ReleaseBuild.id("notes-editor")))
            Row {
                TextButton(onClick = { model.send(ReleaseBuild.notesEdit(v, text)); editing = false }, modifier = Modifier.testTag(ReleaseBuild.id("notes-save"))) { Text("Save") }
                TextButton(onClick = { editing = false }) { Text("Cancel") }
            }
        } else Row {
            TextButton(onClick = { text = v.notes; editing = true }, modifier = Modifier.testTag(ReleaseBuild.id("notes-edit"))) { Text("Edit") }
            TextButton(
                onClick = { if (ReleaseBuild.regenerateNeedsConfirm(v)) confirm = true else model.send(ReleaseBuild.notesRegenerate(v, false)) },
                modifier = Modifier.testTag(ReleaseBuild.id("notes-regenerate")),
            ) { Text("Regenerate") }
        }
        if (confirm) {
            Text("Your edits to the notes will be replaced.", style = theme.small(color = theme.attention))
            Row {
                TextButton(onClick = { model.send(ReleaseBuild.notesRegenerate(v, true)); confirm = false }) { Text("Replace my edits") }
                TextButton(onClick = { confirm = false }) { Text("Keep them") }
            }
        }
    }
}

@Composable
private fun Cleanup(model: MonitorModel, v: ReleaseView) {
    val theme = LocalTheme.current
    TextButton(onClick = { model.listSupersededDrafts(v) }, modifier = Modifier.testTag(ReleaseBuild.id("cleanup"))) { Text("Delete superseded drafts") }
    val l = model.releaseCleanupList
    if (l != null && l.isNotEmpty()) {
        Text("These drafts will be deleted:", style = theme.small())
        l.forEach { Text(it, style = theme.small()) }
        Row {
            TextButton(onClick = { model.deleteSupersededDrafts(v) }, modifier = Modifier.testTag(ReleaseBuild.id("cleanup-confirm"))) { Text("Delete ${l.size}") }
            TextButton(onClick = { model.releaseCleanupList = null }) { Text("Cancel") }
        }
    }
    model.releaseCleanupResult?.let { Text(it, style = theme.small(color = theme.muted)) }
}
