// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import mason.monitor.*
import mason.monitor.ui.FollowProviderLive

/**
 * The Provider settings, full screen on the phone (task 3315): a tab per account in priority order,
 * the name, pause and sessions, and the model MASON uses for each tier. The same commands as the desktop dialog.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ProviderSettingsScreen(model: MonitorModel, openProject: (String) -> Unit) {
    Dialog(onDismissRequest = { model.closeProviderSettings() }, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        // Inside the dialog, so that "in front" is this window's focus.
        FollowProviderLive(model)
        Surface(Modifier.fillMaxSize().testTag("provider-settings-dialog")) {
            val statuses = model.usage?.providers.orEmpty()
            val accounts = remember(statuses) { ProviderSettings.accounts(statuses) }
            var picked by remember { mutableStateOf<String?>(null) }
            val account = picked?.takeIf { it in accounts } ?: accounts.firstOrNull()
            Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text("Provider settings", Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                    OutlinedButton(onClick = { model.closeProviderSettings() }, Modifier.testTag("provider-settings:close")) { Text("Close") }
                }
                if (account == null) { Text("No providers yet."); return@Column }
                FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    for (a in accounts) {
                        val label = statuses.firstOrNull { it.name == a }?.label?.ifEmpty { null } ?: a
                        FilterChip(selected = a == account, onClick = { picked = a }, label = { Text(label) }, modifier = Modifier.testTag("provider-settings:tab:$a"))
                    }
                }
                AccountSettings(model, account, openProject)
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AccountSettings(model: MonitorModel, account: String, openProject: (String) -> Unit) {
    val status = model.usage?.providers?.firstOrNull { it.name == account }
    model.providerLive.slot(account).value?.let { LiveLines(model, it) }
    var name by remember(account, status?.label) { mutableStateOf(status?.label.orEmpty()) }
    OutlinedTextField(name, { name = it }, label = { Text("Name") }, singleLine = true, modifier = Modifier.fillMaxWidth().testTag("provider-settings:name"))
    val labelPending = model.pendingLabel("provider-label", account)
    OutlinedButton(onClick = { model.setProviderLabel(account, name) }, enabled = labelPending == null, modifier = Modifier.testTag("provider-settings:name-save")) { Text(labelPending ?: "Save name") }
    model.namedError("provider-label", account)?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
    if (status != null) {
        val paused = ProviderAvailability.of(status.availability) == ProviderAvailability.PAUSED
        val pausing = model.pendingLabel("provider", account)
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            val pause = @Composable {
                OutlinedButton(onClick = { if (paused) model.resumeProvider(account) else model.pauseProvider(account) }, enabled = pausing == null, modifier = Modifier.testTag("provider-settings:pause")) {
                    Text(pausing ?: if (paused) "Resume" else "Pause")
                }
            }
            val row = model.providerLive.slot(account).value
            if (row?.can_control == true && model.canAct) {
                ServerButton(model, account, row)
                LongPressHelp(ProviderServerControl.PAUSE_HELP, pause)
            } else pause()
            val limit = status.sessions_limit.toInt()
            Text("Sessions")
            OutlinedButton(onClick = { model.stepProviderSessionLimit(account, -1) }, enabled = limit > 0, modifier = Modifier.testTag("provider-settings:sessions:decrease")) { Text("−") }
            Text("$limit", style = MaterialTheme.typography.titleMedium)
            OutlinedButton(onClick = { model.stepProviderSessionLimit(account, 1) }, modifier = Modifier.testTag("provider-settings:sessions:increase")) { Text("+") }
        }
        model.namedError("provider", account)?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
        model.namedError(PendingCommand.SERVER_KIND, account)?.let {
            Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("provider-settings:server-error"))
        }
    }
    Text("Models MASON uses", style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.SemiBold)
    val view = model.providerModels[account]
    if (view == null) { Text("Loading…"); return }
    Text(view.sharedText.ifEmpty { "The mapping is shared by every ${view.adapter} account." }, style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("provider-settings:shared"))
    model.providerSettingsNote?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall, modifier = Modifier.testTag("provider-settings:note")) }
    for ((group, rows) in ProviderSettings.groups(view.rows)) {
        Text(group, style = MaterialTheme.typography.labelLarge, fontWeight = FontWeight.SemiBold)
        for (row in rows) TierLine(model, view, row, openProject)
    }
}

/** Stop, start or keep the account's model server; Stop asks first while sessions are running. */
@Composable
private fun ServerButton(model: MonitorModel, account: String, row: mason.v1.ProviderLive) {
    val control = ProviderServerControl.of(row, model.canAct) ?: return
    var asking by remember(account) { mutableStateOf<ProviderServerControl.Ask?>(null) }
    val pending = model.pendingLabel(PendingCommand.SERVER_KIND, account)
    val button = @Composable {
        OutlinedButton(
            onClick = {
                when (control.action) {
                    ProviderServerControl.Action.STOP -> if (control.ask != null) asking = control.ask else model.stopProviderServer(account)
                    ProviderServerControl.Action.START -> model.startProviderServer(account)
                    ProviderServerControl.Action.KEEP_RUNNING -> model.keepProviderServer(account)
                    null -> {}
                }
            },
            enabled = pending == null && control.action != null,
            modifier = Modifier.testTag("provider-settings:server"),
        ) { Text(pending ?: control.title) }
    }
    val help = control.help
    if (help != null) LongPressHelp(help, button) else button()
    asking?.let { ask ->
        fun stop(now: Boolean) { asking = null; model.stopProviderServer(account, now) }
        AlertDialog(
            onDismissRequest = { asking = null },
            text = { Text(ask.question) },
            confirmButton = { Button(onClick = { stop(false) }, modifier = Modifier.testTag("provider-settings:server-ask-finished")) { Text(ask.whenFinished) } },
            dismissButton = {
                TextButton(onClick = { stop(true) }, modifier = Modifier.testTag("provider-settings:server-ask-now")) { Text(ProviderServerControl.Ask.NOW) }
                TextButton(onClick = { asking = null }, modifier = Modifier.testTag("provider-settings:server-ask-cancel")) { Text(ProviderServerControl.Ask.CANCEL) }
            },
        )
    }
}

/** The desktop's hover help, on a phone: a long press shows it. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun LongPressHelp(text: String, content: @Composable () -> Unit) {
    TooltipBox(
        positionProvider = TooltipDefaults.rememberPlainTooltipPositionProvider(),
        tooltip = { PlainTooltip { Text(text) } },
        state = rememberTooltipState(),
    ) { content() }
}

/** A local model's state, GPU and memory, in the desktop card's words; the phone draws no graph. */
@Composable
private fun LiveLines(model: MonitorModel, row: mason.v1.ProviderLive) {
    val labels = model.usage?.providers.orEmpty().associate { it.name to ProviderUsage.heading(it) }
    val lines = ProviderLiveLines.of(row, labels)
    val small = MaterialTheme.typography.bodySmall
    val error = MaterialTheme.colorScheme.error
    Column(Modifier.testTag("provider-settings:live"), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(lines.state, style = small, color = if (lines.failed) error else MaterialTheme.colorScheme.onSurface)
        lines.serverNote?.let { Text(it, style = small, color = if (lines.serverFailed) error else MaterialTheme.colorScheme.onSurface) }
        listOfNotNull(lines.notMeasured, lines.gpu, lines.shared).forEach { Text(it, style = small) }
        lines.memory?.let { m ->
            Text(m.text, style = small, color = if (m.caution) error else MaterialTheme.colorScheme.onSurface)
            m.fraction?.let { f ->
                LinearProgressIndicator(progress = { f.toFloat() }, color = if (m.caution) error else MaterialTheme.colorScheme.primary, modifier = Modifier.fillMaxWidth())
            }
        }
    }
}

@Composable
private fun TierLine(model: MonitorModel, view: ProviderModels, row: TierRow, openProject: (String) -> Unit) {
    val dim = if (ProviderSettings.dimmed(row)) Modifier.alpha(0.5f) else Modifier
    Row(dim.fillMaxWidth().testTag("provider-settings:row:${row.tier}:${row.level}"), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Row(Modifier.weight(1f), horizontalArrangement = Arrangement.End, verticalAlignment = Alignment.CenterVertically) {
            Text(row.title, style = MaterialTheme.typography.bodyMedium)
            Help("provider-settings:tier-help:${row.tier}:${row.level}") {
                Text(row.title, fontWeight = FontWeight.SemiBold)
                if (row.uses.isEmpty()) Text("No step or internal use names this cell.", style = MaterialTheme.typography.bodySmall)
                row.uses.forEach { Text(ProviderSettings.usesText(it), style = MaterialTheme.typography.bodySmall) }
                Text(ProviderSettings.countsText(row), style = MaterialTheme.typography.bodySmall)
            }
        }
        Text("→", Modifier.padding(top = 8.dp))
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Help("provider-settings:model-help:${row.tier}:${row.level}") {
                    val o = view.option(row.model)
                    Text(ProviderSettings.current(view, row), fontWeight = FontWeight.SemiBold)
                    if (o == null) Text("No facts known for this model.", style = MaterialTheme.typography.bodySmall) else {
                        if (o.description.isNotEmpty()) Text(o.description, style = MaterialTheme.typography.bodySmall)
                        Text(ProviderSettings.contextText(o.contextWindow), style = MaterialTheme.typography.bodySmall)
                        Text(ProviderSettings.modelWeekText(o), style = MaterialTheme.typography.bodySmall)
                    }
                }
                var open by remember { mutableStateOf(false) }
                val key = "${view.adapter}/${row.tier}/${row.level}"
                val pending = model.pendingNamed("tier-model", key)
                Box {
                    OutlinedButton(onClick = { open = true }, enabled = row.settable && pending == null, modifier = Modifier.testTag("provider-settings:model:${row.tier}:${row.level}")) {
                        Text(pending?.label ?: (ProviderSettings.current(view, row) + " ▾"), maxLines = 2)
                    }
                    DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                        for (c in ProviderSettings.choices(view, row)) {
                            DropdownMenuItem(
                                text = { Text(c.label + if (c.model == row.model) "  ✓" else "") },
                                modifier = Modifier.testTag("provider-settings:option:${row.tier}:${row.level}:${c.model.ifEmpty { "built-in" }}"),
                                onClick = { open = false; if (c.model != row.model) model.setTierModel(view.adapter, row.tier, row.level, c.model) },
                            )
                        }
                    }
                }
            }
            model.namedError("tier-model", "${view.adapter}/${row.tier}/${row.level}")?.let { Text(it, color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodySmall) }
            ProviderSettings.effortText(row).takeIf { it.isNotEmpty() }?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
            row.overrides.forEach { o ->
                Text(o.text, Modifier.clickable { openProject(o.project) }.testTag("provider-settings:override:${row.tier}:${row.level}:${o.project}"), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.primary)
            }
        }
    }
}

/** A circled ? that opens a popover with [content]. */
@Composable
private fun Help(tag: String, content: @Composable ColumnScope.() -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        TextButton(onClick = { open = true }, contentPadding = PaddingValues(4.dp), modifier = Modifier.defaultMinSize(minWidth = 32.dp, minHeight = 32.dp).testTag(tag)) { Text("?") }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }, modifier = Modifier.widthIn(max = 300.dp)) {
            Column(Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(4.dp), content = content)
        }
    }
}
