// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import mason.monitor.*
import mason.v1.BatchCi
import mason.v1.BatchDetail
import mason.v1.BatchLine
import mason.v1.DebtLine

/** The batch view, the batch history and the debt page (#1572), reached from the Landing cards. */
@Composable
internal fun LandingDetailPage(model: MonitorModel, route: LandingRoute) {
    when (route) {
        is LandingRoute.Batch -> BatchPage(model, route.id)
        is LandingRoute.History -> HistoryPage(model, route.project)
        is LandingRoute.Debts -> DebtsPage(model, route.project)
        is LandingRoute.Queue -> LandingQueuePage(model, route.project)
    }
}

@Composable
private fun BatchPage(model: MonitorModel, id: Long) {
    val theme = LocalTheme.current
    // Asked again with every landing view the daemon sends, so the page follows a running batch.
    LaunchedEffect(id, model.landing) { model.loadBatch(id) }
    val d = model.batchDetail?.takeIf { it.batch?.id == id }
    BoxWithConstraints(Modifier.fillMaxSize()) {
        val wide = LandingPages.isWideBatchPage(maxWidth.value.toDouble())
        val width = maxWidth - theme.spacingLarge * 2
        Scrolling(model, ready = d != null) {
            model.batchError?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("batch:error")) }
            val b = d?.batch
            if (d == null || b == null) {
                LinkedText(model, "Batch #$id", theme.title())
                if (model.batchError == null) Text("Loading…", style = theme.body(color = theme.muted))
                return@Scrolling
            }
            val sections = LandingPages.batchSections(d)
            BatchHeader(model, d, b)
            if (LandingPages.BatchSection.Steps in sections) {
                if (b.steps.isEmpty()) Text(LandingPages.timingText(b), style = theme.body(color = theme.muted), modifier = Modifier.testTag("batch:phase"))
                else key(model.viewsFrom) { LandingStepStrip(b, model.daemonNow()) }
            }
            val columns = LandingPages.batchColumns(sections, wide)
            val columnWidth = if (columns.right.isEmpty()) width else (width - theme.spacingLarge) / 2
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge)) {
                BatchColumn(model, d, b, columns.left, columnWidth, wide, "left")
                if (columns.right.isNotEmpty()) BatchColumn(model, d, b, columns.right, columnWidth, wide, "right")
            }
        }
    }
}

@Composable
private fun BatchHeader(model: MonitorModel, d: BatchDetail, b: BatchLine) {
    val theme = LocalTheme.current
    val h = LandingPages.batchHeader(d)
    val color = batchSeverityColor(b.severity, theme)
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
            Text(h.title, style = theme.title(color = color), modifier = Modifier.weight(1f).testTag("batch:title"))
            ExpressButton(model, b.project)
        }
        Text(h.text, style = theme.body(color = color), modifier = Modifier.testTag("batch:state"))
        h.progress?.let { p -> Box(Modifier.testTag("batch-progress:${b.id}")) { StepBar(p, theme) } }
        if (h.eta.isNotEmpty()) Text(h.eta, style = theme.body(color = theme.muted), modifier = Modifier.testTag("batch:eta"))
        if (h.reason.isNotEmpty()) Text(h.reason, style = theme.body(color = color), modifier = Modifier.testTag("batch:reason"))
    }
}

@Composable
private fun BatchColumn(
    model: MonitorModel, d: BatchDetail, b: BatchLine, sections: List<LandingPages.BatchSection>,
    width: Dp, wide: Boolean, side: String,
) {
    val theme = LocalTheme.current
    CompositionLocalProvider(LocalLandingInnerWidth provides width.value.toDouble()) {
        Column(Modifier.width(width).testTag("batch:column:$side"), verticalArrangement = Arrangement.spacedBy(theme.spacingLarge)) {
            sections.forEach { s ->
                when (s) {
                    LandingPages.BatchSection.Header, LandingPages.BatchSection.Steps -> {}
                    LandingPages.BatchSection.Happening -> HappeningSection(model, d, b, wide)
                    LandingPages.BatchSection.Tasks -> TasksSection(model, d, b)
                    LandingPages.BatchSection.RedTests -> RedTestsSection(d.red_tests)
                    LandingPages.BatchSection.Repairs -> RepairsSection(model, d)
                    LandingPages.BatchSection.StepTimes -> BatchStepsSection(d.steps, model.daemonNow())
                    LandingPages.BatchSection.SuiteRuns -> SuiteRunsSection(d.suite_runs)
                    LandingPages.BatchSection.Split -> Folding("Split", wide) { SplitRows(model, d) }
                    LandingPages.BatchSection.Why -> WhySection(model, d, b)
                    LandingPages.BatchSection.Links -> LinksSection(model, d, b, wide)
                }
            }
        }
    }
}

@Composable
private fun BatchSection(title: String, content: @Composable ColumnScope.() -> Unit) =
    Section(title, modifier = Modifier.testTag("batch-section:$title"), content = content)

/** A long part: behind a disclosure, closed at first, in the one-column page. */
@Composable
private fun Folding(title: String, wide: Boolean, content: @Composable ColumnScope.() -> Unit) {
    if (wide) return BatchSection(title, content)
    val theme = LocalTheme.current
    var open by remember(title) { mutableStateOf(false) }
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        Text("${if (open) "▾" else "▸"} $title", style = theme.body(FontWeight.SemiBold),
            modifier = Modifier.pointingHand().clickable { open = !open }.testTag("batch-fold:$title")
                .semantics { stateDescription = if (open) "expanded" else "collapsed" })
        if (open) content()
    }
}

@Composable
private fun HappeningSection(model: MonitorModel, d: BatchDetail, b: BatchLine, wide: Boolean) {
    val theme = LocalTheme.current
    BatchSection("Happening now") {
        if (b.suites.isNotEmpty()) Folding("Suites", wide) {
            b.suites.forEach { s ->
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                    Text(LandingPages.suiteText(s), style = theme.body(color = theme.muted), modifier = Modifier.weight(1f, fill = false))
                    GithubLinks.suite(s)?.let { GithubWebLink(it, "batch:suite:${s.name}") }
                }
                batchStepFraction(s.activity)?.let { StepBar(it, theme) }
            }
        }
        LandingPages.happeningLines(d).forEach { line ->
            val tag = when {
                line.startsWith("Waiting for ") -> "batch:waiting"
                line.startsWith("Nothing reported ") -> "batch:progress"
                else -> "batch:round"
            }
            LinkedText(model, line, theme.body(), modifier = Modifier.testTag(tag))
        }
    }
}

@Composable
private fun TasksSection(model: MonitorModel, d: BatchDetail, b: BatchLine) {
    val theme = LocalTheme.current
    BatchSection("Tasks") {
        LandingPages.batchTasks(d, model.landingCard(b.project)?.items.orEmpty()).forEach { g ->
            if (g.label.isNotEmpty()) {
                Text(g.label, style = theme.small(FontWeight.SemiBold, if (g.kind == "parked") theme.attention else theme.muted),
                    modifier = Modifier.testTag("batch:group:${g.kind}"))
            }
            g.items.forEach { i -> key(i.task) { Box(Modifier.testTag("batch:task:${i.task}")) { LandingTaskCard(model, i) } } }
        }
    }
}

@Composable
private fun RepairsSection(model: MonitorModel, d: BatchDetail) {
    val theme = LocalTheme.current
    BatchSection("Repairs") {
        d.fix_live?.let { f -> LandingPages.liveRepairLines(f).forEach { LinkedText(model, it, theme.body()) } }
        d.fix_results.forEach { r ->
            Column {
                LandingPages.repairLines(r).forEachIndexed { i, l ->
                    LinkedText(model, l, if (i == 0) theme.body() else theme.small(color = theme.muted))
                }
            }
        }
        d.rungs.forEach { LinkedText(model, LandingPages.rungText(it), theme.small(color = theme.muted)) }
    }
}

@Composable
private fun SplitRows(model: MonitorModel, d: BatchDetail) {
    val theme = LocalTheme.current
    LandingPages.splitTree(d.splits).forEach { r ->
        LinkedText(model, r.text, theme.body(color = if (r.node.red) theme.attention else theme.muted),
            modifier = Modifier.padding(start = theme.spacingLarge * r.depth).testTag("batch:split:${r.index}"))
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun WhySection(model: MonitorModel, d: BatchDetail, b: BatchLine) {
    val theme = LocalTheme.current
    val w = LandingPages.whyBadges(b)
    BatchSection("Why these tasks") {
        if (w.chips.isNotEmpty() || w.rankText.isNotEmpty()) {
            FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                w.chips.forEach {
                    Text(it, style = theme.small(FontWeight.SemiBold, theme.muted), modifier = Modifier.borderedLabel(theme.muted))
                }
                if (w.rankText.isNotEmpty()) Text(w.rankText, style = theme.small(color = theme.muted))
            }
        }
        w.lines.forEach { LinkedText(model, it, theme.small(color = theme.muted)) }
        ConflictPlan.batchLines(b).forEach { LinkedText(model, it, theme.body(color = theme.muted)) }
        d.resolver_runs.forEach { LinkedText(model, LandingPages.resolverText(it), theme.small(color = theme.muted)) }
    }
}

@Composable
private fun LinksSection(model: MonitorModel, d: BatchDetail, b: BatchLine, wide: Boolean) {
    val theme = LocalTheme.current
    val github = LandingPages.githubLinks(d)
    val note = LandingPages.noteText(d)
    BatchSection("Links and commits") {
        b.ci?.workflows.orEmpty().forEach { wf ->
            Text(batchCiText(BatchCi(workflows = listOf(wf))).removePrefix("CI: "),
                style = theme.body(color = if (wf.failed > 0) theme.attention else theme.text))
        }
        if (github.isNotEmpty()) GithubLinkList(github, "batch:github")
        if (note.isNotEmpty()) LinkedText(model, note, theme.body())
        if (d.base_tip.isNotEmpty() || d.head.isNotEmpty()) Folding("Commits", wide) {
            if (d.base_tip.isNotEmpty()) Text("Base ${d.base_tip}", style = theme.small(color = theme.muted))
            if (d.head.isNotEmpty()) Text("Head ${d.head}", style = theme.small(color = theme.muted))
        }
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
