// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.MonitorModel
import mason.monitor.OwnerAction
import mason.monitor.SessionOrigin
import mason.monitor.openOwnerActionHelp
import mason.monitor.tickOwnerItem
import mason.monitor.untickOwnerItem
import mason.v1.TaskDetailView

/**
 * An owner-action task's checklist (#2252, #2330): a card per item with Done or Undo, its typed
 * blocks with code in copyable boxes, and Get help. What each card says is decided in `OwnerAction`.
 */
@Composable
internal fun OwnerActionChecklist(model: MonitorModel, task: Long, detail: TaskDetailView) {
    val theme = LocalTheme.current
    // Done cards the owner opened again; kept while the page is open.
    var expanded by remember { mutableStateOf(setOf<String>()) }
    Section("Checklist") {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
            Text(OwnerAction.progressLine(detail, model.daemonNow()), style = theme.body(FontWeight.SemiBold), modifier = Modifier.testTag("owner-action:progress"))
            if (model.canAct) Pill("Get help", modifier = Modifier.testTag("owner-action:help")) { model.openOwnerActionHelp(task) }
        }
        model.chatOpenError?.let {
            Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("owner-action:help:error"))
        }
        HandoffNoticeLine(model) { it.origin == SessionOrigin.Help(task) }
        OwnerAction.rows(detail).forEach { r ->
            // A new one for another project's view or a new connection: its first state does not animate.
            key(model.headerStamp, task, r.name) {
                OwnerActionCard(model, task, r, r.name in expanded) {
                    expanded = if (r.name in expanded) expanded - r.name else expanded + r.name
                }
            }
        }
    }
}

@Composable
private fun OwnerActionCard(model: MonitorModel, task: Long, r: OwnerAction.Row, open: Boolean, toggle: () -> Unit) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    val collapsed = OwnerAction.isCollapsed(r, open)
    Column(
        Modifier.fillMaxWidth().alpha(if (r.done) 0.7f else 1f).background(theme.surface, shape).border(1.dp, theme.border, shape)
            .padding(theme.spacing).testTag("owner-action:card:${r.name}"),
        verticalArrangement = Arrangement.spacedBy(theme.spacing),
    ) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            Row(
                Modifier.weight(1f).clickable(enabled = r.done) { toggle() }.testTag("owner-action:header:${r.name}"),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing),
            ) {
                if (r.done) Text("✓", style = theme.body(color = theme.muted))
                Text("${r.number}.", style = theme.body(color = theme.muted))
                Text(r.name, style = theme.body(FontWeight.SemiBold))
                Text(r.kind, style = theme.small(color = theme.muted))
                Text(
                    r.chip, style = theme.small(color = if (r.done) theme.muted else theme.attention),
                    modifier = Modifier.testTag("owner-action:chip:${r.name}"),
                )
            }
            if (model.canAct) {
                if (r.canTick) Pill("Done", prominent = true, modifier = Modifier.testTag("owner-action:done:${r.name}")) { model.tickOwnerItem(task, r.name) }
                else if (r.canUndo) Pill("Undo", modifier = Modifier.testTag("owner-action:undo:${r.name}")) { model.untickOwnerItem(task, r.name) }
            }
        }
        Disclosure(!collapsed, theme.spacing) {
            r.blocks.forEachIndexed { n, b -> BlockView(model, r, n, b) }
            if (r.verify.isNotEmpty()) Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text("How to tell it worked", style = theme.small(FontWeight.SemiBold))
                Inline(model, r, 1000, OwnerAction.inlineRuns(r.verify))
            }
            if (r.encoding.isNotEmpty()) Text(r.encoding, style = theme.small(color = theme.muted))
            if (model.canAct) Pill("Get help", modifier = Modifier.testTag("owner-action:help:${r.name}")) { model.openOwnerActionHelp(task, r.name) }
        }
        model.ownerActionErrors[OwnerAction.errorKey(task, r.name)]?.let {
            Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("owner-action:error:${r.name}"))
        }
    }
}

@Composable
private fun BlockView(model: MonitorModel, r: OwnerAction.Row, n: Int, b: OwnerAction.Block) {
    val theme = LocalTheme.current
    val copyTag = "owner-action:copy:${r.name}:$n"
    when (b) {
        is OwnerAction.Block.Text -> Inline(model, r, n, b.runs)
        is OwnerAction.Block.Command -> CodeBox(model, b.run, copyTag, b.caption)
        is OwnerAction.Block.Edit -> Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                androidx.compose.foundation.text.selection.SelectionContainer { Text(b.file, style = theme.mono(theme.text)) }
                CopyIconButton(model, b.file, "owner-action:copy-file:${r.name}:$n")
            }
            Text(b.action, style = theme.small())
            CodeBox(model, b.content, copyTag)
        }
        is OwnerAction.Block.Content -> CodeBox(model, b.text, copyTag, b.label)
    }
}

/** Text with inline code as copyable chips. Text without any keeps its task links. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun Inline(model: MonitorModel, r: OwnerAction.Row, n: Int, runs: List<OwnerAction.Run>) {
    val theme = LocalTheme.current
    if (runs.all { it is OwnerAction.Run.Plain }) {
        LinkedText(model, runs.joinToString("") { (it as OwnerAction.Run.Plain).text }, theme.body(), Modifier.fillMaxWidth(), selectable = true)
    } else {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            runs.forEachIndexed { k, run ->
                when (run) {
                    is OwnerAction.Run.Plain -> run.text.split(" ").filter { it.isNotEmpty() }.forEach { Text(it, style = theme.body()) }
                    is OwnerAction.Run.Code -> CodeChip(model, run.text, "owner-action:chip-copy:${r.name}:$n:$k")
                }
            }
        }
    }
}
