// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.MonitorModel
import mason.monitor.SettingsSnapshot
import mason.monitor.TestGroups
import mason.monitor.TestGroupsDraft

/**
 * The project settings' "Test groups" section (docs/test-groups.md): the groups as saved, or the
 * draft being edited. Edits change the draft only; Save sends them as one change.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun TestGroupsBody(model: MonitorModel, snapshot: SettingsSnapshot) {
    val theme = LocalTheme.current
    val saved = snapshot.testGroups
    if (saved == null) {
        Text(TestGroups.UNSUPPORTED, style = theme.body(color = theme.muted))
        return
    }
    val canEdit = model.canEditTestGroups
    val base = TestGroupsDraft.of(saved)
    val draft = model.activeTestGroupsDraft ?: base
    val dirty = draft != base
    if (!canEdit) Note(TestGroups.OWNER_ONLY)
    if (draft.rows.isEmpty()) {
        if (saved.groups.isEmpty()) {
            Text(TestGroups.NO_GROUPS, style = theme.body())
            if (canEdit) {
                TextButton(onClick = { model.presetTestGroups() }, modifier = Modifier.testTag("settings:test-groups:preset")) { Text("Set up three groups") }
                Note("Under 1 s, 1 to 20 s and over 20 s. Nothing changes until you save.")
            }
        } else {
            Text(TestGroups.OFF_DRAFT, style = theme.body())
        }
    } else {
        draft.rows.forEach { row -> key(row.id) { GroupCard(model, row, draft, saved, canEdit) } }
        Note(TestGroups.NIGHTLY_REASON)
        Note(draft.landingText)
        if (saved.groups.isNotEmpty()) {
            if (dirty) Note(TestGroups.COUNTS)
            Text(saved.unmeasuredText, style = theme.body(color = theme.muted), modifier = Modifier.testTag("settings:test-groups:unmeasured"))
        }
    }
    model.testGroupsError?.let {
        Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("settings:test-groups:refused"))
    }
    if (canEdit) FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        if (draft.rows.isNotEmpty()) {
            TextButton(onClick = { model.editTestGroups { it.add() } }, modifier = Modifier.testTag("settings:test-groups:add")) { Text("Add group") }
            TextButton(onClick = { model.editTestGroups { TestGroupsDraft() } }, modifier = Modifier.testTag("settings:test-groups:off")) { Text("Turn groups off") }
        }
        if (dirty) {
            Button(onClick = { model.saveTestGroups() }, enabled = draft.isValid && !model.testGroupsSaving, modifier = Modifier.testTag("settings:test-groups:save")) { Text("Save") }
            TextButton(onClick = { model.cancelTestGroups() }, enabled = !model.testGroupsSaving, modifier = Modifier.testTag("settings:test-groups:cancel")) { Text("Cancel") }
        }
    }
    model.testGroupsAsk?.let { ask ->
        AlertDialog(
            onDismissRequest = { model.testGroupsAsk = null },
            title = { Text("Save this change?") },
            text = { Text(ask) },
            confirmButton = { TextButton(onClick = { model.saveTestGroups(confirmed = true) }, modifier = Modifier.testTag("settings:test-groups:confirm")) { Text("Save") } },
            dismissButton = { TextButton(onClick = { model.testGroupsAsk = null }) { Text("Keep editing") } },
        )
    }
}

@Composable
private fun Note(text: String) {
    val theme = LocalTheme.current
    Text(text, style = theme.small(color = theme.muted))
}

@Composable
private fun Problem(text: String?) {
    val theme = LocalTheme.current
    if (text != null) Text(text, style = theme.small(color = theme.attention))
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun GroupCard(model: MonitorModel, row: TestGroupsDraft.Row, draft: TestGroupsDraft, saved: TestGroups, canEdit: Boolean) {
    val theme = LocalTheme.current
    val id = row.id
    fun change(c: (TestGroupsDraft.Row) -> TestGroupsDraft.Row) = model.editTestGroups { it.update(id, c) }
    val shape = RoundedCornerShape(theme.radius)
    Column(
        Modifier.widthIn(max = 560.dp).fillMaxWidth().background(theme.surface, shape)
            .border(BorderStroke(1.dp, theme.border), shape).padding(theme.spacing).testTag("settings:test-groups:$id"),
        verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            Text(
                "${row.name.ifEmpty { "New group" }}: ${draft.rangeText(id)}",
                style = theme.body(FontWeight.SemiBold), modifier = Modifier.weight(1f).testTag("settings:test-groups:$id:range"),
            )
            if (canEdit) TextButton(onClick = { model.editTestGroups { it.remove(id) } }, modifier = Modifier.testTag("settings:test-groups:$id:remove")) { Text("Remove") }
        }
        OutlinedTextField(
            value = row.name, onValueChange = { v -> change { it.copy(name = v) } }, label = { Text("Name") },
            singleLine = true, enabled = canEdit, textStyle = theme.body(), isError = draft.error(id, TestGroupsDraft.Field.NAME) != null,
            modifier = Modifier.widthIn(max = 240.dp).fillMaxWidth().testTag("settings:test-groups:$id:name"),
        )
        Problem(draft.error(id, TestGroupsDraft.Field.NAME))
        if (!draft.isLast(id)) {
            OutlinedTextField(
                value = row.upTo, onValueChange = { v -> change { it.copy(upTo = v) } }, label = { Text("Up to (seconds)") },
                singleLine = true, enabled = canEdit, textStyle = theme.body(), isError = draft.error(id, TestGroupsDraft.Field.BORDER) != null,
                modifier = Modifier.widthIn(max = 160.dp).fillMaxWidth().testTag("settings:test-groups:$id:border"),
            )
            Problem(draft.error(id, TestGroupsDraft.Field.BORDER))
        }
        Text("Runs in", style = theme.body())
        FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            Choice("Develop", row.develop, canEdit, "settings:test-groups:$id:develop") { v -> change { it.copy(develop = v) } }
            Choice("Testing", row.testing, canEdit, "settings:test-groups:$id:testing") { v -> change { it.copy(testing = v) } }
            Choice("Landing", row.landing, canEdit, "settings:test-groups:$id:landing") { v -> change { it.copy(landing = v) } }
            Choice("Nightly", true, false, "settings:test-groups:$id:nightly") {}
        }
        Text("A failing test", style = theme.body())
        val failureEnabled = canEdit && !saved.paired
        FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            listOf(Triple(false, "Stops work", "stops"), Triple(true, "Warning only", "warns")).forEach { (warn, label, tag) ->
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.clickable(enabled = failureEnabled) { change { it.copy(warnOnly = warn) } },
                ) {
                    RadioButton(selected = row.warnOnly == warn, enabled = failureEnabled, onClick = { change { it.copy(warnOnly = warn) } }, modifier = Modifier.testTag("settings:test-groups:$id:$tag"))
                    Text(label, style = theme.body(color = if (warn && row.warnOnly) theme.slow else theme.text))
                }
            }
        }
        if (saved.paired && canEdit) Note(TestGroups.LOCAL_ONLY)
        if (saved.groups.any { it.name == row.name }) {
            Text(saved.summaryText(row.name), style = theme.body(), modifier = Modifier.testTag("settings:test-groups:$id:count"))
            val suites = saved.suites[row.name].orEmpty()
            if (suites.isNotEmpty()) {
                var open by remember { mutableStateOf(false) }
                TextButton(onClick = { open = !open }, modifier = Modifier.testTag("settings:test-groups:$id:suites")) { Text(if (open) "Hide time per suite" else "Time per suite") }
                if (open) suites.forEach { Note(TestGroups.suiteText(it)) }
            }
        } else {
            Note("Tests are counted after saving.")
        }
    }
}

@Composable
private fun Choice(label: String, on: Boolean, enabled: Boolean, tag: String, set: (Boolean) -> Unit) {
    val theme = LocalTheme.current
    Row(verticalAlignment = Alignment.CenterVertically) {
        Checkbox(checked = on, onCheckedChange = set, enabled = enabled, modifier = Modifier.testTag(tag))
        Text(label, style = theme.body())
    }
}
