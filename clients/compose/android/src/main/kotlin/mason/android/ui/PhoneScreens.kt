// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.testTag
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.text
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.monitor.ui.moveSpec
import mason.monitor.ui.normalSpec
import mason.v1.*

/** One thing on the phone's first screen; [key] says what it is, not where it is. */
sealed class PhoneSidebarItem(val key: String) {
    data object Tiles : PhoneSidebarItem("tiles")
    data class Link(val id: String, val title: String, val page: Page) : PhoneSidebarItem(id)
    data class Header(val section: SidebarSection) : PhoneSidebarItem("h:${section.state}")
    /** A task is in one section only, so its id is enough: a row that changes section moves. */
    data class Row(val row: TaskRow) : PhoneSidebarItem("r:${row.id}")
}

/** The first screen's items in reading order (`PhoneLayout.sidebarOrder`, then the phone's own links). */
fun phoneSidebarItems(model: MonitorModel): List<PhoneSidebarItem> = buildList {
    for (block in PhoneLayout.sidebarOrder) when (block) {
        PhoneBlock.Tiles -> add(PhoneSidebarItem.Tiles)
        PhoneBlock.Home -> add(PhoneSidebarItem.Link("home", "Home", Page.Home))
        PhoneBlock.Sections -> for (s in model.sidebar?.sections.orEmpty()) {
            add(PhoneSidebarItem.Header(s))
            if (model.isExpanded(s)) model.filteredRows(s).forEach { add(PhoneSidebarItem.Row(it)) }
        }
        PhoneBlock.Landing -> add(PhoneSidebarItem.Link("landing", "Landing", Page.Landing))
        PhoneBlock.Usage -> add(PhoneSidebarItem.Link("usage", "LLM Providers", Page.Usage))
    }
    // Not in `PhoneLayout.sidebarOrder`, which the conformance items hold equal to the Swift core's.
    add(PhoneSidebarItem.Link("releases", "Releases", Page.Releases))
    add(PhoneSidebarItem.Link("projects", "Projects", Page.Projects))
    add(PhoneSidebarItem.Link("timeline", "Timeline", Page.Timeline))
}

/** The sidebar, as the first screen: count tiles, Home, the state sections, Landing and Usage (`PhoneLayout.sidebarOrder`). */
@Composable
fun SidebarScreen(model: MonitorModel, push: (Page) -> Unit) {
    val entries = phoneSidebarItems(model)
    val keys = entries.map { it.key }
    val search = model.search
    val motion = LocalMotion.current
    val moves = sidebarListAnimates(motion, search)
    val state = rememberLazyListState()
    // Another project, connection or search is another list: it starts with nothing to move or fade.
    key(model.sidebarListEpoch()) {
        HoldScroll(state, keys, search.isActive)
        LazyColumn(Modifier.fillMaxSize(), state = state) {
            if (model.sidebar == null) item(key = "loading") { PhoneViewLoading(model, AwaitedView.Sidebar) }
            items(entries, key = { it.key }) { e ->
                val item = if (moves) {
                    Modifier.animateItem(fadeInSpec = motion.normalSpec(), placementSpec = motion.moveSpec(), fadeOutSpec = motion.normalSpec())
                } else Modifier
                Column(item.fillMaxWidth()) {
                    when (e) {
                        PhoneSidebarItem.Tiles -> LazyRow(Modifier.padding(12.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            items(model.header?.counts.orEmpty(), key = { it.state }) { c -> Tile(model, c, push) }
                        }
                        is PhoneSidebarItem.Link -> NavRow(e.title) { push(e.page) }
                        is PhoneSidebarItem.Header -> {
                            val s = e.section
                            SectionHeader("${s.title.ifEmpty { s.state }} (${model.countText(s)})", model.isExpanded(s)) { model.toggle(s) }
                        }
                        is PhoneSidebarItem.Row -> TaskRowItem(e.row, model.accountCount) { push(Page.Task(e.row.id)) }
                    }
                }
            }
        }
    }
}

/**
 * Keeps the view where it is when the row at its top moves away, instead of following the row. To be composed
 * before the list, so that it is in force when the new [keys] are first measured.
 */
@Composable
private fun HoldScroll(state: LazyListState, keys: List<String>, searching: Boolean) {
    val last = remember { arrayOf(keys) }
    remember(keys) {
        val before = last[0]
        last[0] = keys
        Snapshot.withoutReadObservation {
            val i = state.firstVisibleItemIndex
            if (!searching && rowMovedAway(before, keys, i)) state.requestScrollToItem(i, state.firstVisibleItemScrollOffset)
        }
    }
}

/** A count tile: tinted when the state wants you. A tap opens its page when it has one, else opens its section here. */
@Composable
private fun Tile(model: MonitorModel, c: StateCount, push: (Page) -> Unit) {
    val tint = if (c.wants_you && model.connected) MaterialTheme.colorScheme.errorContainer else MaterialTheme.colorScheme.surfaceVariant
    Surface(color = tint, shape = MaterialTheme.shapes.medium, modifier = Modifier.clickable {
        if (!model.connected) return@clickable
        val p = Page.sectionPage(c.state)
        if (p != null && c.count > 0) push(p) else model.reveal(c.state)
    }) {
        Column(Modifier.padding(horizontal = 14.dp, vertical = 8.dp)) {
            Text(model.tileCount(c), style = MaterialTheme.typography.titleLarge)
            Text(model.tileLabel(c), style = MaterialTheme.typography.bodySmall)
        }
    }
}

@Composable
fun NavRow(label: String, onClick: () -> Unit) {
    Row(Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 16.dp, vertical = 14.dp)) {
        Text(label, Modifier.weight(1f), style = MaterialTheme.typography.titleMedium)
        Text("›")
    }
    HorizontalDivider()
}

@Composable
private fun SectionHeader(text: String, open: Boolean, onClick: () -> Unit) {
    Row(Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 16.dp, vertical = 10.dp)) {
        Chevron(open, Modifier.padding(end = 8.dp))
        Text(text, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.Bold)
    }
}

/** One chevron, turned down when the section is open; to a reader it is the two characters it always was. */
@Composable
private fun Chevron(open: Boolean, modifier: Modifier) {
    val motion = LocalMotion.current
    val target = chevronDegrees(open)
    val turning = if (motion.normal == 0) null else animateFloatAsState(target, motion.normalSpec(), label = "chevron")
    Text("▸", modifier
        // Read in the draw phase: a turn does not recompose the row.
        .graphicsLayer { rotationZ = turning?.value ?: target }
        .clearAndSetSemantics { text = AnnotatedString(if (open) "▾" else "▸") })
}

@Composable
fun TaskRowItem(r: TaskRow, accounts: Int, onClick: () -> Unit) {
    Column(Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 24.dp, vertical = 8.dp)) {
        Row(verticalAlignment = androidx.compose.ui.Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
            Text("#${r.id}  ${r.title}", Modifier.weight(1f, fill = false), style = MaterialTheme.typography.bodyLarge)
            TaskPriority.cardWord(r.priority, TaskCardSize.S).takeIf { it.isNotEmpty() }?.let {
                Text(it, Modifier.testTag("row:${r.id}:priority").semantics { contentDescription = TaskPriority.spoken(r.priority) },
                    color = phonePriorityColor(r.priority) ?: MaterialTheme.colorScheme.onSurface, style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.SemiBold)
            }
            mason.monitor.TaskBadgeStyle.of(r.badge)?.let { PhoneBadge(it, 14.dp, Modifier.testTag("row:${r.id}:badge")) }
        }
        // The account serving it, only when there is more than one to tell apart (task 2181).
        mason.monitor.ProviderServing.rowLabel(r, accounts)?.let {
            Text(it, style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        val sub = mason.monitor.QueueWait.line(r)
        if (sub.isNotEmpty()) Text(sub, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** The page a row pushed. Pages a phone does not have (the pipeline's graph, health, agent sessions) are not offered. */
@Composable
fun DetailScreen(model: MonitorModel, page: Page, onOpen: (Page) -> Unit, settings: @Composable () -> Unit) {
    val scroll = rememberScrollState()
    Column(Modifier.fillMaxSize().verticalScroll(scroll).padding(bottom = 24.dp)) {
        if (!model.connected && page != Page.Settings) {
            Text("Not connected: showing nothing until the daemon answers.", Modifier.padding(16.dp))
            return@Column
        }
        when (page) {
            Page.Home -> HomePage(model, onOpen)
            is Page.Task -> TaskPage(model, page.id)
            Page.Landing -> LandingPage(model)
            Page.Landed -> Text("The landed page opens on the Mac or desktop monitor.", Modifier.padding(16.dp))
            Page.Releases -> ReleasesPage(model, onOpen)
            is Page.Release -> Text("A release build opens on the Mac or desktop monitor.", Modifier.padding(16.dp))
            Page.Downloads -> Text("The downloads page opens on the Mac or desktop monitor.", Modifier.padding(16.dp))
            Page.Usage -> UsagePage(model, onOpen)
            Page.Settings -> settings()
            is Page.Section -> SectionPage(model, page.name, onOpen)
            Page.Graph -> CompositionLocalProvider(LocalPageScroll provides scroll) { GraphPage(model, onOpen) }
            Page.Timeline -> TimelinePage(model, onOpen)
            Page.Hosts -> Text("The Hosts page opens on the Mac or desktop monitor.", Modifier.padding(16.dp))
            Page.Projects -> ProjectsPage(model, onOpen)
            is Page.Diagnosis -> PhoneDiagnosisPage(model, page.id)
            Page.Pipeline, Page.Health -> Text("Not on a phone. Use the Mac or desktop monitor.", Modifier.padding(16.dp))
        }
    }
}

@Composable
private fun Heading(text: String) = Text(text, Modifier.padding(start = 16.dp, top = 16.dp, end = 16.dp, bottom = 4.dp), style = MaterialTheme.typography.titleMedium)

/** What Home's Needs you line says: "1 question needs you" / "N questions need you"; null with none. */
fun phoneNeedsYouLine(home: HomeView?): String? {
    val n = home?.attention?.size ?: 0
    if (n == 0) return null
    return if (n == 1) "1 question needs you" else "$n questions need you"
}

@Composable
private fun HomePage(model: MonitorModel, open: (Page) -> Unit) {
    val home = model.home
    Text(home?.status ?: model.header?.status.orEmpty(), Modifier.padding(16.dp), style = MaterialTheme.typography.titleLarge)
    if (home == null) { PhoneViewLoading(model, AwaitedView.Home); MiniTaskGraph(model, open); return }
    phoneNeedsYouLine(home)?.let { line ->
        Column(Modifier.padding(horizontal = 16.dp, vertical = 4.dp)) {
            Text(line, Modifier.testTag("home:question-count"), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyLarge)
            OutlinedButton(onClick = { open(Page.Section("needs_attention")) }, Modifier.testTag("home:needs-you")) { Text("Open Needs you") }
        }
    }
    Heading("Stages")
    for (s in home.stages) {
        val p = Page.sectionPage(s.state)
        NavRow("${s.title.ifEmpty { s.state }} (${s.count})") { p?.let(open) }
    }
    MiniTaskGraph(model, open)
    home.queue_hold?.let { h ->
        Text(h.summary, Modifier.padding(horizontal = 16.dp, vertical = 4.dp),
            color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium)
        h.party?.takeIf { it.lease }?.let {
            Text(mason.monitor.QueueWait.lease(it, model.daemonNow()), Modifier.padding(horizontal = 24.dp), style = MaterialTheme.typography.bodySmall)
        }
    }
    HomeLanding(model, open)
    HomeHosts(model, home, open)
    model.placementText(PlacementScope.Global)?.let { Text("Runs on: $it", Modifier.padding(horizontal = 16.dp, vertical = 2.dp), style = MaterialTheme.typography.bodySmall) }
}

/** What Home's Landing preview draws: null while the view has not arrived, so that nothing is called empty. */
fun phoneHomeLanding(model: MonitorModel): LandingPreview? = model.landing?.let { LandingPreview(it.cards) }

/** The Landing preview: a heading that opens Landing, a block per busy project, then the button. The LANDING view is subscribed while Home shows (Connection.kt). */
@Composable
private fun HomeLanding(model: MonitorModel, open: (Page) -> Unit) {
    Row(Modifier.fillMaxWidth().clickable { open(Page.Landing) }) { Heading("Landing") }
    val preview = remember(model.landing) { phoneHomeLanding(model) }
    if (preview == null) {
        PhoneViewLoading(model, AwaitedView.Landing, modifier = Modifier.padding(horizontal = 16.dp))
        OutlinedButton(onClick = { open(Page.Landing) }, Modifier.padding(horizontal = 16.dp).testTag("home:open-landing")) { Text("Open landing queue") }
        return
    }
    if (preview.isEmpty) {
        Text("Nothing is landing.", Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodyMedium)
    }
    val epoch = model.project to model.landingFrom
    MovingList(distinctRows(preview.projects.map { "p:${it.name}" to it }), epoch) { p, _ ->
        Column(Modifier.padding(horizontal = 16.dp, vertical = 4.dp).testTag("home:landing-project:${p.name}")) {
            Text(p.name, style = MaterialTheme.typography.titleSmall)
            p.batchSummaries.forEach { Text(it, style = MaterialTheme.typography.bodySmall) }
            Text("${p.queuedCount} queued", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            p.attentionLines.forEach { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
            MovingList(distinctRows(p.tasks.map { "t:${it.task}" to it }), epoch) { t, _ ->
                model.sectionRows("landing").firstOrNull { it.id == t.task }?.let { r -> TaskRowItem(r, model.accountCount) { open(Page.Task(r.id)) } }
                    ?: Text("${t.key} ${t.title}".trim(), Modifier.clickable { open(Page.Task(t.task)) }.padding(horizontal = 24.dp, vertical = 4.dp))
            }
            if (p.moreTasks > 0) Text("+${p.moreTasks}", style = MaterialTheme.typography.bodySmall)
        }
    }
    if (preview.moreProjects > 0) Text("+${preview.moreProjects} more projects", Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodySmall)
    preview.waitingLine?.let { Text(it, Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodyMedium) }
    OutlinedButton(onClick = { open(Page.Landing) }, Modifier.padding(horizontal = 16.dp).testTag("home:open-landing")) { Text("Open landing queue") }
}

/** One host as a card: its title and status, a row per task running there with its run lines, plain lines for other runs, "idle". */
@Composable
private fun HomeHosts(model: MonitorModel, home: HomeView, open: (Page) -> Unit) {
    val hosts = Hosts.visible(home) ?: return
    Heading("Hosts")
    val now = model.daemonNow()
    for (h in hosts) {
        Card(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp).testTag("hosts:${h.kind}:${h.name}")) {
            Column(Modifier.padding(vertical = 8.dp)) {
                Text(Hosts.title(h), Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.titleSmall)
                Text(Hosts.count(h), Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                val cards = Hosts.cards(h)
                // Keyed by host, so that a host's rows keep their state when the cards change places.
                key(h.kind, h.name) {
                    val shown = remember { RowMotion() }
                    val keys = rowKeys(cards.tasks.map { it.row.id })
                    shown.update(keys, model.project, model.homeFrom, LocalMotion.current)
                    cards.tasks.forEachIndexed { i, c ->
                        key(shown.generation, keys[i]) {
                            Column(Modifier.movingRow(shown, keys[i]).testTag("hosts:card:${h.name.ifEmpty { h.kind }}:${c.row.id}")) {
                                TaskRowItem(c.row, model.accountCount) { open(Page.Task(c.row.id)) }
                                for (r in c.runs) Text(Hosts.runLine(r, now), Modifier.padding(horizontal = 32.dp), style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                }
                for (r in cards.other) Text(Hosts.runLine(r, now), Modifier.padding(horizontal = 16.dp, vertical = 2.dp), style = MaterialTheme.typography.bodySmall)
            }
        }
    }
}

/** "Sessions in use, all providers: 8 of 32": read-only. Each provider's limit is stepped on its own card. */
@Composable
private fun SessionTotalLine(home: HomeView) {
    Text("Sessions in use, all providers: ${home.sessions_used} of ${home.sessions_limit}", Modifier.padding(horizontal = 16.dp, vertical = 4.dp).testTag("sessions"), style = MaterialTheme.typography.bodyMedium)
}

@Composable
private fun SectionPage(model: MonitorModel, name: String, open: (Page) -> Unit) {
    val rows = model.sectionRows(name)
    model.sectionCountText(name)?.let { Text(it, Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodySmall) }
    if (model.sidebar == null) PhoneViewLoading(model, AwaitedView.Sidebar, SectionPages.title(name))
    else if (rows.isEmpty()) Text("Nothing here.", Modifier.padding(16.dp))
    if (name == "testing" && rows.isNotEmpty()) {
        OutlinedButton(onClick = { model.skipAllTests(rows) }, Modifier.padding(horizontal = 16.dp), enabled = model.skipDisabledReason == null && !model.anySkipPending(rows)) { Text(model.skipAllLabel(rows) ?: "Skip testing for all") }
        (model.skipDisabledReason ?: model.skipNotice ?: model.lastResult)?.let { Text(it, Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodySmall) }
    }
    if (name == "landing" && rows.isNotEmpty()) {
        var askAll by androidx.compose.runtime.remember { androidx.compose.runtime.mutableStateOf(false) }
        OutlinedButton(onClick = { askAll = true }, Modifier.padding(horizontal = 16.dp), enabled = model.landDisabledReason == null) { Text("Land now for all") }
        (model.landDisabledReason ?: model.landNotice ?: model.lastResult)?.let { Text(it, Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodySmall) }
        if (askAll) {
            AlertDialog(
                onDismissRequest = { askAll = false },
                text = { Text("Land ${model.landableRows(rows).size} tasks now? Their remaining tests run after the merge; a red result raises an alert.") },
                confirmButton = { Button(onClick = { askAll = false; model.landAllNow(rows) }) { Text("Land now") } },
                dismissButton = { OutlinedButton(onClick = { askAll = false }) { Text("Cancel") } },
            )
        }
    }
    val shown = remember(name) { RowMotion() }
    val keys = rowKeys(rows.map { it.id })
    shown.update(keys.takeIf { model.sidebar != null }, model.project, model.sidebarFrom, LocalMotion.current)
    rows.forEachIndexed { i, r ->
        key(name, shown.generation, keys[i]) {
            Column(Modifier.movingRow(shown, keys[i])) {
                TaskRowItem(r, model.accountCount) { open(Page.Task(r.id)) }
                if (name == "landing") LandNowButton(model, LandNowTarget.Task(r.id), model.canAct && "land_now" in r.allowed_actions)
                val progress = SectionPages.suiteProgress(r)
                if (progress.isNotEmpty()) Text(progress, Modifier.padding(horizontal = 24.dp), style = MaterialTheme.typography.bodySmall)
            }
        }
    }
}

/** Land now on the lists and the task page: owner devices only, a one-line confirm, then the pending-command label. */
@Composable
private fun LandNowButton(model: MonitorModel, target: LandNowTarget, shown: Boolean, modifier: Modifier = Modifier.padding(horizontal = 24.dp), busy: Boolean = false, asks: Boolean = true) {
    if (!shown) return
    val pending = model.landNowLabel(target)
    OutlinedButton(onClick = { model.askLandNow(target) }, modifier, enabled = pending == null && !busy) { Text(pending ?: "Land now") }
    // A row fading out does not hold the question open.
    if (asks && model.landNowAsk == target) {
        AlertDialog(
            onDismissRequest = { model.cancelLandNow() },
            text = { Text(target.confirmText) },
            confirmButton = { Button(onClick = { model.confirmLandNow() }) { Text("Land now") } },
            dismissButton = { OutlinedButton(onClick = { model.cancelLandNow() }) { Text("Cancel") } },
        )
    }
}

@Composable
private fun LandingPage(model: MonitorModel) {
    val l = model.landing
    if (l == null) { PhoneViewLoading(model, AwaitedView.Landing); return }
    if (l.frozen) Text("Landing is frozen. ${l.note}", Modifier.padding(16.dp), color = MaterialTheme.colorScheme.error)
    for (m in l.modes) Text(m, Modifier.padding(horizontal = 16.dp, vertical = 2.dp), style = MaterialTheme.typography.bodySmall)
    MovingList(phoneLandingItems(l), model.project to model.landingFrom) { item, leaving ->
        when (item) {
            is PhoneLandingItem.Title -> Heading(item.text)
            PhoneLandingItem.QueueEmpty -> Text("Nothing is waiting to land.", Modifier.padding(horizontal = 16.dp))
            is PhoneLandingItem.Queued -> {
                val r = item.row
                TaskRowItem(r, model.accountCount) {}
                LandNowButton(model, LandNowTarget.Task(r.id), model.canAct && "land_now" in r.allowed_actions, asks = !leaving)
            }
            is PhoneLandingItem.Batch -> {
                val b = item.batch
                Text("Batch #${b.id} · ${mason.monitor.LandingCards.batchSizeText(b)} ${b.phase}${if (b.running) " (running)" else ""}: ${b.tasks.joinToString(" ") { "#$it" }}", Modifier.padding(horizontal = 24.dp, vertical = 2.dp), style = MaterialTheme.typography.bodySmall)
                LandNowButton(model, LandNowTarget.Batch(b.id), model.canLandNow(b), asks = !leaving)
            }
            is PhoneLandingItem.Debt -> {
                val d = item.debt
                Text("#${d.task}  ${d.scope}  ${d.status}: ${d.reason}", Modifier.padding(horizontal = 24.dp, vertical = 2.dp), style = MaterialTheme.typography.bodySmall)
            }
        }
    }
}

/** One thing in the Landing page's lists, headings included, so that they move with what is under them. */
internal sealed interface PhoneLandingItem {
    data class Title(val text: String) : PhoneLandingItem
    data object QueueEmpty : PhoneLandingItem
    data class Queued(val row: TaskRow) : PhoneLandingItem
    data class Batch(val batch: BatchLine) : PhoneLandingItem
    data class Debt(val debt: DebtLine) : PhoneLandingItem
}

/** The Landing page's queue, batches and debts in reading order, each under a key that says what it is. */
internal fun phoneLandingItems(l: LandingView): List<Pair<String, PhoneLandingItem>> = distinctRows(buildList {
    add("h:queue" to PhoneLandingItem.Title("Queue (${l.queue.size})"))
    if (l.queue.isEmpty()) add("q:none" to PhoneLandingItem.QueueEmpty)
    for (r in l.queue) add("q:${r.id}" to PhoneLandingItem.Queued(r))
    if (l.batches.isNotEmpty()) {
        add("h:batches" to PhoneLandingItem.Title("Batches"))
        for (b in l.batches) add("b:${b.id}" to PhoneLandingItem.Batch(b))
    }
    if (l.debts.isNotEmpty()) {
        add("h:debts" to PhoneLandingItem.Title("Debts"))
        for (d in l.debts) add("d:${d.id}" to PhoneLandingItem.Debt(d))
    }
})

/** What the phone Releases page draws: the configured trains as cards, then the projects with no train (read-only, no buttons). */
class PhoneReleases(val cards: List<Releases.Card>, val notSetUp: List<Releases.Card>, val problems: List<String>)

fun phoneReleases(model: MonitorModel): PhoneReleases? {
    val views = Releases.projectViews(model.releases, model.project)
    if (views.isEmpty()) return null
    return PhoneReleases(Releases.cards(views), Releases.unconfigured(views), views.map { it.problem }.filter { it.isNotEmpty() })
}

/** The read-only Releases page (#1691, #2591): every project's cards, then a Not set up list; no Release now, gear or Set up button on a phone. */
@Composable
private fun ReleasesPage(model: MonitorModel, open: (Page) -> Unit) {
    val pr = phoneReleases(model)
    if (model.releases == null) { PhoneViewLoading(model, AwaitedView.Releases); return }
    if (pr == null) { Text("Loading…", Modifier.padding(16.dp)); return }
    for (p in pr.problems) Text(p, Modifier.padding(16.dp), color = MaterialTheme.colorScheme.error)
    for (c in pr.cards) {
        val t = c.train
        val n = pr.cards.count { it.project == c.project }
        Column(Modifier.testTag(Releases.cardId(c.project))) {
            Heading(Releases.label(c.project, t, n))
            t.failure?.let { f ->
                // The phone's scheme has no warning colour: an unconfirmed build takes the tertiary one.
                val color = if (Releases.isWarning(f)) MaterialTheme.colorScheme.tertiary else MaterialTheme.colorScheme.error
                Column(Modifier.clickable { open(Page.Release(f.build?.id ?: 0L)) }.padding(horizontal = 16.dp).testTag(Releases.failureId(c.project))) {
                    Text(f.line, color = color)
                    Text(Releases.shippedText(f), color = color, style = MaterialTheme.typography.bodySmall)
                }
            }
            Releases.buildingLine(t)?.let { Text(it, Modifier.padding(horizontal = 16.dp)) }
            Text(Releases.publicText(t), Modifier.padding(horizontal = 16.dp))
            t.counts?.let { k0 -> for (k in Releases.countKinds(k0)) Text("${k.n} ${k.title}", Modifier.padding(horizontal = 24.dp, vertical = 2.dp), style = MaterialTheme.typography.bodyMedium) }
            Releases.draftsText(t)?.let { Text("$it: publish on GitHub", Modifier.padding(horizontal = 16.dp)) }
            Releases.nextText(t).takeIf { it.isNotEmpty() }?.let { Text(it, Modifier.padding(horizontal = 16.dp)) }
            if (t.triggers.isNotEmpty()) Text("Triggers: ${t.triggers.joinToString(", ")}", Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodySmall)
        }
    }
    if (pr.notSetUp.isNotEmpty()) {
        Column(Modifier.testTag(Releases.UNCONFIGURED_CARD_ID)) {
            Heading(Releases.UNCONFIGURED_TITLE)
            for (e in pr.notSetUp) Text("${e.project}  ${Releases.statusText(e.train.setup)}", Modifier.padding(horizontal = 16.dp, vertical = 2.dp))
        }
    }
}

@Composable
private fun UsagePage(model: MonitorModel, open: (Page) -> Unit) {
    model.home?.let { SessionTotalLine(it) }
    if (model.canAct) {
        Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp), horizontalArrangement = Arrangement.End) {
            OutlinedButton(onClick = { model.openProviderSettings() }, Modifier.testTag("providers:settings")) { Text("⚙") }
        }
    }
    if (model.providerSettingsOpen) {
        ProviderSettingsScreen(model) { p -> model.project = p; model.closeProviderSettings(); open(Page.Settings) }
    }
    val u = model.usage
    if (u == null) { Text("Loading…", Modifier.padding(16.dp)); return }
    if (u.note.isNotEmpty()) Text(u.note, Modifier.padding(16.dp), style = MaterialTheme.typography.bodySmall)
    for (p in u.providers) {
        Heading(mason.monitor.ProviderUsage.heading(p))
        Text("${p.sessions_used} of ${p.sessions_limit} sessions  ·  ${p.status}", Modifier.padding(horizontal = 16.dp))
        Row(Modifier.padding(horizontal = 16.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
            val limit = p.sessions_limit.toInt()
            OutlinedButton(onClick = { model.stepProviderSessionLimit(p.name, -1) }, Modifier.testTag("providers:sessions:decrease:${p.name}"), enabled = model.canAct && limit > 0) { Text("−") }
            Text("$limit", Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.titleMedium)
            OutlinedButton(onClick = { model.stepProviderSessionLimit(p.name, 1) }, Modifier.testTag("providers:sessions:increase:${p.name}"), enabled = model.canAct) { Text("+") }
        }
        // The tasks it serves now; each opens its task, those waiting at the gate muted (task 2181).
        mason.monitor.ProviderServing.heading(p)?.let { Text(it, Modifier.padding(horizontal = 16.dp, vertical = 2.dp), style = MaterialTheme.typography.labelMedium) }
        for (l in mason.monitor.ProviderServing.lines(p, model.daemonNow())) {
            Text(
                l.text, Modifier.clickable { open(Page.Task(l.task)) }.padding(horizontal = 24.dp, vertical = 2.dp),
                style = MaterialTheme.typography.bodySmall,
                color = if (l.waiting) MaterialTheme.colorScheme.onSurfaceVariant else MaterialTheme.colorScheme.primary,
            )
        }
        for (w in p.windows) {
            val pct = if (w.has_percent) "${w.percent.toInt()}%" else if (w.reported) "" else "not reported"
            Text("${w.label} $pct  ${mason.monitor.ProviderUsage.resetText(w)}".trim(), Modifier.padding(horizontal = 24.dp, vertical = 2.dp), style = MaterialTheme.typography.bodyMedium)
        }
        if (p.blocked_text.isNotEmpty()) Text(p.blocked_text, Modifier.padding(horizontal = 24.dp), color = MaterialTheme.colorScheme.error)
    }
}

/** The task: where it is, its decision card (options and Other), the actions the daemon allows, the plan and the log tail. */
@Composable
private fun TaskPage(model: MonitorModel, id: Long) {
    val d = model.taskDetail?.takeIf { it.row?.id == id }
    if (d == null) { Text("Loading task #$id…", Modifier.padding(16.dp)); return }
    val row = d.row ?: return
    var confirmCancel by remember(id) { mutableStateOf(false) }
    Row(Modifier.padding(16.dp), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(row.title, Modifier.weight(1f, fill = false), style = MaterialTheme.typography.titleLarge)
        mason.monitor.TaskBadgeStyle.of(row.badge)?.let { b ->
            PhoneBadge(b, 18.dp, Modifier.testTag("detail:badge"))
            Text(b.text, Modifier.testTag("detail:badge-text"), style = MaterialTheme.typography.bodySmall)
        }
    }
    Text("#${row.id}  ${row.state}  ${row.project}", Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodySmall)
    PriorityRow(model, row, d.can_set_priority)
    mason.monitor.ProviderServing.pageLine(row)?.let { Text(it, Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodySmall) }
    val sub = row.why_waiting.ifEmpty { row.activity }
    if (sub.isNotEmpty()) Text(sub, Modifier.padding(horizontal = 16.dp, vertical = 4.dp))
    row.wait?.let { w ->
        Text(mason.monitor.QueueWait.badge(w.cause), Modifier.padding(horizontal = 16.dp), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.labelMedium)
        for (line in mason.monitor.QueueWait.chain(w, row.key)) Text(line, Modifier.padding(horizontal = 24.dp, vertical = 1.dp), style = MaterialTheme.typography.bodySmall)
    }
    d.card?.takeIf { it.ask.isNotEmpty() || it.options.isNotEmpty() }?.let { DecisionCardView(model, id, it) }
    if (d.failure.isNotEmpty()) Text(d.failure, Modifier.padding(16.dp), color = MaterialTheme.colorScheme.error)
    if (d.closing.isNotEmpty()) Text(d.closing, Modifier.padding(horizontal = 16.dp, vertical = 4.dp))
    val failedPage = if (row.state == "failed") mason.monitor.FailedPage.choose(d.card != null, d.diagnosis_running != null, row.allowed_actions) else null
    d.diagnosis_running?.takeIf { failedPage == mason.monitor.FailedPage.Diagnosing }?.let {
        Text(mason.monitor.diagnosingLine(it.started_ms, it.ran_on, model.daemonNow()), Modifier.padding(horizontal = 16.dp, vertical = 4.dp), color = MaterialTheme.colorScheme.error)
    }
    TaskActions(model, row, failedPage) { confirmCancel = true }
    d.plan_view?.let { p ->
        Heading("Plan")
        Text(PlanText.copyAsText(p), Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodyMedium)
    }
    if (d.steps.isNotEmpty()) {
        Heading("Steps")
        for (s in d.steps) Text("${s.name}  ${s.outcome}", Modifier.padding(horizontal = 24.dp, vertical = 2.dp), style = MaterialTheme.typography.bodySmall)
    }
    // The log tail only: full logs and run history are not on a phone (deliberate difference phone.log-deep-dives).
    if (d.log_tail.isNotEmpty()) {
        Heading("Log tail")
        Text(d.log_tail, Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodySmall, fontFamily = androidx.compose.ui.text.font.FontFamily.Monospace)
    }
    if (confirmCancel) {
        AlertDialog(
            onDismissRequest = { confirmCancel = false },
            title = { Text("Cancel task #${row.id}?") },
            text = { Text("The task stops and its work is dropped.") },
            confirmButton = { TextButton(onClick = { confirmCancel = false; model.cancel(row.id) }) { Text("Cancel task") } },
            dismissButton = { TextButton(onClick = { confirmCancel = false }) { Text("Keep") } },
        )
    }
}

/**
 * The Priority row beside the state: a menu in a bottom sheet while the daemon accepts a change and this device is the
 * owner's, plain text otherwise, none from a daemon that sends no level. It shows `TaskRow.priority` only: a choice
 * sends the command and the row follows the daemon's next update; a refusal shows the daemon's message.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun PriorityRow(model: MonitorModel, row: TaskRow, canSet: Boolean) {
    val kind = TaskPriority.row(row.priority, canSet, model.canAct)
    if (kind == TaskPriority.Row.NONE) return
    var open by remember(row.id) { mutableStateOf(false) }
    val label = "Priority: ${TaskPriority.label(row.priority)}"
    val base = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp)
    if (kind == TaskPriority.Row.TEXT) {
        Text(label, base.testTag("detail:priority"), style = MaterialTheme.typography.bodyMedium)
    } else {
        Text("$label ▾", base.clickable { open = true }.testTag("detail:priority"), style = MaterialTheme.typography.bodyMedium, fontWeight = FontWeight.SemiBold)
    }
    model.actionError(row.id)?.let { Text(it, Modifier.padding(horizontal = 16.dp), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.error) }
    if (open) {
        ModalBottomSheet(onDismissRequest = { open = false }) {
            for (level in TaskPriority.LEVELS) {
                val current = level == row.priority
                Text((if (current) "✓ " else "") + TaskPriority.label(level),
                    Modifier.fillMaxWidth().clickable {
                        open = false
                        if (!current) model.setPriority(row.id, level)
                    }.padding(horizontal = 24.dp, vertical = 14.dp).testTag("detail:priority:$level"),
                    style = MaterialTheme.typography.titleMedium, fontWeight = if (current) FontWeight.Bold else FontWeight.Normal)
            }
            Spacer(Modifier.height(24.dp))
        }
    }
}

/** Cancel, skip testing and land now, each only when the daemon allows it for this task and this device may act. */
@Composable
private fun TaskActions(model: MonitorModel, row: TaskRow, failedPage: mason.monitor.FailedPage?, askCancel: () -> Unit) {
    if (!model.canAct) return
    var otherOpen by remember(row.id) { mutableStateOf(false) }
    // Behind a diagnosis, Cancel folds into a collapsed "Other actions" row.
    val folded = failedPage?.hidesUnderOther("cancel") == true
    Row(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        if ("diagnose" in row.allowed_actions) OutlinedButton(onClick = { model.diagnose(row.id) }, enabled = !model.isBusy(row.id)) { Text(model.pendingLabel(row.id, "diagnose") ?: "Diagnose") }
        if (folded && "cancel" in row.allowed_actions) {
            // Another task starts closed, with nothing to animate.
            key(row.id) {
                // One item of the row, so that the gap before Cancel opens and closes with it.
                Row {
                    TextButton(onClick = { otherOpen = !otherOpen }) { Text(if (otherOpen) "Other actions ▾" else "Other actions ▸") }
                    val motion = LocalMotion.current
                    AnimatedVisibility(
                        otherOpen,
                        enter = expandHorizontally(motion.normalSpec(), expandFrom = androidx.compose.ui.Alignment.Start) + fadeIn(motion.normalSpec()),
                        exit = shrinkHorizontally(motion.normalSpec(), shrinkTowards = androidx.compose.ui.Alignment.Start) + fadeOut(motion.normalSpec()),
                    ) { OutlinedButton(onClick = { tapWhileOpen(otherOpen, askCancel) }, Modifier.padding(start = 8.dp)) { Text("Cancel") } }
                }
            }
        } else if ("cancel" in row.allowed_actions) OutlinedButton(onClick = askCancel) { Text("Cancel") }
        model.actionError(row.id)?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
        if ("skip_test" in row.allowed_actions) OutlinedButton(onClick = { model.skipTest(row.id, row.step) }, enabled = !model.isBusy(row.id)) { Text(model.pendingLabel(row.id, "skip_test") ?: "Skip testing") }
        LandNowButton(model, LandNowTarget.Task(row.id), "land_now" in row.allowed_actions, Modifier, model.isBusy(row.id))
    }
}

/** A folded button stays on screen while it leaves; a tap on it then does nothing. */
internal fun tapWhileOpen(open: Boolean, action: () -> Unit) {
    if (open) action()
}

/** A question: each option is a button (several can be checked on a multi-select card), and Other takes free text. */
@Composable
private fun DecisionCardView(model: MonitorModel, task: Long, card: DecisionCard) {
    var selection by remember(card.hash) { mutableStateOf(MultiSelection.starting(card.options.size, card.options.indexOfFirst { it.recommended }.takeIf { it >= 0 })) }
    var other by remember(card.hash) { mutableStateOf("") }
    var context by remember(card.hash) { mutableStateOf("") }
    Surface(color = MaterialTheme.colorScheme.surfaceVariant, shape = MaterialTheme.shapes.medium, modifier = Modifier.padding(16.dp).fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(card.ask, style = MaterialTheme.typography.titleMedium)
            if (card.why.isNotEmpty()) Text(card.why, style = MaterialTheme.typography.bodyMedium)
            for (e in card.evidence) Text(e, style = MaterialTheme.typography.bodySmall)
            card.options.forEachIndexed { i, o ->
                val label = if (o.recommended) "${o.label} (recommended)" else o.label
                if (card.multi_select) {
                    Row(Modifier.fillMaxWidth().clickable(enabled = model.canAct) { selection = selection.toggle(i) }, verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
                        Checkbox(checked = i in selection.checked, onCheckedChange = { selection = selection.toggle(i) }, enabled = model.canAct)
                        Text(label)
                    }
                } else {
                    Button(onClick = { model.answer(task, mason.monitor.AnswerRequest.option(i, context), card.hash); context = "" }, enabled = model.canAct, modifier = Modifier.fillMaxWidth()) { Text(label) }
                }
            }
            if (card.multi_select) {
                Button(onClick = { selection.answer?.let { model.answer(task, mason.monitor.AnswerRequest.multi(it, context), card.hash); context = "" } }, enabled = model.canAct && selection.answer != null) { Text("Send") }
            }
            OutlinedTextField(value = context, onValueChange = { context = it }, label = { Text("Add context (optional)") }, enabled = model.canAct, modifier = Modifier.fillMaxWidth())
            OutlinedTextField(value = other, onValueChange = { other = it }, label = { Text("Other") }, enabled = model.canAct, modifier = Modifier.fillMaxWidth())
            Button(onClick = { mason.monitor.AnswerRequest.other(other, context)?.let { model.answer(task, it, card.hash); other = ""; context = "" } }, enabled = model.canAct && otherAnswer(other) != null) { Text("Send other") }
            if (!model.canAct) Text("This device can look but not answer.", style = MaterialTheme.typography.bodySmall)
        }
    }
}

/** The paired daemon, its role and the address last reached, with Forget. */
@Composable
fun PairedSettings(record: PairedRecordView?, host: String?, forget: () -> Unit) {
    var confirm by remember { mutableStateOf(false) }
    if (record == null) { Text("No daemon is paired.", Modifier.padding(16.dp)); return }
    Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text("Name: ${record.host}")
        Text("Role: ${record.role}")
        Text("Fingerprint: ${mason.android.PairingScreenState.shortFingerprint(record.fingerprint)}")
        host?.let { Text("Last used: $it") }
        Button(onClick = { confirm = true }, colors = ButtonDefaults.buttonColors(containerColor = MaterialTheme.colorScheme.error)) { Text("Forget this daemon") }
    }
    if (confirm) {
        AlertDialog(
            onDismissRequest = { confirm = false },
            title = { Text("Forget this daemon?") },
            text = { Text("The token on this phone is deleted. You will pair again to use it.") },
            confirmButton = { TextButton(onClick = { confirm = false; forget() }) { Text("Forget") } },
            dismissButton = { TextButton(onClick = { confirm = false }) { Text("Keep") } },
        )
    }
}
