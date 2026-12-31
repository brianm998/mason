// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import mason.monitor.*
import mason.monitor.ui.normalSpec
import mason.v1.*

// Task #4289: the phone's Landing page, batch page and queue page. Their rules and words are core's.

/** One thing on the Landing page. A project's card is the run of items from its [Title] to the next gap. */
internal sealed interface PhoneLandingItem {
    data class Title(val project: String) : PhoneLandingItem
    data class Problem(val project: String, val problem: LandingCards.Problem) : PhoneLandingItem
    data class Batch(val project: String, val card: LandingCards.BatchCard) : PhoneLandingItem
    data class Planned(val project: String, val card: LandingCards.PlannedCard) : PhoneLandingItem
    data class More(val project: String, val text: String) : PhoneLandingItem
    data class Debt(val project: String, val debt: DebtLine) : PhoneLandingItem
    /** The idle projects, on one line. */
    data class Idle(val text: String) : PhoneLandingItem
    data object QueueEmpty : PhoneLandingItem
}

/** A project card per project with something going on, in core's order, then the idle line; keyed by what each item is. */
internal fun phoneLandingItems(l: LandingView): List<Pair<String, PhoneLandingItem>> = distinctRows(buildList {
    val layout = LandingCards.layout(l.cards)
    for (c in layout.cards) {
        val p = c.project
        add("p:$p:title" to PhoneLandingItem.Title(p))
        for (x in LandingCards.problems(c)) add("p:$p:problem:${x.key}" to PhoneLandingItem.Problem(p, x))
        for (b in LandingCards.liveBatches(c)) add("b:${b.id}" to PhoneLandingItem.Batch(p, LandingCards.batchCard(b)))
        val waiting = LandingCards.waitingSummary(c)
        for (g in waiting.planned) add("p:$p:planned:${g.ordinal}" to PhoneLandingItem.Planned(p, g))
        waiting.more?.let { add("p:$p:more" to PhoneLandingItem.More(p, it)) }
        for (d in c.debts) add("p:$p:debt:${d.id}" to PhoneLandingItem.Debt(p, d))
    }
    LandingCards.idleLine(layout.waiting)?.let { add("idle" to PhoneLandingItem.Idle(it)) }
    if (layout.cards.isEmpty()) add("q:none" to PhoneLandingItem.QueueEmpty)
})

/** The page a tap on [item] opens; null for an item that opens none. */
internal fun phoneItemTarget(item: PhoneLandingItem): Page? = when (item) {
    is PhoneLandingItem.Title -> LandingCards.queueRoute(item.project)
    is PhoneLandingItem.Batch -> LandingCards.batchRoute(item.card.id)
    is PhoneLandingItem.Planned -> LandingCards.queueRoute(item.project)
    is PhoneLandingItem.More -> LandingCards.queueRoute(item.project)
    else -> null
}

private fun projectOf(item: PhoneLandingItem?): String? = when (item) {
    is PhoneLandingItem.Title -> item.project
    is PhoneLandingItem.Problem -> item.project
    is PhoneLandingItem.Batch -> item.project
    is PhoneLandingItem.Planned -> item.project
    is PhoneLandingItem.More -> item.project
    is PhoneLandingItem.Debt -> item.project
    else -> null
}

@Composable
internal fun LandingPage(model: MonitorModel, open: (Page) -> Unit) {
    val l = model.landing
    if (l == null) { PhoneViewLoading(model, AwaitedView.Landing); return }
    if (l.frozen && l.cards.all { it.freezes.isEmpty() }) Text("Landing is frozen. ${l.note}", Modifier.padding(16.dp), color = MaterialTheme.colorScheme.error)
    LandingCards.drainLine(l)?.let { Text(it, Modifier.padding(horizontal = 16.dp, vertical = 2.dp), style = MaterialTheme.typography.bodySmall) }
    // The project whose flaky list is open.
    var flakyOf by remember { mutableStateOf<String?>(null) }
    FlakyText.of(l.cards.firstOrNull { it.project == flakyOf }?.develop_flaky, model.daemonNow())
        ?.let { PhoneFlakySheet(it, { flakyOf = null }, open) }
    val items = phoneLandingItems(l)
    // The items that end a project's card, to round its lower corners.
    val ends = items.indices.filter { i -> projectOf(items[i].second) != projectOf(items.getOrNull(i + 1)?.second) }.map { items[it].first }.toSet()
    MovingList(items.map { (k, v) -> k to (v to (k in ends)) }, model.project to model.landingFrom) { (item, last), _ ->
        val target = phoneItemTarget(item)
        val tap = if (target == null) Modifier else Modifier.clickable { open(target) }
        val project = projectOf(item)
        if (project == null) {
            val text = if (item is PhoneLandingItem.Idle) item.text else "Nothing is waiting to land."
            Text(text, Modifier.padding(horizontal = 16.dp, vertical = 8.dp).testTag("landing:waiting"), color = MaterialTheme.colorScheme.onSurfaceVariant)
            return@MovingList
        }
        val top = if (item is PhoneLandingItem.Title) 12.dp else 0.dp
        val bottom = if (last) 12.dp else 0.dp
        Column(
            Modifier.fillMaxWidth().padding(start = 12.dp, end = 12.dp, top = if (top > 0.dp) 8.dp else 0.dp)
                .background(MaterialTheme.colorScheme.surfaceVariant, RoundedCornerShape(topStart = top, topEnd = top, bottomStart = bottom, bottomEnd = bottom))
                .then(tap).padding(start = 12.dp, end = 12.dp, top = if (item is PhoneLandingItem.Title) 10.dp else 4.dp, bottom = if (last) 10.dp else 4.dp),
        ) {
            when (item) {
                is PhoneLandingItem.Title -> Text(item.project, Modifier.testTag("landing:title:$project"), style = MaterialTheme.typography.titleMedium)
                is PhoneLandingItem.Problem -> if (item.problem.warning) {
                    PhoneFlakyLine(item.problem.line, "landing:base-flaky:$project", maxLines = 1) { flakyOf = item.project }
                } else Text(item.problem.line, maxLines = 1, overflow = TextOverflow.Ellipsis,
                    style = MaterialTheme.typography.bodySmall,
                    color = if (item.problem.attention) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant)
                is PhoneLandingItem.Batch -> BatchCardRow(item.card)
                is PhoneLandingItem.Planned -> PlannedRow(item.card, project)
                is PhoneLandingItem.More -> Text(item.text, Modifier.testTag("landing:more:$project"), color = MaterialTheme.colorScheme.onSurfaceVariant)
                is PhoneLandingItem.Debt -> Text(LandingPages.debtRowText(item.debt, model.daemonNow()), style = MaterialTheme.typography.bodySmall)
                is PhoneLandingItem.Idle, PhoneLandingItem.QueueEmpty -> {}
            }
        }
    }
}

@Composable
private fun severityColor(severity: String): Color = when (severity) {
    "stuck" -> MaterialTheme.colorScheme.error
    "warn" -> MaterialTheme.colorScheme.tertiary
    else -> MaterialTheme.colorScheme.onSurface
}

/** A thin bar filled to [fraction]; it grows with the app's motion. */
@Composable
private fun Bar(fraction: Double, color: Color, modifier: Modifier = Modifier) {
    val motion = LocalMotion.current
    val target = fraction.toFloat().coerceIn(0f, 1f)
    val growing = if (motion.normal == 0) null else animateFloatAsState(target, motion.normalSpec(), label = "bar")
    Box(modifier.fillMaxWidth().height(4.dp).background(MaterialTheme.colorScheme.outlineVariant)) {
        Box(Modifier.fillMaxWidth(growing?.value ?: target).fillMaxHeight().background(color))
    }
}

@Composable
private fun BatchCardRow(card: LandingCards.BatchCard) {
    val color = severityColor(card.severity)
    val warned = card.severity == "warn" || card.severity == "stuck"
    OutlinedCard(
        Modifier.fillMaxWidth().testTag("landing:batch-card:${card.id}"),
        border = BorderStroke(1.dp, if (warned) color else MaterialTheme.colorScheme.outlineVariant),
    ) {
        Column(Modifier.padding(10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row {
                Text(card.title, Modifier.weight(1f), fontWeight = FontWeight.SemiBold)
                Text(card.tasks, style = MaterialTheme.typography.bodySmall)
            }
            Text(card.line, color = color, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
            card.progress?.let { Bar(it, color, Modifier.testTag("batch-progress:${card.id}")) }
            // A phone has no tooltip: the reason has its own line.
            if (card.reason.isNotEmpty()) Text(card.reason, color = color, style = MaterialTheme.typography.bodySmall)
        }
    }
}

@Composable
private fun PlannedRow(card: LandingCards.PlannedCard, project: String) {
    Column(
        Modifier.fillMaxWidth().testTag("landing:planned:$project:${card.ordinal}")
            .border(1.dp, MaterialTheme.colorScheme.outlineVariant, RoundedCornerShape(12.dp)).padding(10.dp),
    ) {
        Row {
            Text(card.heading, Modifier.weight(1f), fontWeight = FontWeight.SemiBold)
            Text(card.tasks, style = MaterialTheme.typography.bodySmall)
        }
        if (card.line.isNotEmpty()) Text(card.line, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
    }
}

// ---- shared by the batch and queue pages ----

@Composable
private fun Line(text: String, color: Color = Color.Unspecified, modifier: Modifier = Modifier) =
    Text(text, modifier.padding(horizontal = 16.dp, vertical = 2.dp), color = color, style = MaterialTheme.typography.bodyMedium)

@Composable
private fun Muted(text: String, modifier: Modifier = Modifier) =
    Text(text, modifier.padding(horizontal = 16.dp, vertical = 1.dp), color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodySmall)

@Composable
private fun PageHeading(text: String) =
    Text(text, Modifier.padding(start = 16.dp, top = 16.dp, end = 16.dp, bottom = 4.dp), style = MaterialTheme.typography.titleMedium)

/** A link that opens in the browser; nothing for an address that is not http or https. */
@Composable
private fun WebLink(title: String, url: String) {
    val web = GithubLinks.web(url) ?: return
    val uri = LocalUriHandler.current
    Text(
        title, Modifier.clickable { runCatching { uri.openUri(web) } }.padding(horizontal = 16.dp, vertical = 6.dp),
        color = MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.bodyMedium,
    )
}

/** A long part behind a disclosure, closed at first. */
@Composable
private fun Folding(title: String, content: @Composable () -> Unit) {
    var open by rememberSaveable(title) { mutableStateOf(false) }
    Text(
        "${if (open) "▾" else "▸"} $title",
        Modifier.fillMaxWidth().clickable { open = !open }.testTag("batch-fold:$title")
            .semantics { stateDescription = if (open) "expanded" else "collapsed" }
            .padding(horizontal = 16.dp, vertical = 10.dp),
        style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.Bold,
    )
    if (open) content()
}

/** The phone's task row for a landing item: the daemon's row when it sent one, else one from the item's own words. */
internal fun phoneTaskRow(i: TaskLanding): TaskRow =
    i.row ?: TaskRow(id = i.task, key = i.key, title = i.title, project = i.project)

/** A task with its standing or place, and what is said about its conflicts; a tap opens its page. */
@Composable
private fun LandingTaskRow(model: MonitorModel, item: TaskLanding, open: (Page) -> Unit) {
    Column(Modifier.fillMaxWidth().testTag("landing:task:${item.task}")) {
        TaskRowItem(phoneTaskRow(item), model.accountCount) { open(Page.Task(item.task)) }
        LandingCards.extras(item).takeIf { it.isNotEmpty() }?.let { Muted(it, Modifier.padding(start = 8.dp)) }
        ConflictPlan.difficultChip(item)?.let { Line(it, MaterialTheme.colorScheme.error, Modifier.padding(start = 8.dp)) }
        for (b in ConflictPlan.badges(item)) {
            Line(b.text, MaterialTheme.colorScheme.error, Modifier.padding(start = 8.dp).semantics { contentDescription = b.detail })
            if (b.detail != b.text) Muted(b.detail, Modifier.padding(start = 8.dp))
        }
    }
}

// ---- the batch page ----

/** How often the open batch page asks for its batch while the batch runs. */
internal const val BATCH_ASK_MS = 5_000L

/**
 * Asks for batch [id] now and then every [BATCH_ASK_MS] until it has ended. The page runs this while it is
 * shown, so closing the page cancels it. [pause] is the clock.
 */
internal suspend fun followBatch(model: MonitorModel, id: Long, pause: suspend (Long) -> Unit = { delay(it) }) {
    model.batchError = null
    while (true) {
        model.loadBatch(id)
        pause(BATCH_ASK_MS)
        val b = model.batchDetail?.batch?.takeIf { it.id == id }
        if (b != null && !LandingCards.isLive(b)) return
    }
}

/** The batch's tasks as core groups them, with the landing view's live items where it has them. */
internal fun phoneBatchTasks(model: MonitorModel, d: BatchDetail): List<LandingPages.BatchTaskGroup> =
    LandingPages.batchTasks(d, model.landingCard(d.batch?.project.orEmpty())?.items.orEmpty())

@Composable
internal fun PhoneBatchPage(model: MonitorModel, id: Long, open: (Page) -> Unit) {
    LaunchedEffect(id) { followBatch(model, id) }
    val d = model.batchDetail?.takeIf { it.batch?.id == id }
    model.batchError?.let { Line(it, MaterialTheme.colorScheme.error, Modifier.testTag("batch:error")) }
    val b = d?.batch
    if (d == null || b == null) {
        PageHeading("Batch #$id")
        if (model.batchError == null) Line("Loading…")
        return
    }
    // One column, in core's reading order: a phone is never wide.
    for (s in LandingPages.batchSections(d)) {
        when (s) {
            LandingPages.BatchSection.Header -> BatchHeaderPart(model, d, b)
            LandingPages.BatchSection.Steps -> StepStrip(model, b)
            LandingPages.BatchSection.Happening -> HappeningPart(d, b)
            LandingPages.BatchSection.Tasks -> {
                PageHeading("Tasks")
                for (g in phoneBatchTasks(model, d)) {
                    if (g.label.isNotEmpty()) Line(g.label, if (g.kind == "parked") MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant)
                    for (i in g.items) key(i.task) { LandingTaskRow(model, i, open) }
                }
            }
            LandingPages.BatchSection.RedTests -> RedTestsPart(d.red_tests)
            LandingPages.BatchSection.Repairs -> {
                PageHeading("Repairs")
                d.fix_live?.let { f -> for (l in LandingPages.liveRepairLines(f)) Line(l) }
                for (r in d.fix_results) LandingPages.repairLines(r).forEachIndexed { i, l -> if (i == 0) Line(l) else Muted(l) }
                for (r in d.rungs) Muted(LandingPages.rungText(r))
            }
            LandingPages.BatchSection.StepTimes -> Folding("Steps") {
                for (r in LandingBatchSteps.rows(d.steps, model.daemonNow())) {
                    Line(listOfNotNull(r.start, r.label, r.round, r.duration, r.outcome).joinToString(" · "), toneColor(r.tone))
                }
            }
            LandingPages.BatchSection.SuiteRuns -> Folding("Suite runs") { for (r in d.suite_runs) SuiteRunPart(r) }
            LandingPages.BatchSection.Split -> Folding("Split") {
                for (r in LandingPages.splitTree(d.splits)) {
                    Line(r.text, if (r.node.red) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant, Modifier.padding(start = 16.dp * r.depth))
                }
            }
            LandingPages.BatchSection.Why -> {
                PageHeading("Why these tasks")
                val w = LandingPages.whyBadges(b)
                (w.chips + listOfNotNull(w.rankText.ifEmpty { null })).takeIf { it.isNotEmpty() }?.let { Muted(it.joinToString(" · ")) }
                for (l in w.lines) Muted(l)
                for (l in ConflictPlan.batchLines(b)) Line(l)
                for (r in d.resolver_runs) Muted(LandingPages.resolverText(r))
            }
            LandingPages.BatchSection.Links -> LinksPart(d, b)
        }
    }
}

@Composable
private fun toneColor(tone: String): Color = when (tone) {
    "bad" -> MaterialTheme.colorScheme.error
    "warn" -> MaterialTheme.colorScheme.tertiary
    "good" -> MaterialTheme.colorScheme.primary
    else -> MaterialTheme.colorScheme.onSurface
}

@Composable
private fun BatchHeaderPart(model: MonitorModel, d: BatchDetail, b: BatchLine) {
    val h = LandingPages.batchHeader(d)
    val color = severityColor(b.severity)
    Text(h.title, Modifier.padding(16.dp).testTag("batch:title"), color = color, style = MaterialTheme.typography.titleLarge)
    Line(h.text, color, Modifier.testTag("batch:state"))
    h.progress?.let { Bar(it, color, Modifier.padding(horizontal = 16.dp).testTag("batch-progress:${b.id}")) }
    if (h.eta.isNotEmpty()) Muted(h.eta, Modifier.testTag("batch:eta"))
    if (h.reason.isNotEmpty()) Line(h.reason, color, Modifier.testTag("batch:reason"))
    LandNowButton(model, LandNowTarget.Batch(b.id), model.canLandNow(b), Modifier.padding(horizontal = 16.dp))
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun StepStrip(model: MonitorModel, b: BatchLine) {
    val strip = LandingSteps.model(b, model.daemonNow())
    if (strip == null) { Muted(LandingPages.timingText(b), Modifier.testTag("batch:phase")); return }
    PageHeading("Progress")
    FlowRow(Modifier.padding(horizontal = 16.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
        for (c in strip.chips) {
            val mark = when (c.state) {
                StepChipState.Done -> "✓"
                StepChipState.Current -> "▶"
                StepChipState.Failed -> "✗"
                StepChipState.Pending -> "○"
            }
            val color = if (c.stuck || c.state == StepChipState.Failed) MaterialTheme.colorScheme.error
                else if (c.state == StepChipState.Pending) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.onSurface
            Text(listOfNotNull("$mark ${c.name}", c.round).joinToString(" · "), color = color, style = MaterialTheme.typography.bodySmall,
                fontWeight = if (c.state == StepChipState.Current) FontWeight.Bold else FontWeight.Normal)
        }
    }
    listOfNotNull(strip.narrowText, strip.progressText).takeIf { it.isNotEmpty() }?.let { Muted(it.joinToString(" · ")) }
    strip.progressFraction?.let { Bar(it, MaterialTheme.colorScheme.primary, Modifier.padding(horizontal = 16.dp)) }
    for (l in strip.lines) {
        Line(l.text, when (l.style) {
            StepStyle.Stuck -> MaterialTheme.colorScheme.error
            StepStyle.Warn -> MaterialTheme.colorScheme.tertiary
            StepStyle.Normal -> MaterialTheme.colorScheme.onSurface
        })
    }
}

@Composable
private fun HappeningPart(d: BatchDetail, b: BatchLine) {
    PageHeading("Happening now")
    if (b.suites.isNotEmpty()) Folding("Suites") {
        for (s in b.suites) {
            Muted(LandingPages.suiteText(s))
            LandingPages.stepFraction(s.activity)?.let { Bar(it, MaterialTheme.colorScheme.primary, Modifier.padding(horizontal = 16.dp)) }
            GithubLinks.suite(s)?.let { WebLink(it.title, it.url) }
        }
    }
    for (l in LandingPages.happeningLines(d)) Line(l)
}

@Composable
private fun RedTestsPart(tests: List<RedTest>) {
    PageHeading("Red tests")
    for (t in LandingExplain.ordered(tests)) {
        Line(LandingExplain.title(t), modifier = Modifier.padding(top = 6.dp))
        for (c in LandingExplain.chips(t)) Muted(c.text, Modifier.padding(start = 8.dp))
        if (t.first_failure_line.isNotEmpty()) Muted(t.first_failure_line)
        LandingExplain.suspects(t).takeIf { it.isNotEmpty() }?.let { Muted("Suspects: $it") }
        LandingExplain.outcome(t).takeIf { it.isNotEmpty() }?.let { Muted("Outcome: $it") }
        LandingExplain.reproducers(t).takeIf { it.isNotEmpty() }?.let { Muted("Reproduced in ${it.joinToString(", ")}") }
    }
}

@Composable
private fun SuiteRunPart(r: BatchSuiteRun) {
    Line(LandingExplain.suiteHead(r), if (r.result == "red") MaterialTheme.colorScheme.error
        else if (LandingExplain.isWarning(r)) MaterialTheme.colorScheme.tertiary else MaterialTheme.colorScheme.onSurface)
    LandingExplain.scope(r).takeIf { it.isNotEmpty() }?.let { Muted(it) }
    LandingExplain.placement(r).takeIf { it.isNotEmpty() }?.let { Muted(it) }
    val (wait, run) = LandingExplain.barShares(r)
    if (wait + run > 0.0) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp).height(6.dp)) {
            if (wait > 0) Box(Modifier.weight(wait.toFloat()).fillMaxHeight().background(MaterialTheme.colorScheme.tertiary))
            if (run > 0) Box(Modifier.weight(run.toFloat()).fillMaxHeight().background(MaterialTheme.colorScheme.primary))
        }
        Muted(LandingExplain.barText(r))
    }
}

@Composable
private fun LinksPart(d: BatchDetail, b: BatchLine) {
    PageHeading("Links and commits")
    for (wf in b.ci?.workflows.orEmpty()) {
        Line(LandingPages.ciText(BatchCi(workflows = listOf(wf))).removePrefix("CI: "),
            if (wf.failed > 0) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface)
    }
    for (l in LandingPages.githubLinks(d)) WebLink(l.title, l.url)
    LandingPages.noteText(d).takeIf { it.isNotEmpty() }?.let { Line(it) }
    if (d.base_tip.isNotEmpty() || d.head.isNotEmpty()) Folding("Commits") {
        if (d.base_tip.isNotEmpty()) Muted("Base ${d.base_tip}")
        if (d.head.isNotEmpty()) Muted("Head ${d.head}")
    }
}

// ---- the queue page ----

/** One entry of the queue page's list. */
internal sealed interface PhoneQueueItem {
    /** [next] is the group that forms next. */
    data class Group(val group: PlannedGroup, val next: Boolean) : PhoneQueueItem
    data object Queued : PhoneQueueItem
    data class Task(val item: TaskLanding) : PhoneQueueItem
}

/** The planned groups with their tasks, then the queued tasks in none; a task keeps its key when it changes group. */
internal fun phoneQueueItems(c: ProjectLanding): List<Pair<String, PhoneQueueItem>> = distinctRows(buildList {
    LandingCards.plannedOrdered(c).forEachIndexed { n, g ->
        add("group:${g.ordinal}" to PhoneQueueItem.Group(g, n == 0))
        for (t in g.tasks) add("t:$t" to PhoneQueueItem.Task(LandingCards.item(c, t)))
    }
    val rest = LandingCards.unplanned(c)
    if (rest.isNotEmpty()) add("queued" to PhoneQueueItem.Queued)
    for (i in rest) add("t:${i.task}" to PhoneQueueItem.Task(i))
})

@Composable
internal fun PhoneQueuePage(model: MonitorModel, project: String, open: (Page) -> Unit) {
    PageHeading("Landing queue: $project")
    val l = model.landing
    if (l == null) { PhoneViewLoading(model, AwaitedView.Landing); return }
    val c = model.landingCard(project) ?: ProjectLanding(project = project)
    var showFlaky by remember(project) { mutableStateOf(false) }
    if (showFlaky) FlakyText.of(c.develop_flaky, model.daemonNow())?.let { PhoneFlakySheet(it, { showFlaky = false }, open) }
    for (p in LandingCards.problems(c)) {
        if (p.warning) Box(Modifier.padding(horizontal = 16.dp, vertical = 2.dp)) { PhoneFlakyLine(p.full, "landing:base-flaky:$project") { showFlaky = true } }
        else Line(p.full, if (p.attention) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurfaceVariant)
    }
    for (f in c.freezes) WebLink("Open failing run", f.run_url)
    LandingCards.settingsText(c)?.let { Muted(it) }
    if (model.project.isNotEmpty() && model.project != project) {
        // The daemon sends only the selected project's landing view, so nothing is known here.
        Muted("Select $project or all projects to see its queue.")
    } else if (c.planned.isEmpty() && LandingCards.unplanned(c).isEmpty()) {
        Line("Nothing is waiting to land.")
    }
    MovingList(phoneQueueItems(c), Triple(model.project, model.landingFrom, project)) { item, leaving ->
        when (item) {
            is PhoneQueueItem.Group -> {
                val g = item.group
                PageHeading(LandingCards.plannedText(g, item.next))
                val badges = LandingCards.plannedBadges(g)
                if (badges.chips.isNotEmpty()) Muted(badges.chips.joinToString(" · "))
                for (b in badges.lines) Muted(b)
                if (g.starts.isNotEmpty()) Muted("Starts: ${g.starts}")
                CloseWindowButton(model, project, g.tasks.size, model.canCloseWindow(g) && !leaving)
            }
            PhoneQueueItem.Queued -> PageHeading("Queued")
            is PhoneQueueItem.Task -> {
                LandingTaskRow(model, item.item, open)
                LandNowButton(model, LandNowTarget.Task(item.item.task), model.canLandNow(item.item), asks = !leaving)
            }
        }
    }
}

/** Close window: owner devices only, a one-line confirm, then the pending-command label. */
@Composable
private fun CloseWindowButton(model: MonitorModel, project: String, tasks: Int, shown: Boolean) {
    if (!shown) return
    val pending = model.closeWindowLabel(project)
    OutlinedButton(onClick = { model.askCloseWindow(project, tasks) }, Modifier.padding(horizontal = 16.dp), enabled = pending == null) { Text(pending ?: "Close window") }
    model.closeWindowAsk?.takeIf { it.project == project }?.let { ask ->
        AlertDialog(
            onDismissRequest = { model.cancelCloseWindow() },
            text = { Text(ask.confirmText) },
            confirmButton = { Button(onClick = { model.confirmCloseWindow() }) { Text("Close window") } },
            dismissButton = { OutlinedButton(onClick = { model.cancelCloseWindow() }) { Text("Cancel") } },
        )
    }
}
