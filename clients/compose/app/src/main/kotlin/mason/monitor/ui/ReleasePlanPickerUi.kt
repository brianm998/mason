// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.Checkbox
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import mason.monitor.*

/** The release-plan picker (#1701): tick the tasks a build waits for, choose what happens when they have all landed, make the plan. A viewer sees it disabled. */
@Composable
fun ReleasePlanPickerUi(model: MonitorModel) {
    val s = model.releasePlan ?: return
    val theme = LocalTheme.current
    val canAct = model.canAct
    val ids = (model.releasePlanCandidates() + s.selected).distinct().sorted()
    AlertDialog(
        onDismissRequest = { model.closeReleasePlan() },
        modifier = Modifier.widthIn(min = 520.dp),
        title = { Text("Build when these land: ${s.project}", style = theme.title()) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                ReleasePlans.progressLine(model.releases?.trains?.firstOrNull { it.name == s.train }?.plan)?.let {
                    Text(it, style = theme.body(), modifier = Modifier.testTag("release-plan:progress"))
                }
                s.plans.forEachIndexed { i, l -> Text(l, style = theme.small(color = theme.muted), modifier = Modifier.testTag("release-plan:existing:$i")) }
                Column(Modifier.heightIn(max = 240.dp).verticalScroll(rememberScrollState())) {
                    ids.forEach { t ->
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(t in s.selected, { model.toggleReleasePlanTask(t) }, enabled = canAct, modifier = Modifier.testTag("release-plan:task:$t"))
                            Text("Task $t", style = theme.body())
                        }
                    }
                }
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                    ReleasePlans.actions.forEach { a ->
                        TextButton(
                            onClick = { model.setReleasePlanAction(a) }, enabled = canAct && a != s.action,
                            modifier = Modifier.testTag("release-plan:action:$a"),
                        ) { Text(ReleasePlans.actionLabel(a)) }
                    }
                }
                Text(ReleasePlans.completionSentence(s.action), style = theme.small(color = theme.muted), modifier = Modifier.testTag("release-plan:sentence"))
                s.error?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("release-plan:error")) }
                ReleasePlans.disabledReason(canAct)?.let {
                    Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("release-plan:why"))
                }
            }
        },
        confirmButton = {
            Button(onClick = { model.createReleasePlan() }, enabled = ReleasePlans.canCreate(s, canAct), modifier = Modifier.testTag("release-plan:create")) {
                Text("Make plan")
            }
        },
        dismissButton = { Button(onClick = { model.closeReleasePlan() }, modifier = Modifier.testTag("release-plan:cancel")) { Text("Cancel") } },
    )
}

/** "Add to release plan" on a task page: opens the picker with this task ticked. */
@Composable
fun AddToReleasePlanButton(model: MonitorModel, task: Long) {
    val t = model.releases?.trains?.firstOrNull { it.setup == mason.v1.SetupState.SETUP_CONFIGURED } ?: return
    if (model.project.isEmpty()) return
    Button(
        onClick = { model.openReleasePlan(t.name, listOf(task)) }, enabled = model.canAct,
        modifier = Modifier.testTag("release-plan:add:$task"),
    ) { Text("Add to release plan") }
}
