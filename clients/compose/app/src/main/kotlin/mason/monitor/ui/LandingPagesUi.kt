// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.*
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.DebtLine

/** The batch view, the batch history and the debt page (#1572), reached from the Landing cards. */
@Composable
internal fun LandingDetailPage(model: MonitorModel, route: LandingRoute) {
    when (route) {
        is LandingRoute.Batch -> BatchPage(model, route.id)
        is LandingRoute.History -> HistoryPage(model, route.project)
        is LandingRoute.Debts -> DebtsPage(model, route.project)
    }
}

@Composable
private fun BatchPage(model: MonitorModel, id: Long) {
    val theme = LocalTheme.current
    // Asked again with every landing view the daemon sends, so the page follows a running batch.
    LaunchedEffect(id, model.landing) { model.loadBatch(id) }
    val d = model.batchDetail?.takeIf { it.batch?.id == id }
    Scrolling(model) {
        LinkedText(model, "Batch #$id", theme.title())
        model.batchError?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("batch:error")) }
        if (d == null) {
            if (model.batchError == null) Text("Loading…", style = theme.body(color = theme.muted))
            return@Scrolling
        }
        val b = d.batch ?: return@Scrolling
        val color = batchSeverityColor(b.severity, theme)
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
            Text("${b.project}: ${mason.monitor.LandingCards.batchSizeText(b)} · ${b.state_text.ifEmpty { b.phase }}", style = theme.body(FontWeight.SemiBold, color = color), modifier = Modifier.testTag("batch:state"))
        }
        if (b.severity_reason.isNotEmpty() && b.severity != "ok") Text("${b.severity}: ${b.severity_reason}", style = theme.body(color = color))
        Text(LandingPages.phaseText(b), style = theme.body(), modifier = Modifier.testTag("batch:phase"))
        if (b.running) key(model.viewsFrom) { LandingStepStrip(b, model.daemonNow()) }
        LandingSteps.nothingReported(b)?.let { Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("batch:progress")) }
        ConflictPlan.batchLines(b).forEach { LinkedText(model, it, theme.body(color = theme.muted)) }
        LandingPages.etaText(b)?.let { Text(it, style = theme.body(color = theme.muted), modifier = Modifier.testTag("batch:eta")) }
        LandingPages.waitText(d)?.let { Text(it, style = theme.body(color = theme.muted), modifier = Modifier.testTag("batch:waiting")) }
        if (d.note.isNotEmpty()) Text(d.note, style = theme.body(color = theme.muted))

        BatchStepsSection(d.steps, model.daemonNow())
        RedTestsSection(d.red_tests)
        SuiteRunsSection(d.suite_runs)

        Section("Tasks") {
            val standing = d.members.ifEmpty { emptyList() }
            if (standing.isEmpty()) b.members.forEach { Link(LandingPages.memberText(it.task, "", it.standing)) { model.go(Page.Task(it.task)) } }
            standing.forEach { m -> Link(LandingPages.memberText(m.task, m.title, m.standing)) { model.go(Page.Task(m.task)) } }
            if (b.landed.isNotEmpty()) LinkedText(model, "Landed: ${b.landed.joinToString(" ") { "#$it" }}", theme.body(color = theme.muted))
            if (b.parked.isNotEmpty()) LinkedText(model, "Parked: ${b.parked.joinToString(" ") { "#$it" }}", theme.body(color = theme.muted))
        }
        val tree = LandingPages.splitTree(d.splits)
        if (tree.isNotEmpty()) Section("Split") {
            tree.forEach { r ->
                Text(r.text, style = theme.body(color = if (r.node.red) theme.attention else theme.muted),
                    modifier = Modifier.padding(start = (r.depth * 16).dp).testTag("batch:split:${r.depth}"))
            }
        }
        if (b.suites.isNotEmpty()) Section("Suites in flight") {
            b.suites.forEach { s ->
                val counts = if (s.total > 0) " ${s.done} of ${s.total}" else ""
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                    Text("${s.name} on ${s.place}: ${s.activity.ifEmpty { "starting" }}$counts", style = theme.body())
                    GithubLinks.suite(s)?.let { GithubWebLink(it, "batch:suite:${s.name}") }
                }
            }
        }
        b.ci?.let { ci ->
            Section("CI") {
                Text(batchCiText(ci), style = theme.body(color = if (batchCiFailed(ci)) theme.attention else theme.muted))
                GithubLinks.ci(ci)?.let { GithubWebLink(it, "batch:ci") }
            }
        }
        val listed = GithubLinks.all(d.github_links).ifEmpty { GithubLinks.batch(b) }
        if (listed.isNotEmpty()) Section("GitHub") { GithubLinkList(listed, "batch:github") }
    }
}

@Composable
private fun HistoryPage(model: MonitorModel, project: String) {
    val theme = LocalTheme.current
    LaunchedEffect(project) { model.loadHistory(project) }
    val h = model.batchHistory.takeIf { it.project == project }
    Scrolling(model) {
        Text("Landing history: $project", style = theme.title())
        model.historyError?.let { Text(it, style = theme.body(color = theme.attention)) }
        if (h == null || !h.loaded) {
            if (model.historyError == null) Text("Loading…", style = theme.body(color = theme.muted))
            return@Scrolling
        }
        if (h.rows.isEmpty()) Text("No batch has formed yet.", style = theme.body(color = theme.muted))
        val now = model.daemonNow()
        h.rows.forEach { r ->
            Link(LandingPages.historyRowText(r, now), modifier = Modifier.testTag("history:row:${r.id}")) { model.go(LandingPages.batchRoute(r.id)) }
        }
        if (h.hasMore) Pill("Older batches", modifier = Modifier.testTag("history:more")) { model.loadHistory(project, more = true) }
    }
}

@Composable
private fun DebtsPage(model: MonitorModel, project: String) {
    val theme = LocalTheme.current
    LaunchedEffect(project, model.landing) { model.loadDebts(project) }
    val rows = LandingPages.unresolved(model.debtList)
    val actions = LandingPages.debtActions(model.isOwner, model.readOnlyReason != null)
    var waiving by remember { mutableStateOf<DebtLine?>(null) }
    var reason by remember { mutableStateOf("") }
    Scrolling(model) {
        Text("Debts: $project", style = theme.title())
        model.debtError?.let { Text(it, style = theme.body(color = theme.attention)) }
        model.debtNotice?.let { Text(it, style = theme.body(color = theme.muted), modifier = Modifier.testTag("debts:notice")) }
        if (rows.isEmpty() && model.debtError == null) Text("Nothing is owed.", style = theme.body(color = theme.muted))
        val now = model.daemonNow()
        rows.forEach { x ->
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("debt:${x.id}")) {
                LinkedText(model, LandingPages.debtRowText(x, now), theme.body())
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                    if (actions.pay) Pill("Pay now", modifier = Modifier.testTag("debt:pay:${x.id}")) { model.payDebt(x.id) }
                    if (actions.waive) Pill("Waive", modifier = Modifier.testTag("debt:waive:${x.id}")) { reason = ""; waiving = x }
                }
            }
        }
    }
    waiving?.let { x ->
        AlertDialog(
            onDismissRequest = { waiving = null },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                    Text(LandingPages.waiveConfirmText(x))
                    OutlinedTextField(reason, { reason = it }, label = { Text("Reason (required)") }, modifier = Modifier.testTag("debt:waive-reason"))
                }
            },
            confirmButton = {
                Button(onClick = { model.waiveDebt(x.id, reason); waiving = null }, enabled = LandingPages.waiveReasonOk(reason),
                    modifier = Modifier.testTag("debt:waive-confirm")) { Text("Waive") }
            },
            dismissButton = { Button(onClick = { waiving = null }) { Text("Cancel") } },
        )
    }
}
