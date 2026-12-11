// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import mason.monitor.MonitorModel
import mason.monitor.OwnerAction
import mason.monitor.openOwnerActionHelp
import mason.monitor.tickOwnerItem
import mason.v1.TaskDetailView

/**
 * An owner-action task's checklist (#2252): a row per item with its status, a Done button on each
 * item not done, and Get help. What each row says is decided in `OwnerAction` (core).
 */
@Composable
internal fun OwnerActionChecklist(model: MonitorModel, task: Long, detail: TaskDetailView) {
    val theme = LocalTheme.current
    Section("Checklist") {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
            Text(OwnerAction.progressLine(detail), style = theme.body(FontWeight.SemiBold), modifier = Modifier.testTag("owner-action:progress"))
            if (model.canAct) Pill("Get help", modifier = Modifier.testTag("owner-action:help")) { model.openOwnerActionHelp(task) }
        }
        model.chatOpenError?.let {
            Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("owner-action:help:error"))
        }
        OwnerAction.rows(detail).forEach { r ->
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                    Text(r.name, style = theme.body(FontWeight.SemiBold))
                    Text(r.kind, style = theme.small(color = theme.muted))
                    Text(
                        r.chip, style = theme.small(color = if (r.done) theme.muted else theme.attention),
                        modifier = Modifier.testTag("owner-action:chip:${r.name}"),
                    )
                }
                if (r.how.isNotEmpty()) LinkedText(model, r.how, theme.body(), selectable = true)
                if (r.encoding.isNotEmpty()) Text(r.encoding, style = theme.small(color = theme.muted))
                if (model.canAct) {
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                        if (r.canTick) Pill("Done", modifier = Modifier.testTag("owner-action:done:${r.name}")) { model.tickOwnerItem(task, r.name) }
                        Pill("Get help", modifier = Modifier.testTag("owner-action:help:${r.name}")) { model.openOwnerActionHelp(task, r.name) }
                    }
                }
                model.ownerActionErrors[OwnerAction.errorKey(task, r.name)]?.let {
                    Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("owner-action:error:${r.name}"))
                }
            }
        }
    }
}
