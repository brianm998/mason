// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import mason.monitor.*

/**
 * The gear on a configured project (#1703). "When": the triggers of a release schedule, which are
 * registration keys, so a change is previewed, confirmed and makes no commit. "How": a link to the
 * Pipeline editor's Release tab, where an edit of `.mason/release.toml` is committed.
 */
@Composable
fun ReleaseSettingsSheet(model: MonitorModel) {
    if (!model.releaseSettingsOpen) return
    val theme = LocalTheme.current
    var t by remember { mutableStateOf(ReleaseSettings.Triggers()) }
    AlertDialog(
        onDismissRequest = { model.releaseSettingsOpen = false },
        title = { Text("Release settings: ${model.project}", style = theme.title()) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                Text("When it builds", style = theme.body())
                OutlinedTextField(t.train, { t = t.copy(train = it) }, label = { Text("Train (empty: the only one)") }, singleLine = true, modifier = Modifier.testTag("release-settings:train"))
                OutlinedTextField(t.at, { t = t.copy(at = it) }, label = { Text("Nightly at (HH:MM, empty: off)") }, singleLine = true, modifier = Modifier.testTag("release-settings:at"))
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Checkbox(t.whenDrained, { t = t.copy(whenDrained = it) }, modifier = Modifier.testTag("release-settings:when-drained"))
                    Text("Build when nothing that would ship is in flight", style = theme.body())
                }
                OutlinedTextField(t.settle, { t = t.copy(settle = it) }, label = { Text("Settle (like 10m)") }, singleLine = true, modifier = Modifier.testTag("release-settings:settle"))
                OutlinedTextField(t.minGap, { t = t.copy(minGap = it) }, label = { Text("Minimum gap (like 6h)") }, singleLine = true, modifier = Modifier.testTag("release-settings:min-gap"))
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                    OutlinedButton(onClick = { model.previewReleaseTriggers(t) }, enabled = ReleaseSettings.canSave(t), modifier = Modifier.testTag("release-settings:preview")) { Text("Preview") }
                    Button(onClick = { model.saveReleaseTriggers(t) }, enabled = model.releaseTriggerDiff != null, modifier = Modifier.testTag("release-settings:save")) { Text("Save") }
                }
                model.releaseTriggerDiff?.let { Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("release-settings:diff")) }
                model.releaseTriggerNotice?.let { Text(it, style = theme.body(), modifier = Modifier.testTag("release-settings:notice")) }
                Text("Saving changes the project's registration; nothing is committed.", style = theme.small(color = theme.muted))
                Text("How it builds", style = theme.body())
                Text(
                    "Tag pattern, version, build number, workflows, assets and private destinations are edited in the Pipeline editor and committed with the project.",
                    style = theme.body(color = theme.muted),
                )
                OutlinedButton(onClick = { model.openReleaseTab() }, modifier = Modifier.testTag("release-settings:open-tab")) { Text("Open the Release tab") }
            }
        },
        confirmButton = { TextButton(onClick = { model.releaseSettingsOpen = false }, modifier = Modifier.testTag("release-settings:close")) { Text("Close") } },
    )
}
