// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.widthIn
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import mason.monitor.*

/** The Release now dialog (#1701): what will ship, the Version field with the daemon's verdict, the read-only build number, who misses the build, Dry run and Build. A viewer sees it all disabled. */
@Composable
fun ReleaseDialogUi(model: MonitorModel) {
    val s = model.releaseDialog ?: return
    val theme = LocalTheme.current
    val canAct = model.canAct
    // The verdict is asked for after a short pause in typing.
    LaunchedEffect(s.version) {
        delay(300)
        model.checkReleaseVersion()
    }
    AlertDialog(
        onDismissRequest = { model.closeReleaseDialog() },
        modifier = Modifier.widthIn(min = 520.dp),
        title = { Text("Release now: ${s.project}", style = theme.title()) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                Text(
                    ReleaseDialog.landedLine("the last build", s.accounting?.sinceBuild ?: emptyList(), s.accounting?.sinceBuildCount ?: s.counts.since_build),
                    style = theme.body(), modifier = Modifier.testTag("release-dialog:since-build"),
                )
                Text(
                    ReleaseDialog.landedLine("the last public release", s.accounting?.sincePublic ?: emptyList(), s.accounting?.sincePublicCount ?: s.counts.since_public),
                    style = theme.body(), modifier = Modifier.testTag("release-dialog:since-public"),
                )
                OutlinedTextField(
                    s.version, { model.setReleaseVersion(it) }, label = { Text("Version") }, singleLine = true, enabled = canAct,
                    modifier = Modifier.testTag("release-dialog:version"),
                )
                ReleaseDialog.refusalLine(s)?.let {
                    Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("release-dialog:refusal"))
                }
                Text("Build ${s.build}", style = theme.body(color = theme.muted), modifier = Modifier.testTag("release-dialog:build"))
                ReleaseDialog.missLine(s)?.let { Text(it, style = theme.body(), modifier = Modifier.testTag("release-dialog:miss")) }
                Text(ReleaseDialog.sentence(emptyList()), style = theme.small(color = theme.muted), modifier = Modifier.testTag("release-dialog:sentence"))
                if (s.confirmEmpty) {
                    Text(ReleaseDialog.EMPTY_CONFIRM, style = theme.body(color = theme.attention), modifier = Modifier.testTag("release-dialog:empty"))
                }
                s.error?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("release-dialog:error")) }
                s.report?.let { Text(it, style = theme.mono(), modifier = Modifier.testTag("release-dialog:report")) }
                ReleaseDialog.disabledReason(canAct)?.let {
                    Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("release-dialog:why"))
                }
            }
        },
        confirmButton = {
            Button(
                onClick = { model.buildRelease() }, enabled = ReleaseDialog.canBuild(s, canAct),
                modifier = Modifier.testTag("release-dialog:build-button"),
            ) { Text(if (s.confirmEmpty) "Build anyway" else "Build") }
        },
        dismissButton = {
            Column {
                Button(
                    onClick = { model.dryRunRelease() }, enabled = ReleaseDialog.canBuild(s, canAct),
                    modifier = Modifier.testTag("release-dialog:dry-run"),
                ) { Text("Dry run") }
                Button(onClick = { model.closeReleaseDialog() }, modifier = Modifier.testTag("release-dialog:cancel")) { Text("Cancel") }
            }
        },
    )
}
