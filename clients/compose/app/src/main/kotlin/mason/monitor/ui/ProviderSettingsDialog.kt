// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.clickable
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

/**
 * The Provider settings dialog (task 3315): one tab per account in priority order; the name, pause
 * and sessions, and the models MASON uses for each tier. A dialog on the desktop, full screen when
 * [fullScreen] (the phone).
 */
@Composable
fun ProviderSettingsDialog(model: MonitorModel, fullScreen: Boolean = false) {
    Dialog(
        onDismissRequest = { model.closeProviderSettings() },
        properties = DialogProperties(usePlatformDefaultWidth = false),
    ) {
        Surface(
            shape = if (fullScreen) androidx.compose.ui.graphics.RectangleShape else androidx.compose.foundation.shape.RoundedCornerShape(8.dp),
            tonalElevation = 6.dp,
            modifier = (if (fullScreen) Modifier.fillMaxSize() else Modifier.widthIn(min = 460.dp, max = 760.dp).heightIn(max = 640.dp)).testTag("provider-settings-dialog"),
        ) { ProviderSettingsContent(model, Modifier.padding(16.dp)) }
    }
}

/** The dialog's content; it takes the width it is given, wrapping rather than overflowing. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ProviderSettingsContent(model: MonitorModel, modifier: Modifier = Modifier) {
    val theme = LocalTheme.current
    val statuses = model.usage?.providers.orEmpty()
    val accounts = remember(statuses) { ProviderSettings.accounts(statuses) }
    var picked by remember { mutableStateOf<String?>(null) }
    val account = picked?.takeIf { it in accounts } ?: accounts.firstOrNull()
    Column(modifier.fillMaxWidth().verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text("Provider settings", style = theme.title(), modifier = Modifier.weight(1f))
            Pill("Close", modifier = Modifier.testTag("provider-settings:close")) { model.closeProviderSettings() }
        }
        if (account == null) { Text("No providers yet.", style = theme.body(color = theme.muted)); return@Column }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            accounts.forEach { a ->
                val label = statuses.firstOrNull { it.name == a }?.label?.ifEmpty { null } ?: a
                Pill(label, prominent = a == account, modifier = Modifier.testTag("provider-settings:tab:$a")) { picked = a }
            }
        }
        ProviderSettingsAccount(model, account)
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ProviderSettingsAccount(model: MonitorModel, account: String) {
    val theme = LocalTheme.current
    val status = model.usage?.providers?.firstOrNull { it.name == account }
    val card = status?.let { ProviderCard.of(it) }
    var name by remember(account, status?.label) { mutableStateOf(status?.label.orEmpty()) }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        OutlinedTextField(
            name, { name = it }, label = { Text("Name") }, singleLine = true,
            modifier = Modifier.weight(1f).testTag("provider-settings:name"),
        )
        NamedPill(model, "provider-label", account, "Save name", modifier = Modifier.testTag("provider-settings:name-save")) { model.setProviderLabel(account, name) }
    }
    if (card != null) {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            NamedPill(model, "provider", account, if (card.paused) "Resume" else "Pause", modifier = Modifier.testTag("provider-settings:pause")) {
                if (card.paused) model.resumeProvider(account) else model.pauseProvider(account)
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text("Sessions", style = theme.small(color = theme.muted))
                val limit = status.sessions_limit.toInt()
                Pill("−", enabled = limit > 0, modifier = Modifier.testTag("provider-settings:sessions:decrease")) { model.stepProviderSessionLimit(account, -1) }
                Text("$limit", style = theme.body(), modifier = Modifier.testTag("provider-settings:sessions"))
                Pill("+", modifier = Modifier.testTag("provider-settings:sessions:increase")) { model.stepProviderSessionLimit(account, 1) }
            }
        }
    }
    val view = model.providerModels[account]
    Text("Models MASON uses", style = theme.body(), fontWeight = FontWeight.SemiBold)
    if (view == null) { Text("Loading…", style = theme.small(color = theme.muted)); return }
    if (view.sharedText.isNotEmpty()) Text(view.sharedText, style = theme.small(color = theme.muted), modifier = Modifier.testTag("provider-settings:shared"))
    else Text("The mapping is shared by every ${view.adapter} account.", style = theme.small(color = theme.muted), modifier = Modifier.testTag("provider-settings:shared"))
    model.providerSettingsNote?.let { Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("provider-settings:note")) }
    ProviderSettings.groups(view.rows).forEach { (group, rows) ->
        Text(group, style = theme.small(), fontWeight = FontWeight.SemiBold, modifier = Modifier.testTag("provider-settings:group:$group"))
        rows.forEach { TierRowView(model, view, it) }
    }
}

/** One row: MASON's name and its ?, an arrow, the ? and the model's dropdown with its effort and any project override. */
@Composable
private fun TierRowView(model: MonitorModel, view: ProviderModels, row: TierRow) {
    val theme = LocalTheme.current
    val dim = if (ProviderSettings.dimmed(row)) Modifier.alpha(0.5f) else Modifier
    Row(dim.fillMaxWidth().testTag("provider-settings:row:${row.tier}:${row.level}"), verticalAlignment = Alignment.Top, horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        Row(Modifier.weight(1f), horizontalArrangement = Arrangement.End, verticalAlignment = Alignment.CenterVertically) {
            Text(row.title, style = theme.body(), modifier = Modifier.testTag("provider-settings:tier:${row.tier}:${row.level}"))
            HelpButton("provider-settings:tier-help:${row.tier}:${row.level}") { TierPopover(row) }
        }
        Text("→", style = theme.body(), modifier = Modifier.padding(top = 4.dp))
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                val option = view.option(row.model)
                HelpButton("provider-settings:model-help:${row.tier}:${row.level}") { ModelPopover(view, row, option) }
                ModelDropdown(model, view, row)
            }
            ProviderSettings.effortText(row).takeIf { it.isNotEmpty() }?.let {
                Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("provider-settings:effort:${row.tier}:${row.level}"))
            }
            row.overrides.forEach { o ->
                Text(
                    o.text, style = theme.small(color = theme.attention),
                    modifier = Modifier.clickable {
                        model.project = o.project
                        model.closeProviderSettings()
                        model.go(Page.Settings)
                    }.testTag("provider-settings:override:${row.tier}:${row.level}:${o.project}"),
                )
            }
        }
    }
}

@Composable
private fun ModelDropdown(model: MonitorModel, view: ProviderModels, row: TierRow) {
    val theme = LocalTheme.current
    var open by remember { mutableStateOf(false) }
    val key = "${view.adapter}/${row.tier}/${row.level}"
    val pending = model.pendingNamed("tier-model", key)
    Column {
        Box {
            val label = pending?.label ?: (ProviderSettings.current(view, row) + " ▾")
            Pill(label, enabled = row.settable && pending == null, working = pending?.stage == PendingStage.SENDING, modifier = Modifier.testTag("provider-settings:model:${row.tier}:${row.level}")) { open = true }
            DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                ProviderSettings.choices(view, row).forEach { c ->
                    DropdownMenuItem(
                        text = { Text(c.label + if (c.model == row.model) "  ✓" else "") },
                        modifier = Modifier.testTag("provider-settings:option:${row.tier}:${row.level}:${c.model.ifEmpty { "built-in" }}"),
                        onClick = { open = false; if (c.model != row.model) model.setTierModel(view.adapter, row.tier, row.level, c.model) },
                    )
                }
            }
        }
        model.namedError("tier-model", key)?.let { Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("provider-settings:refusal:${row.tier}:${row.level}")) }
    }
}

/** A circled ? that opens a popover with [content]. */
@Composable
private fun HelpButton(tag: String, content: @Composable ColumnScope.() -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        Text(
            "?", style = LocalTheme.current.small(),
            modifier = Modifier.padding(horizontal = 4.dp).clickable { open = true }.testTag(tag),
        )
        DropdownMenu(expanded = open, onDismissRequest = { open = false }, modifier = Modifier.widthIn(max = 340.dp).testTag("$tag:popover")) {
            Column(Modifier.padding(horizontal = 12.dp, vertical = 4.dp), verticalArrangement = Arrangement.spacedBy(4.dp), content = content)
        }
    }
}

@Composable
private fun ColumnScope.TierPopover(row: TierRow) {
    val theme = LocalTheme.current
    Text(row.title, style = theme.body(), fontWeight = FontWeight.SemiBold)
    if (row.uses.isEmpty()) Text("No step or internal use names this cell.", style = theme.small(color = theme.muted))
    row.uses.forEach { Text(ProviderSettings.usesText(it), style = theme.small()) }
    Text(ProviderSettings.countsText(row), style = theme.small(color = theme.muted))
}

@Composable
private fun ColumnScope.ModelPopover(view: ProviderModels, row: TierRow, option: ModelOption?) {
    val theme = LocalTheme.current
    Text(ProviderSettings.current(view, row), style = theme.body(), fontWeight = FontWeight.SemiBold)
    if (option == null) { Text("No facts known for this model.", style = theme.small(color = theme.muted)); return }
    option.description.takeIf { it.isNotEmpty() }?.let { Text(it, style = theme.small()) }
    Text(ProviderSettings.contextText(option.contextWindow), style = theme.small())
    Text(ProviderSettings.modelWeekText(option), style = theme.small(color = theme.muted))
}
