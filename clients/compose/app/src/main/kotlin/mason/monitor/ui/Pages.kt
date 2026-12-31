// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.updateTransition
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.Image
import androidx.compose.foundation.TooltipArea
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.Placeable
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.constrainHeight
import androidx.compose.ui.unit.constrainWidth
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.foundation.horizontalScroll
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.flow.first
import kotlin.math.max
import mason.monitor.*
import mason.v1.AttentionItem
import mason.v1.OwnerActionNeed
import mason.v1.CellState
import mason.v1.StepPhase
import mason.v1.Compilation
import mason.v1.TaskDetailView
import mason.v1.TaskRow

/** The main view: exactly one of Home, a task's detail, or another page. */
@Composable
fun MainPane(model: MonitorModel, modifier: Modifier = Modifier) {
    val theme = LocalTheme.current
    BoxWithConstraints(modifier.background(theme.background)) {
      CompositionLocalProvider(LocalCardPageHeight provides maxHeight.value.toDouble()) {
        when (val p = model.page) {
            Page.Home -> HomePage(model)
            is Page.Task -> TaskDetailPage(model, p.id)
            Page.Landing -> LandingPage(model)
            Page.Landed -> LandedPage(model)
            Page.Releases -> ReleasesPage(model)
            is Page.Release -> ReleaseBuildPage(model, p.id)
            Page.Downloads -> DownloadsPage(model)
            Page.Usage -> ProvidersPage(model)
            Page.Pipeline -> EditorPage(model)
            Page.Health -> HealthPage(model)
            Page.Settings -> SettingsPage(model)
            Page.Graph -> TaskGraphPage(model)
            Page.Timeline -> TimelinePage(model)
            Page.Projects -> ProjectsPage(model)
            Page.Hosts -> HostsPage(model)
            is Page.Section -> SectionPage(model, p.name)
            is Page.Diagnosis -> DiagnosisPage(model, p.id)
        }
      }
        // While the panel is hidden the toggle floats where the panel's edge would be.
        if (model.sidebarHidden) {
            Box(
                Modifier.align(Alignment.TopStart).padding(theme.spacingSmall)
                    .background(theme.surface, RoundedCornerShape(theme.radius)).padding(theme.spacingSmall),
            ) { SidebarToggle(model) }
        }
    }
}

/**
 * Home's CPU and disk sections: side by side (CPU about 3:2 wider) when the page is at least
 * [HOME_TWO_COLUMN_MIN_DP] wide, stacked with CPU first below that. With no CPU reading the disk
 * section takes the whole width, and the other way round.
 */
@Composable
internal fun CpuDiskRow(model: MonitorModel) {
    val theme = LocalTheme.current
    val cpu: @Composable () -> Unit = { CpuSection(model, open = { model.go(Page.Section("cpu")) }) }
    val disk: @Composable () -> Unit = { DiskSection(model, open = { model.go(Page.Section("disk")) }) }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        if (maxWidth.value >= HOME_TWO_COLUMN_MIN_DP && model.cpu != null && model.diskSeen) {
            Row(Modifier.fillMaxWidth().testTag("home:cpu-disk-row"), horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge * 2)) {
                Box(Modifier.weight(HOME_CPU_WEIGHT).testTag("home:cpu-column")) { cpu() }
                Box(Modifier.weight(HOME_DISK_WEIGHT).testTag("home:disk-column")) { disk() }
            }
        } else {
            Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                cpu()
                disk()
            }
        }
    }
}

@Composable
internal fun Section(
    title: String,
    state: String? = null,
    open: (() -> Unit)? = null,
    trailing: (@Composable () -> Unit)? = null,
    modifier: Modifier = Modifier,
    /** Home's stage lists: a chevron that folds the list (null: not foldable) and the task count shown after the title. */
    expanded: Boolean? = null,
    onToggle: (() -> Unit)? = null,
    count: String? = null,
    /** A foldable section with nothing in it has no gap below its header. */
    empty: Boolean = false,
    content: @Composable ColumnScope.() -> Unit,
) {
    val theme = LocalTheme.current
    // A foldable section's content brings its own gap, so that the gap folds with it.
    Column(modifier, verticalArrangement = Arrangement.spacedBy(if (expanded == null) theme.spacing else 0.dp)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall),
            modifier = if (trailing != null) Modifier.fillMaxWidth() else Modifier) {
            if (expanded != null && onToggle != null && state != null) {
                val motion = LocalMotion.current
                val angle = if (expanded) 90f else 0f
                val turned = if (motion.normal == 0) angle else animateFloatAsState(angle, motion.normalSpec(), label = "chevron").value
                Text("▸", style = theme.title(color = theme.muted),
                    modifier = Modifier.clickable(onClick = onToggle).testTag("home:stage:$state:toggle")
                        .semantics { contentDescription = "$title, ${if (expanded) "expanded" else "collapsed"}"; stateDescription = if (expanded) "expanded" else "collapsed" }
                        .rotate(turned))
            }
            // The title and the '>' next to it both open the section's page.
            Text(title, style = theme.title(),
                modifier = if (open != null) Modifier.clickable(onClick = open).testTag("section-title:$title") else Modifier)
            if (state != null) StateIcon(state)
            if (count != null) Text(count, style = theme.body(color = theme.muted))
            if (open != null) {
                Text("›", style = theme.title(color = theme.muted),
                    modifier = Modifier.clickable(onClick = open).testTag("section-open:$title")
                        .semantics { contentDescription = "Open $title" })
            }
            // Task #2222: a page's own controls ('-' and '+') at the top right.
            if (trailing != null) { Spacer(Modifier.weight(1f)); trailing() }
        }
        // The fold is here, around the call: a fold inside [content] does not outlive the toggle.
        if (expanded == null) content() else FoldingContent(expanded, gap = if (empty) 0.dp else theme.spacing) { content() }
    }
}

/**
 * A foldable section's content, [gap] below its header. It grows and shrinks with the fold, and once
 * folded it is not composed. With motion off it is there or gone at once.
 */
@Composable
private fun FoldingContent(open: Boolean, gap: Dp, content: @Composable ColumnScope.() -> Unit) {
    val motion = LocalMotion.current
    val body: @Composable () -> Unit = { Column(Modifier.padding(top = gap), content = content) }
    if (motion.normal == 0) {
        if (open) body()
        return
    }
    val fold = updateTransition(open, label = "fold")
    // Clipped only while it moves: at rest a card's badge reaches past the grid.
    Box(Modifier.graphicsLayer { clip = fold.currentState != fold.targetState }) {
        fold.AnimatedVisibility(
            visible = { it },
            enter = expandVertically(motion.normalSpec(), expandFrom = Alignment.Top, clip = false) + fadeIn(motion.normalSpec()),
            exit = shrinkVertically(motion.normalSpec(), shrinkTowards = Alignment.Top, clip = false) + fadeOut(motion.normalSpec()),
        ) { body() }
    }
}

/**
 * The one look of a link: the link colour (`theme.link`), underlined, and the pointing hand on hover
 * (a touch screen ignores the cursor). Everything that opens a task's page or the tracker is drawn
 * with this, so a new link cannot forget a part of it.
 */
@Composable
internal fun Link(text: String, style: TextStyle? = null, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val theme = LocalTheme.current
    Text(
        text, style = theme.linked(style ?: theme.body()), maxLines = 1, overflow = TextOverflow.Ellipsis,
        modifier = modifier.pointerHoverIcon(PointerIcon.Hand).clickable(onClick = onClick),
    )
}

/** [base] as link text: the link colour and an underline. For the title inside a row that is clickable as a whole. */
internal fun Theme.linked(base: TextStyle): TextStyle = base.copy(color = link, textDecoration = TextDecoration.Underline)

/** The pointing hand on hover, for a row that is clickable as a whole. */
internal fun Modifier.pointingHand(): Modifier = pointerHoverIcon(PointerIcon.Hand)

/**
 * A vertically scrolling page. Its position is put back to what the history saved when this
 * entry was left, once, when [ready] (the content has arrived) and only if the owner has not
 * scrolled meanwhile; a page that has shrunk clamps. Later updates never move it again.
 */
@Composable
internal fun Scrolling(model: MonitorModel, ready: Boolean = true, content: @Composable ColumnScope.() -> Unit) {
    val theme = LocalTheme.current
    val visit = model.history.visit
    val target = model.history.restore
    val state = remember(visit) { ScrollState(0) }
    var settled by remember(visit) { mutableStateOf(target == 0) }
    LaunchedEffect(visit, ready) {
        if (ready && !settled) {
            // Wait for the content to be measured (or for the owner to scroll), then put it back.
            snapshotFlow { state.maxValue > 0 || state.value > 0 }.first { it }
            if (state.value == 0) state.scrollTo(target)
            settled = true
        }
    }
    LaunchedEffect(visit) {
        snapshotFlow { state.value }.collect { if (settled) model.reportScroll(it) }
    }
    Column(
        verticalArrangement = Arrangement.spacedBy(theme.spacingLarge),
        modifier = Modifier.fillMaxSize().verticalScroll(state).padding(theme.spacingLarge),
        content = content,
    )
}

/** Home status, notices, task stages, and previews of the monitor pages. */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
fun HomePage(model: MonitorModel) {
    val theme = LocalTheme.current
    Scrolling(model, ready = model.home != null) {
        val h = model.home
        var adding by remember { mutableStateOf(false) }
        val pic = model.homeMascot
        val statusLine: @Composable () -> Unit = {
            Text(
                if (model.connected) h?.status ?: "…" else "Not connected",
                style = theme.title(color = if (model.attention > 0) theme.attention else theme.text),
                modifier = Modifier.testTag("status"),
            )
        }
        if (pic.large) {
            Column(Modifier.fillMaxWidth(), horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                MascotPicture(pic.id, theme.mascotEmpty)
                statusLine()
                Pill("Add task", modifier = Modifier.testTag("home:add-task")) { adding = true }
            }
        } else {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge)) {
                MascotPicture(pic.id, theme.mascotStatus)
                statusLine()
            }
        }
        if (model.versionLine.isNotEmpty()) {
            TooltipArea(tooltip = {
                Text(model.versionTip, style = theme.small(color = theme.text), modifier = Modifier.background(theme.surface).padding(theme.spacing))
            }) {
                SelectionContainer {
                    Text(model.versionLine, style = theme.small(), modifier = Modifier.testTag("home:version"))
                }
            }
        }
        if (adding) AddTaskDialog(model) { adding = false }
        if (h == null) ViewLoading(model, AwaitedView.Home)
        val questions = h?.attention?.size ?: 0
        if (questions > 0) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall),
            ) {
                StateIcon("needs_attention")
                Text(
                    if (questions == 1) "1 question needs you" else "$questions questions need you",
                    style = theme.body(color = theme.attention),
                    modifier = Modifier.testTag("home:question-count"),
                )
                Pill("Open Needs you ›", modifier = Modifier.testTag("home:needs-you")) {
                    model.go(Page.Section("needs_attention"))
                }
            }
        }
        if (model.standingApprovals.isNotEmpty()) StandingNotice(model, rememberDaemonNow(model))
        val openLists = max(1, h?.stages?.count { model.isHomeSectionExpanded(it.state) } ?: 0)
        h?.stages?.forEach { st -> key(st.state) {
            val open = model.isHomeSectionExpanded(st.state)
            val view = TaskCardGrid.homeView(st.state)
            // A list that is folding away keeps the share it had, so that its cards keep their size.
            var share by remember { mutableStateOf(openLists) }
            if (open) share = openLists
            Section(st.title, st.state, open = Page.sectionPage(st.state)?.let { p -> { model.go(p) } },
                trailing = if (open) { { TaskCardSizeControls(model, view, idPrefix = "home:cards:${st.state}", fallback = TaskCardGrid.HOME_DEFAULT, autoDefault = true) } } else null,
                expanded = open, onToggle = { model.setHomeSectionExpanded(st.state, !open) }, count = "${st.rows.size}", empty = st.rows.isEmpty(),
                modifier = Modifier.testTag("home:stage:${st.state}")) {
                StageCardGrid(st.rows, model, view, TaskCardGrid.HOME_DEFAULT, share = share, minRows = 2) { r, size ->
                    Box(Modifier.testTag("home:stage-card:${st.state}:${r.id}")) {
                        TaskCard(TaskCardContent.of(r, canAct = false), size, model = model, open = { model.go(Page.Task(it)) })
                    }
                }
            }
        } }
        Section("Task graph", open = { model.go(Page.Graph) }) { MiniTaskGraph(model) }
        h?.queue_hold?.let { QueueHoldBanner(model, it) }
        Section("Landing", open = { model.go(Page.Landing) }) {
            TestingPauseBanners(model)
            HomeLandingPreview(model)
            Pill("Open landing queue ›", modifier = Modifier.testTag("home:open-landing")) { model.go(Page.Landing) }
        }
        TestingPauseHost(model)
        PlacementControl(model, PlacementScope.Global)
        h?.project?.takeIf { it.isNotEmpty() }?.let { PlacementControl(model, PlacementScope.Project(it)) }
        HostsContent(model)
        h?.compilation?.let { CompilationSection(model, it, open = { model.go(Page.Section("compilation")) }) }
    }
}

/** "Sessions in use, all providers: 8 of 32": read-only. Each provider's limit is stepped on its card. */
@Composable
fun SessionTotalLine(model: MonitorModel) {
    val theme = LocalTheme.current
    val used = model.home?.sessions_used ?: 0
    val limit = model.home?.sessions_limit ?: 0
    Text("Sessions in use, all providers: $used of $limit", style = theme.body(), modifier = Modifier.testTag("sessions"))
}

/**
 * Home's Compilation section: what holds a `compile` slot, what waits for one and why
 * (in line order), the CPU reading, and the limit's stepper.
 */
/** One GitHub runner pool beside the compile limit (#1261): in use, the limit with minus and plus, the split, the ceiling and the waiting. */
@Composable
fun RunnerLimitRows(model: MonitorModel, p: mason.v1.RunnerPool) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(2.dp), modifier = Modifier.testTag("runners:${p.name}")) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            NumberEntry(p.limit.toInt(), 0..p.ceiling.toInt(), p.name, before = RunnerLimit.head(p)) { model.setRunnerLimit(p.name, it) }
        }
        Text(RunnerLimit.detail(p), style = theme.body(color = theme.muted))
        RunnerLimit.notes(p).forEach { Text(it, style = theme.body(color = theme.muted)) }
    }
}

@Composable
fun CompilationSection(model: MonitorModel, c: Compilation, open: (() -> Unit)? = null) {
    val theme = LocalTheme.current
    val now = model.daemonNow()
    val age = { since: Long -> Format.duration(maxOf(0L, now - since)) }
    val who: @Composable (String, Long, String) -> Unit = { label, task, command ->
        if (task > 0) Link("#$task") { model.go(Page.Task(task)) }
        else if (command.isNotEmpty()) Link(label, modifier = Modifier.widthIn(max = 480.dp).testTag("compile:command")) { model.openCommand(label, command) }
        else Text(label, style = theme.body(), maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.widthIn(max = 480.dp))
    }
    Section("Compilation (all projects)", open = open) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing),
            modifier = Modifier.testTag("compile")) {
            NumberEntry(c.limit.toInt(), 1..10_000, "compile", before = "Compiling: ${c.used} of at most") { model.setCompileLimit(it) }
            Text(c.cpuLine, style = theme.body(color = theme.muted))
            c.policyLine?.let { Text(it, style = theme.body(color = theme.muted)) }
        }
        model.runnerPools.forEach { p -> RunnerLimitRows(model, p) }
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing),
            modifier = Modifier.testTag("compile:cpu")) {
            NumberEntry(c.cpu_max_pct.toInt(), MonitorModel.CPU_GATE_MIN..MonitorModel.CPU_GATE_MAX, "compile:cpu", before = "Start another compile below", unit = "%", after = "CPU", step = 5) { model.setCompileCpuGate(it) }
        }
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing),
            modifier = Modifier.testTag("compile:settle")) {
            NumberEntry(c.settle_s.toInt(), 0..MonitorModel.SETTLE_MAX, "compile:settle", before = "and wait", unit = " s", after = "after the last one started", step = 5) { model.setCompileSettle(it) }
        }
        model.lastResult?.let {
            Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("compile:refused"))
        }
        if (c.running.isEmpty()) Text("Nothing is compiling.", style = theme.body(color = theme.muted))
        c.running.forEachIndexed { i, r ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), modifier = Modifier.testTag("compile:running:$i")) {
                who(r.label, r.task, r.command)
                val detail = Format.compileHolder(r.project, r.title)
                if (r.task > 0 && detail.isNotEmpty()) Text(detail, style = theme.body(), maxLines = 1, overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.widthIn(max = 480.dp))
                if (r.interactive) Text("interactive", style = theme.body(color = theme.muted))
                Text("for ${age(r.since_ms)}", style = theme.body(color = theme.muted))
                if (r.idle_ms >= 60_000) Text("no CPU for ${Format.duration(r.idle_ms)}", style = theme.body(color = theme.slow))
            }
        }
        if (c.pending.isNotEmpty()) Text("Waiting, in line order", style = theme.body(FontWeight.SemiBold))
        c.pending.forEach { w ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.testTag("compile:pending:${w.position}")) {
                Text("${w.position}.", style = theme.body(color = theme.muted))
                who(w.label, w.task, w.command)
                Text(w.reason, style = theme.body())
                Text(
                    when {
                        w.interactive -> "interactive, ${age(w.since_ms)}"
                        w.landing -> "landing, ${age(w.since_ms)}"
                        else -> "${w.steps_remaining} steps from landing, ${age(w.since_ms)}"
                    },
                    style = theme.small(color = theme.muted),
                )
            }
        }
        c.notes.forEachIndexed { i, n ->
            Text(n, style = theme.small(color = theme.attention), modifier = Modifier.testTag("compile:note:$i"))
        }
        Text(c.rules, style = theme.small(color = theme.muted))
    }
    model.commandDialog?.let { CommandDialogView(it) { model.closeCommand() } }
}

/** A command shown whole: scrollable, monospaced, selectable, with Copy and Close; Escape closes it. */
@Composable
fun CommandDialogView(d: CommandDialog, close: () -> Unit) {
    val theme = LocalTheme.current
    androidx.compose.material3.AlertDialog(
        onDismissRequest = close,
        modifier = Modifier.onPreviewKeyEvent { e ->
            if (e.type == KeyEventType.KeyDown && e.key == Key.Escape) { close(); true } else false
        },
        title = { Text(d.title, style = theme.body(FontWeight.SemiBold), maxLines = 2) },
        text = {
            Box(Modifier.heightIn(max = 400.dp).verticalScroll(rememberScrollState()).horizontalScroll(rememberScrollState())) {
                SelectionContainer { Text(d.command, style = theme.mono(), modifier = Modifier.testTag("command:text")) }
            }
        },
        confirmButton = { androidx.compose.material3.Button(onClick = { copyToClipboard(d.command) }, modifier = Modifier.testTag("command:copy")) { Text("Copy") } },
        dismissButton = { androidx.compose.material3.Button(onClick = close, modifier = Modifier.testTag("command:close")) { Text("Close") } },
    )
}

/**
 * A task's page: step progress, activity, the live log, the plan, checks, the decision
 * card and the actions; copy buttons; why exploring was skipped.
 */
@Composable
fun TaskDetailPage(model: MonitorModel, id: Long) {
    val theme = LocalTheme.current
    val d = model.taskDetail
    val row = d?.row
    if (d == null || row == null || row.id != id) {
        // The sidebar already has this task: draw it now, fill in the rest when masond sends the page.
        val known = if (model.connected) model.sidebarRow(id) else null
        if (known != null) {
            Scrolling(model) { TaskDetail(model, TaskDetailView(row = known), loading = true) }
            TestingPauseHost(model)
            return
        }
        Text(if (model.connected) "Loading task #$id…" else "Not connected", style = theme.body(color = theme.muted),
            modifier = Modifier.padding(theme.spacingLarge))
        return
    }
    Scrolling(model) { TaskDetail(model, d) }
    TestingPauseHost(model)
}

/**
 * The task page's "Priority" row: a menu while the daemon accepts a change and the viewer is the owner, plain
 * text otherwise, nothing when the daemon sent no level. A choice only sends the command; the row follows the
 * daemon's next update.
 */
@Composable
internal fun PriorityRow(model: MonitorModel, id: Long, level: String, canSet: Boolean) {
    val word = TaskPriority.label(level)
    if (word.isEmpty()) return
    val theme = LocalTheme.current
    var open by remember { mutableStateOf(false) }
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.testTag("detail:priority")) {
        Text("Priority", style = theme.body(color = theme.muted))
        if (canSet && model.canAct) {
            Box {
                Link(word, modifier = Modifier.testTag("detail:priority:menu").semantics { contentDescription = "Priority $level, change" }) { open = true }
                androidx.compose.material3.DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                    for (l in TaskPriority.LEVELS) {
                        androidx.compose.material3.DropdownMenuItem(
                            text = { Text(TaskPriority.label(l) + if (l == level) " ✓" else "", style = theme.small(color = theme.text)) },
                            onClick = { open = false; if (l != level) model.setPriority(id, l) },
                            modifier = Modifier.testTag("detail:priority:$l"),
                        )
                    }
                }
            }
        } else {
            Text(word, style = theme.body(), modifier = Modifier.testTag("detail:priority:text"))
        }
    }
}

@Composable
private fun TaskDetail(model: MonitorModel, d: TaskDetailView, loading: Boolean = false) {
    val theme = LocalTheme.current
    val r = d.row ?: return
    val ctl = OwnerAction.controls(d)
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge), verticalAlignment = Alignment.Top) {
    // Chosen by the daemon's own state; an unknown state draws nothing. Decorative.
    remember(r.state) { Mascot.illustration(r.state) }?.let {
        Image(it, contentDescription = null, contentScale = ContentScale.Fit, modifier = Modifier.size(theme.illustration))
    }
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically) {
            Text("${r.key} ${r.title}", style = theme.title(), modifier = Modifier.testTag("detail:${r.id}"))
            TaskBadgeStyle.of(r.badge)?.let { b ->
                TaskBadgeView(b, 18.dp, tag = "detail:badge", label = b.spoken)
            }
        }
        Text("${r.project}, ${r.state.replace('_', ' ')}, ${Format.duration(r.inState(model.daemonNow()))} in this state", style = theme.body(color = theme.muted))
        PriorityRow(model, r.id, r.priority, d.can_set_priority)
        if (r.why_waiting.isNotEmpty()) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                r.wait?.let { WaitBadge(it.cause) }
                LinkedText(model, OwnerAction.summaryText(r.why_waiting, d), theme.body(), Modifier.testTag("detail:why-waiting"))
            }
            if (SettingsPayload.isInFlightHold(r.why_waiting)) {
                Link("Change the in-flight cap in Settings", theme.small(), Modifier.testTag("detail:in-flight-settings")) { model.go(Page.Settings) }
            }
        }
        r.wait?.let { w ->
            QueueWait.chain(w, r.key).forEachIndexed { i, line ->
                LinkedText(model, line, theme.small(color = theme.muted), Modifier.testTag("detail:wait-chain:$i"))
            }
        }
        GithubLinks.all(r.active_github).takeIf { it.isNotEmpty() }?.let { live ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.testTag("detail:github")) {
                Text("GitHub", style = theme.body(color = theme.muted))
                GithubLinkList(live, "detail:github")
            }
        }
        if (r.issue != 0L || d.ci_links.isNotEmpty()) CiLinksLine(d.ci_links, r.issue, r.issue_url)
        ProviderServing.pageLine(r)?.let { Text(it, style = theme.body(color = theme.muted), modifier = Modifier.testTag("detail:account")) }
        if (ctl.cpu) Text(cpuTaskLine(d.cpu_permille), style = theme.body(color = theme.muted), modifier = Modifier.testTag("cpu"))
        if (ctl.runsOn) PlacementControl(model, PlacementScope.Task(r.id))
        if (!loading) Hosts.runningOn(d.running_on, model.daemonNow())?.let {
            Text(it, style = theme.body(color = theme.muted), modifier = Modifier.testTag("detail:running-on"))
        }
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge)) {
            CopyButton(r.key, r.key)
            CopyTarget.detail(d.branch, d.worktree).forEach { t ->
                CopyValueButton(t) { (model.copier ?: ::copyToClipboard)(it) }
            }
        }
    }
    }
    if (ctl.stepSquares) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
            // Another task, or the first page after a reconnect, shows its values at once.
            key(r.id, model.detailFrom) { ProgressCells(model, r.progress, r.slow) }
            if (r.typical.isNotEmpty()) Text(r.typical, style = theme.small())
        }
        r.progress.running?.let { ProgressDetail(model, it) }
    }
    val failedPage = if (r.state == "failed") FailedPage.choose(d.card != null, d.diagnosis_running != null, r.allowed_actions) else null
    if (failedPage == FailedPage.Card) {
        // The diagnosis first: its summary is the card's why, the failure line under it.
        if (failedPage != FailedPage.Card) d.card?.let { DecisionCardView(model, r.id, it) }
        if (d.failure.isNotEmpty() && failedPage != FailedPage.Card) LinkedText(model, "Failed: ${d.failure}", theme.body(color = theme.attention), Modifier.testTag("detail:failure"))
    }
    if (failedPage == FailedPage.Diagnosing) {
        d.diagnosis_running?.let {
            Text(diagnosingLine(it.started_ms, it.ran_on, model.daemonNow()), style = theme.body(color = theme.attention), modifier = Modifier.testTag("detail:diagnosing"))
        }
    }
    ActionButtons(model, r, hasApprovalView = d.approval != null, failedPage = failedPage, skipAllTesting = ctl.skipAllTesting)
    AddToReleasePlanButton(model, r.id)
    ReleasePlanPickerUi(model)
    if (loading) Text("Loading details…", style = theme.body(color = theme.muted), modifier = Modifier.testTag("detail:loading"))
    if (r.blockers.isNotEmpty()) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("waiting-for")) {
            Text("waiting for", style = theme.body(color = theme.muted))
            r.blockers.forEach { b ->
                Link("#$b") { model.go(Page.Task(b)) }
            }
        }
    }
    BlockersView(model, r)
    if (r.blocks.isNotEmpty()) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("blocks")) {
            Text("blocks", style = theme.body(color = theme.muted))
            r.blocks.forEach { b ->
                Link("#$b") { model.go(Page.Task(b)) }
            }
        }
    }
    if (d.route.isNotEmpty()) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            Text("Started at ${d.started_at}: ${d.route}.", style = theme.body(color = theme.muted))
            if ("explore_anyway" in r.allowed_actions) Text("Use “Explore anyway” to explore it after all.", style = theme.small())
            if (d.explore_returns > 0) Text("Sent back to exploring ${d.explore_returns} time(s), at no cost.", style = theme.small())
        }
    }
    d.numbers.forEach { n ->
        Text(
            "Number ${n.kind} ${n.number}: ${n.path}" + (if (n.source == "stage") " (its stage)" else "") + (if (n.released) " (released, not reused)" else ""),
            style = theme.small(),
            modifier = Modifier.testTag("number:${n.kind}"),
        )
    }
    d.card?.let { DecisionCardView(model, r.id, it) }
    d.approval?.let { ApprovalView(model, r.id, it, r.project) }
    d.review?.let { if (it.verdict == "approve" && d.approval == null) ReviewLine(r.id, it) }
    if (d.holds == "owner" && model.canAct) ProtectedApprovalToggle(model, r.id, d.protected_approval)
    d.proposal?.let { ProposalView(model, r, it) }
    if (d.failure.isNotEmpty()) LinkedText(model, "Failed: ${d.failure}", theme.body(color = theme.attention), Modifier.testTag("detail:failure"))
    if (d.step_tokens.isNotEmpty()) Section("Tokens") {
        d.step_tokens.forEach { Text(tokenLineText(it), style = theme.body()) }
    }
    if (ctl.steps) Section("Steps") {
        d.steps.forEach { s ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), modifier = Modifier.testTag("step:${s.run}")) {
                Text("run ${s.run}", style = theme.body(color = theme.muted))
                Text(s.name.ifEmpty { s.category }, style = theme.body(FontWeight.SemiBold))
                Text("attempt ${s.attempt}", style = theme.body(color = theme.muted))
                Text(s.outcome, style = theme.body())
                r.progress.firstOrNull { it.step == s.name && it.state == CellState.PART && it.run == s.run }?.let { c ->
                    val now = rememberDaemonNow(model)
                    Text(c.countText, style = theme.body(color = theme.muted))
                    Text(c.timeText(now), style = theme.body(color = if (c.isStale(now)) theme.slow else theme.muted))
                }
            }
            if (s.context.isNotEmpty()) {
                Text(s.context, style = theme.small(color = theme.muted), modifier = Modifier.padding(start = theme.spacingLarge))
            }
            // Every session this run started, so a retry up the ladder shows.
            s.launches.forEach { l ->
                LinkedText(model, "${l.kind}: ${l.display}", theme.small(color = theme.muted), Modifier.padding(start = theme.spacingLarge))
            }
        }
    }
    if (d.closing.isNotEmpty()) Section("Tests") { LinkedText(model, d.closing, theme.body(), Modifier.testTag("detail:closing")) }
    if (d.step_phases.isNotEmpty()) Section("Test step phases") {
        d.step_phases.forEach { Text(stepPhaseText(it), style = theme.small(), modifier = Modifier.testTag("detail:phase")) }
    }
    if (d.review_findings.isNotEmpty()) Section("Review findings") {
        d.review_findings.forEach { LinkedText(model, it, theme.body()) }
    }
    if (d.debts.isNotEmpty()) Section("Debts") {
        // The debt's own `#id` is not a task, so only the rest is linked.
        d.debts.forEach {
            Row {
                Text("#${it.id} ", style = theme.body())
                LinkedText(model, "${it.scope}, ${it.status}${if (it.deferred) ", runs after landing" else ""}", theme.body())
            }
        }
    }
    if (OwnerAction.isOwnerAction(d)) OwnerActionChecklist(model, r.id, d)
    if (d.plan.isNotEmpty() || d.plan_view != null) Section("Plan") { PlanSection(model, d) }
    if (OwnerAction.taskText(d).isNotEmpty()) Section("Task") { LinkedText(model, OwnerAction.taskText(d), theme.body(), Modifier.testTag("detail:body"), selectable = true) }
    if (model.liveLog.isNotEmpty()) Section("Log") {
        LinkedText(model, model.liveLog.joinToString("\n"), theme.mono(),
            Modifier.fillMaxWidth().background(theme.surface, RoundedCornerShape(theme.radius)).padding(theme.spacing),
            selectable = true)
    }
}

@Composable
fun LandingPage(model: MonitorModel) {
    val theme = LocalTheme.current
    val focus = model.landingFocus
    val landing = model.landing
    LaunchedEffect(focus, landing) {
        if (focus != null && landing != null && landing.cards.none { it.project == focus && !LandingCards.isIdle(it) }) {
            model.consumeLandingFocus(focus)
        }
    }
    Scrolling(model) {
        Text("Landing", style = theme.title())
        TestingPauseBanners(model)
        TestingPauseHost(model)
        if (landing == null) ViewLoading(model, AwaitedView.Landing)
        landing?.let { l ->
            LandingCards.drainLine(l)?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("landing:drain")) }
            if (l.note.isNotEmpty()) Text(l.note, style = theme.body(color = if (l.frozen) theme.attention else theme.muted))
            l.modes.forEach { Text(it, style = theme.body(color = theme.muted)) }
            // One line per project: tracker off, polling with counts, or stopped with why.
            l.trackers.forEach { t ->
                Text(t, style = theme.body(color = if (t.contains("stopped") || t.contains(" off;")) theme.attention else theme.muted))
            }
            l.freezes.forEach { f ->
                LinkedText(
                    model, "Frozen: ${f.project}: ${f.reason}${if (f.fix_task > 0) " (fix: task #${f.fix_task})" else ""}",
                    theme.body(color = theme.attention),
                )
            }
            Section("Queue") {
                if (l.queue.isEmpty()) {
                    MascotPicture("nothing_landing", theme.mascotEmpty)
                    Text("Nothing is landing.", style = theme.body(color = theme.muted))
                }
                l.queue.forEach { r -> Link("${r.key} ${r.title}") { model.go(Page.Task(r.id)) } }
            }
            if (l.cards.isNotEmpty()) LandingCardRow(model, l.cards)
            else if (l.items.isNotEmpty()) Section("Landing tasks") { LandingItems(model, l.items, l.batches) }
            if (l.cards.isEmpty()) Section("Batches") {
                if (l.batches.isEmpty()) Text("No batch has formed yet.", style = theme.body(color = theme.muted))
                l.batches.forEach { b ->
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                        LinkedText(model, batchText(b), theme.body())
                    }
                    b.ci?.let { ci ->
                        Text(
                            batchCiText(ci),
                            style = theme.body(color = if (batchCiFailed(ci)) theme.attention else theme.muted),
                        )
                    }
                    BatchGithubLinks(b, "batch:github:${b.id}")
                }
                if (l.queue_idle_ms > 0) {
                    Text(
                        "Queue idle: ${l.queue_idle_ms / 1000} s with tasks waiting and nothing landing.",
                        style = theme.body(color = theme.muted),
                    )
                }
            }
            if (l.cards.isEmpty()) Section("Debts") {
                if (l.debts.isEmpty()) Text("Nothing is owed.", style = theme.body(color = theme.muted))
                l.debts.forEach { x ->
                    Row {
                        Text("#${x.id} ", style = theme.body())
                        LinkedText(model, "task #${x.task} ${x.scope}: ${x.reason.ifEmpty { "no reason given" }}", theme.body())
                    }
                }
            }
        }
    }
}

/** One line per batch: where it is, who landed, who was parked, and why. */
fun batchText(b: mason.v1.BatchLine): String {
    fun list(v: List<Long>) = v.joinToString(" ") { "#$it" }
    var t = "Batch #${b.id} · ${mason.monitor.LandingCards.batchSizeText(b)} ${b.project} ${b.state_text.ifEmpty { b.phase }}${if (b.running) " (running)" else ""}: ${list(b.tasks)}"
    if (b.landed.isNotEmpty()) t += ", landed ${list(b.landed)}"
    if (b.parked.isNotEmpty()) t += ", parked ${list(b.parked)}"
    if (b.note.isNotEmpty()) t += ". ${b.note}"
    if (b.eta_text.isNotEmpty()) t += ". ${b.eta_text}"
    return t
}

/** The CI line under a batch: per workflow "pr-gate: 11 jobs · 1 queued · 2 running · 7 passed". */
fun batchCiText(ci: mason.v1.BatchCi): String {
    val parts = ci.workflows.map { w ->
        val total = w.queued + w.running + w.passed + w.failed
        if (w.running + w.passed + w.failed == 0) {
            "${w.workflow}: queued for a runner"
        } else {
            "${w.workflow}: $total jobs · ${w.queued} queued · ${w.running} running · ${w.passed} passed" +
                if (w.failed > 0) " · ${w.failed} failed" else ""
        }
    }
    return "CI: " + (if (parts.isEmpty()) "queued for a runner" else parts.joinToString("; "))
}

fun batchCiFailed(ci: mason.v1.BatchCi): Boolean = ci.workflows.any { it.failed > 0 }

/** The run's address, only if it is http or https. */
fun batchCiUrl(ci: mason.v1.BatchCi): String? =
    ci.url.takeIf { it.startsWith("https://") || it.startsWith("http://") }

/** The text of a window's percentage, worded as the conformance runner words it. */
fun windowPercentText(w: mason.v1.UsageWindow): String = when {
    !w.reported -> "not reported yet"
    w.has_percent -> "${Math.round(w.percent)}%"
    else -> "no percentage reported"
}

fun countText(n: Long): String = when {
    n < 1000 -> n.toString()
    n < 1_000_000 -> String.format("%.1fk", n / 1e3)
    else -> String.format("%.1fM", n / 1e6)
}

fun tokenLineText(l: mason.v1.TokenLine): String {
    val parts = mutableListOf<String>()
    if (l.has_input) parts += "in ${countText(l.input)}"
    if (l.has_output) parts += "out ${countText(l.output)}"
    if (l.has_cache_read) parts += "cache read ${countText(l.cache_read)}"
    if (l.has_cache_write) parts += "cache write ${countText(l.cache_write)}"
    if (l.has_cost) parts += String.format("\$%.2f", l.cost_usd)
    var who = ""
    if (l.account.isNotEmpty()) {
        val bits = mutableListOf(l.account, l.adapter_name, l.model).filter { it.isNotEmpty() }.toMutableList()
        if (l.duration_ms > 0) bits += String.format("%.1f min", l.duration_ms / 60000.0)
        who = " [" + bits.joinToString(", ") + "]"
    }
    return "${l.name}: " + (if (parts.isEmpty()) "nothing reported" else parts.joinToString(", ")) + who + " (${l.age})"
}

/**
 * One provider account: its slots, each window as a bar with its reset, overage and blocked
 * text, spend for an api account, and tokens. Every figure carries its age. A [local] model has no
 * subscription limits: no warning level, age or windows.
 */
@Composable
fun UsageAccount(p: mason.v1.ProviderStatus, local: Boolean = p.location == "local") {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        val budget = if (p.monthly_budget_usd > 0) ", budget \$${p.monthly_budget_usd.toInt()}/month" else ""
        Text(
            "${p.name} (${p.adapter_name}, ${p.billing}): ${p.status}, ${p.sessions_used} of ${p.sessions_limit} sessions",
            style = theme.body(),
            fontWeight = FontWeight.SemiBold,
            modifier = Modifier.testTag("usage:${p.name}"),
        )
        if (!local) {
            Text("warn at ${(p.warn_at * 100).toInt()}%, overage ${p.overage}$budget", style = theme.small(color = theme.muted))
            Text(if (p.has_snapshot) p.age else "nothing reported yet", style = theme.small(color = theme.muted))
        }
        (if (local) emptyList() else p.windows).forEach { w ->
            Column(Modifier.testTag("usage-window:${p.name}:${w.id}")) {
                Text("${w.label}: ${windowPercentText(w)}" + (if (w.reported) ", ${w.state}" else ""), style = theme.body())
                if (w.reported && w.has_percent) {
                    androidx.compose.material3.LinearProgressIndicator(
                        progress = { (w.percent / 100).toFloat().coerceIn(0f, 1f) },
                        color = if (w.state == "blocked") theme.attention else theme.accent,
                    )
                }
                if (w.reported) {
                    Text(if (w.has_reset) mason.monitor.ProviderUsage.resetText(w) else "no reset time reported", style = theme.small(color = theme.muted))
                    if (w.trend.isNotEmpty()) Text(w.trend, style = theme.small(color = theme.muted))
                    Text(w.age, style = theme.small(color = theme.muted))
                }
            }
        }
        p.spend?.let { s ->
            if (s.has_spend) {
                Text(
                    String.format("Spend: \$%.2f today, \$%.2f this week, \$%.2f this month", s.today_usd, s.week_usd, s.month_usd) +
                        (if (s.has_budget) String.format(" of \$%.2f budget", s.budget_usd) else "") + " (${s.age})",
                    style = theme.body(),
                )
                if (s.has_budget && s.budget_usd > 0) {
                    androidx.compose.material3.LinearProgressIndicator(
                        progress = { (s.month_usd / s.budget_usd).toFloat().coerceIn(0f, 1f) },
                        color = theme.accent,
                    )
                }
            } else {
                Text("Spend: nothing reported yet", style = theme.body(color = theme.muted))
            }
        }
        if (p.overage_text.isNotEmpty()) Text(p.overage_text, style = theme.body())
        if (p.blocked_text.isNotEmpty()) Text(p.blocked_text, style = theme.body(color = theme.attention))
        listOf(p.tokens_window, p.tokens_week).forEach { t ->
            if (t != null && (t.by_project.isNotEmpty() || t.by_model.isNotEmpty() || t.top_tasks.isNotEmpty())) {
                Text("Tokens, ${t.period}", style = theme.body(), fontWeight = FontWeight.SemiBold)
                t.by_project.forEach { Text("project " + tokenLineText(it), style = theme.small()) }
                t.by_model.forEach { Text("model " + tokenLineText(it), style = theme.small()) }
                t.top_tasks.forEach { Text("task " + tokenLineText(it), style = theme.small()) }
            }
        }
        Text("Doing: ${p.doing}", style = theme.small(color = theme.muted))
    }
}

@Composable
fun HealthPage(
    model: MonitorModel,
    lateness: () -> LatenessWindow = { UiLateness.recent() },
    backgroundLateness: () -> LatenessWindow = { UiLateness.recentBackground() },
) {
    val theme = LocalTheme.current
    Scrolling(model) {
        Text("Health", style = theme.title())
        Text(if (model.connected) "Connected to masond. Event log at #${model.lastSeq}." else "Not connected.", style = theme.body())
        // Read again whenever the page redraws (the health poll and the event log do that).
        val window = remember(model.health, model.lastSeq) { lateness() }
        Text(window.line(windowMinutes = 10), style = theme.body(), modifier = Modifier.testTag("health:ui-thread"))
        val background = remember(model.health, model.lastSeq) { backgroundLateness() }
        Text(background.backgroundLine(windowMinutes = 10), style = theme.small(), modifier = Modifier.testTag("health:ui-thread-background"))
        model.health?.let { h ->
            Section("Resources") { h.resources.forEach { Text("${it.name} (${it.kind}): ${it.used} of ${it.limit} in use", style = theme.body()) } }
            Text(h.cpuLine, style = theme.body())
            h.policyLine?.let { Text(it, style = theme.body()) }
            Section("Waiting") {
                if (h.waiting.isEmpty()) Text("Nothing is waiting.", style = theme.body(color = theme.muted))
                h.waiting.forEach { Text(it, style = theme.body()) }
            }
        }
        model.introspection?.let { i ->
            if (i.slowViews.isNotEmpty()) {
                Column(Modifier.testTag("health:slow-views")) {
                    Section("Slow views") { i.slowViews.forEach { Text(it, style = theme.small()) } }
                }
            }
            Section("Findings") {
                if (i.findings.isEmpty()) {
                    MascotPicture("all_clear", theme.mascotStatus)
                    Text("Nothing found yet.", style = theme.body(color = theme.muted))
                }
                i.findings.forEach { f ->
                    // The finding's own #id is not a task; only "(proposal #N)" is.
                    Row {
                        Text("#${f.id} [${f.verdict}] ${f.title} ", style = theme.body())
                        LinkedText(model, "(proposal #${f.task}, metric ${f.metric})", theme.body())
                    }
                    if (f.text.isNotEmpty()) Text(f.text, style = theme.body(color = theme.muted))
                }
            }
            Section("Recurring jobs") { i.jobs.forEach { Text("${it.name} (${it.kind}): ${it.runs} run(s). ${it.status}", style = theme.body()) } }
            Section("Digest (last 7 days)") { i.digest.forEach { Text(it, style = theme.body()) } }
            Section("Triage") {
                Text(
                    if (i.triageOn) "On. ${i.triageWaiting} suggestion(s) wait for your review; triage never answers a question." else "Off.",
                    style = theme.body(),
                )
            }
        }
    }
}

/** A mascot picture: decorative, [size] already scaled with the text zoom, never tinted. An id the art lacks draws nothing. */
@Composable
fun MascotPicture(id: String, size: androidx.compose.ui.unit.Dp, modifier: Modifier = Modifier) {
    val bmp = remember(id) { Mascot.illustration(id) } ?: return
    androidx.compose.foundation.Image(bmp, contentDescription = null, modifier = modifier.size(size))
}

/** "Landing now" (in a batch) above "Queued", one S task card per task (#2223). */
@Composable
internal fun LandingItems(model: MonitorModel, items: List<mason.v1.TaskLanding>, batches: List<mason.v1.BatchLine>) {
    val theme = LocalTheme.current
    val g = landingGroups(items)
    if (g.first.isNotEmpty()) {
        Text("Landing now", style = theme.body(color = theme.muted))
        val layout = landingLayout(items, batches)
        layout.groups.forEach { grp ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), modifier = Modifier.testTag("batchheader:${grp.batch}")) {
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                    LinkedText(model, batchHeaderText(grp, withTime = grp.header?.steps.isNullOrEmpty()), theme.body(color = batchSeverityColor(grp.header?.severity ?: "", theme)))
                    grp.header?.let { GithubHeaderLink(it) }
                }
            }
            val hasSteps = !grp.header?.steps.isNullOrEmpty()
            if (hasSteps) {
                grp.header?.let { key(model.landingFrom) { LandingStepStrip(it, model.daemonNow()) } }
                grp.header?.let { mason.monitor.LandingSteps.nothingReported(it) }?.let { Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("batchheader:progress:${grp.batch}")) }
            } else batchStepBar(grp)?.let { StepBar(it, theme) }
            val why = grp.header?.severity_reason.orEmpty()
            // With steps the stuck reason is the first line of the strip.
            if (!hasSteps && why.isNotEmpty() && grp.header?.severity != "ok") {
                Text(why, style = theme.body(color = batchSeverityColor(grp.header?.severity ?: "", theme)))
            }
            grp.members.forEach { i ->
                Box(Modifier.padding(start = theme.spacingLarge)) { LandingTaskCard(model, i, TaskCardSize.S) }
            }
        }
        layout.loose.forEach { i -> LandingTaskCard(model, i, TaskCardSize.S) }
    }
    if (g.second.isNotEmpty()) {
        Text("Queued", style = theme.body(color = theme.muted))
        g.second.forEach { i ->
            Box(Modifier.padding(start = theme.spacingLarge)) { LandingTaskCard(model, i, TaskCardSize.S) }
        }
    }
}

/**
 * "Runs on" for one level (#834): the mode in force and where it came from, the four modes, and
 * "Follow MASON" / "Follow project" to clear the level's own choice. Owner devices that can act
 * only; a one-line confirm, then the pending label until the next view arrives.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun PlacementControl(model: MonitorModel, scope: PlacementScope, stacked: Boolean = false) {
    val theme = LocalTheme.current
    val p = model.placement(scope) ?: return
    val key = when (scope) {
        PlacementScope.Global -> "global"
        is PlacementScope.Project -> "project:${scope.name}"
        is PlacementScope.Task -> "task:${scope.id}"
    }
    val pending = model.placementPendingLabel(scope)
    val canSet = model.canSetPlacement(scope) && pending == null
    if (stacked) {
        Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall), horizontalAlignment = Alignment.Start) {
            FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text("Runs on", style = theme.body(FontWeight.SemiBold))
                Text(placementText(p), style = theme.body(color = theme.muted), modifier = Modifier.testTag("placement:$key:text"))
                if (pending != null) Text(pending, style = theme.small(color = theme.muted), modifier = Modifier.testTag("placement:$key:pending"))
            }
            if (canSet) {
                FlowRow(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                    placementModes.forEach { m ->
                        Pill(m, prominent = m == p.mode, modifier = Modifier.testTag("placement:$key:$m")) { model.askPlacement(scope, m) }
                    }
                    val follow = scope.followLabel
                    if (follow != null && model.canFollow(scope)) {
                        Pill(follow, modifier = Modifier.testTag("placement:$key:default")) { model.askPlacement(scope, "default") }
                    }
                }
            }
        }
    } else Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
            Text("Runs on", style = theme.body(FontWeight.SemiBold))
            Text(placementText(p), style = theme.body(color = theme.muted), modifier = Modifier.testTag("placement:$key:text"))
            if (pending != null) Text(pending, style = theme.small(color = theme.muted), modifier = Modifier.testTag("placement:$key:pending"))
        }
        if (canSet) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                placementModes.forEach { m ->
                    Pill(m, prominent = m == p.mode, modifier = Modifier.testTag("placement:$key:$m")) { model.askPlacement(scope, m) }
                }
                val follow = scope.followLabel
                if (follow != null && model.canFollow(scope)) {
                    Pill(follow, modifier = Modifier.testTag("placement:$key:default")) { model.askPlacement(scope, "default") }
                }
            }
        }
    }
    val ask = model.placementAsk
    if (ask != null && ask.scope == scope) {
        androidx.compose.material3.AlertDialog(
            onDismissRequest = { model.cancelPlacement() },
            text = { Text(ask.confirmText) },
            confirmButton = {
                androidx.compose.material3.Button(onClick = { model.confirmPlacement() }, modifier = Modifier.testTag("placement-confirm")) { Text("Change") }
            },
            dismissButton = {
                androidx.compose.material3.Button(onClick = { model.cancelPlacement() }) { Text("Cancel") }
            },
        )
    }
}

/** The Close window button of the next planned group: owner devices only ([shown]), a one-line confirm, then the pending label. It keeps the group's tests, which Land now skips. */
@Composable
internal fun CloseWindowButton(model: MonitorModel, project: String, tasks: Int, shown: Boolean) {
    if (!shown) return
    val pending = model.closeWindowLabel(project)
    androidx.compose.material3.OutlinedButton(
        onClick = { model.askCloseWindow(project, tasks) },
        enabled = pending == null,
        modifier = Modifier.testTag("closewindow:$project"),
    ) { Text(pending ?: "Close window") }
    val ask = model.closeWindowAsk
    if (ask != null && ask.project == project) {
        androidx.compose.material3.AlertDialog(
            onDismissRequest = { model.cancelCloseWindow() },
            text = { Text(ask.confirmText) },
            confirmButton = {
                androidx.compose.material3.Button(onClick = { model.confirmCloseWindow() }, modifier = Modifier.testTag("closewindow-confirm")) { Text("Close window") }
            },
            dismissButton = {
                androidx.compose.material3.Button(onClick = { model.cancelCloseWindow() }) { Text("Cancel") }
            },
        )
    }
}

/** Tasks in a batch, then tasks still queued (in queue order). */
fun landingGroups(items: List<mason.v1.TaskLanding>): Pair<List<mason.v1.TaskLanding>, List<mason.v1.TaskLanding>> =
    items.filter { it.status == "in_batch" } to items.filter { it.status != "in_batch" }.sortedBy { it.position }

/** One running batch with its tasks (s788). [header] is null when an older daemon sent only the task rows. */
data class LandingBatchGroup(val batch: Long, val header: mason.v1.BatchLine?, val members: List<mason.v1.TaskLanding>)

/** "Landing now": one group per running batch, in batch order, above the landing rows that belong to no batch. */
class LandingLayout(val groups: List<LandingBatchGroup>, val loose: List<mason.v1.TaskLanding>)

fun landingLayout(items: List<mason.v1.TaskLanding>, batches: List<mason.v1.BatchLine>): LandingLayout {
    val landing = items.filter { it.status == "in_batch" }
    val ids = landing.map { it.batch }.filter { it != 0L }.toSortedSet()
    return LandingLayout(
        ids.map { id -> LandingBatchGroup(id, batches.firstOrNull { it.id == id }, landing.filter { it.batch == id }) },
        landing.filter { it.batch == 0L },
    )
}

/**
 * "Batch #494 · 10 tasks · running suites · 17 min (usually ~6 min)", or with the suites in flight
 * "Batch #1010 · 6 tasks · running suites · cargo-workspace on GitHub · step 4 of 7 (cargo test) · 19 min".
 */
fun batchHeaderText(g: LandingBatchGroup, withTime: Boolean = true): String {
    val parts = mutableListOf("Batch #${g.batch}")
    parts += mason.monitor.LandingCards.batchSizeText(g.header, g.members.size)
    val b = g.header ?: return parts.joinToString(" · ")
    if (b.suites.isEmpty() || b.phase_words.isEmpty()) {
        parts += b.state_text.ifEmpty { b.phase }
    } else {
        parts += b.phase_words
        b.suites.forEach { s ->
            parts += "${s.name} on ${s.place}"
            if (s.activity.isNotEmpty()) parts += s.activity
            val tests = batchSuiteCount(s)
            if (tests.isNotEmpty()) parts += tests
        }
    }
    // With steps the time in step is a line of the strip (#2661).
    if (withTime) parts += mason.monitor.LandingSteps.phaseTiming(b)
    return parts.joinToString(" · ")
}

/** "1,212 of ~3,635 tests", "1,212 tests", or nothing before the first test is counted. */
fun batchSuiteCount(s: mason.v1.BatchSuiteProgress): String {
    // The daemon writes its numbers with commas whatever the locale; so do the clients.
    fun grouped(n: Long) = n.toString().reversed().chunked(3).joinToString(",").reversed()
    if (s.done == 0L) return ""
    if (s.total == 0L) return "${grouped(s.done)} tests"
    return "${grouped(s.done)} of ${if (s.total_expected) "~" else ""}${grouped(s.total)} tests"
}

private val stepOf = Regex("^step (\\d+) of (\\d+)")
private val cratesOf = Regex(", (\\d+) of (\\d+) crates")

/**
 * How far a suite's "step K of N (name)" activity has got, 0..1: the steps before K are done, and
 * "A of B crates" says how much of step K is. Null for any other activity ("running").
 */
fun batchStepFraction(activity: String): Double? {
    val m = stepOf.find(activity) ?: return null
    val k = m.groupValues[1].toDouble()
    val n = m.groupValues[2].toDouble()
    if (n <= 0.0 || k < 1.0 || k > n) return null
    val u = cratesOf.find(activity)
    val inner = if (u != null && u.groupValues[2].toDouble() > 0.0) {
        minOf(u.groupValues[1].toDouble() / u.groupValues[2].toDouble(), 1.0)
    } else 0.0
    return (k - 1 + inner) / n
}

/** The step bar of a batch's first suite that reports a step; null when none does. */
fun batchStepBar(g: LandingBatchGroup): Double? =
    g.header?.suites?.firstNotNullOfOrNull { batchStepFraction(it.activity) }

/** A thin bar filled to [fraction]. */
@Composable
internal fun StepBar(fraction: Double, theme: Theme) {
    Box(
        Modifier.fillMaxWidth().height(3.dp).background(theme.muted.copy(alpha = 0.25f)).testTag("suitestepbar"),
    ) {
        Box(Modifier.fillMaxWidth(fraction.toFloat().coerceIn(0f, 1f)).height(3.dp).background(theme.text))
    }
}

/** Stuck is the attention colour, a warning the slow (amber) one, else the normal text. */
fun batchSeverityColor(severity: String, theme: Theme) = when (severity) {
    "stuck" -> theme.attention
    "warn" -> theme.slow
    else -> theme.text
}

/** "▰▰▱▱" for phase 2 of 4. */
fun phaseBar(index: Int, total: Int): String {
    val n = index.coerceIn(0, total)
    return "▰".repeat(n) + "▱".repeat(total - n)
}

fun landingItemText(i: mason.v1.TaskLanding): String {
    // Under a batch header the row is only the task and its own standing (a daemon of protocol 2).
    if (i.status == "in_batch" && i.standing.isNotEmpty()) return "${i.key} ${i.title}: ${i.standing}"
    if (i.status == "in_batch") {
        var t = "${i.key} ${i.title}: batch #${i.batch}, ${i.phase}, phase ${i.phase_index} of ${i.phase_total} ${phaseBar(i.phase_index, i.phase_total)}"
        if (i.ci_state.isNotEmpty()) t += ", CI ${i.ci_state}"
        return t + ", ${i.phase_ms / 60000} min"
    }
    return "${i.key} ${i.title}: queued #${i.position}, ${i.why}"
}

/**
 * Settings (s430): proposal policy, notification routes with a Test button, schedules with Run now,
 * and the tracker. Every control sends one small change to the daemon, which writes it to the file
 * and applies it without a restart. A secret is never shown or typed here.
 */
@Composable
fun SettingsPage(model: MonitorModel) {
    val theme = LocalTheme.current
    Scrolling(model) {
        Text("Settings", style = theme.title())
        // Always drawn, so a save clearing and then setting the notice never moves what is below.
        Text(model.settingsNotice ?: " ", style = theme.body(color = theme.muted), modifier = Modifier.heightIn(min = 20.dp).testTag("settings:notice"))
        if (model.canHandOff) Section("Agent sessions") { AgentSessionsBody(model) }
        Section("Pipeline review") {
            val r = model.reviewSettings
            if (r == null) Text("Loading the pipeline review.", style = theme.body(color = theme.muted))
            else ReviewSectionBody(model, r, { model.changeReviewSetting(it) }, { model.runReview() })
        }
        val s = model.settings
        if (s == null) {
            Text("Loading the project's settings.", style = theme.body(color = theme.muted))
        } else {
            Section("Proposal policy (${s.project})") {
                SettingsSnapshot.DISPOSITION_KEYS.forEach { k ->
                    SettingChoice(k, "settings:$k", s.dispositions[k] ?: "proposed") { model.changeProjectSetting(SettingsPayload.disposition(k, it)) }
                }
                Text("Introspection findings, by severity and cost", style = theme.small(color = theme.muted))
                SettingsSnapshot.INTROSPECTION_KEYS.forEach { k ->
                    SettingChoice(k, "settings:introspection:$k", s.introspection[k] ?: "proposed") { model.changeProjectSetting(SettingsPayload.introspection(k, it)) }
                }
                NumberEntry(s.perTask, 1..50, "settings:per_task", before = "At most", after = "per task", answers = model.settingsAnswers) { model.changeProjectSetting(SettingsPayload.cap("per_task", it)) }
                NumberEntry(s.perDay, 1..500, "settings:per_day", before = "At most", after = "per day", answers = model.settingsAnswers) { model.changeProjectSetting(SettingsPayload.cap("per_day", it)) }
            }
            Section("Recurring jobs") {
                if (s.schedules.isEmpty()) Text("None. Add one to the project file.", style = theme.body(color = theme.muted))
                s.schedules.forEach { j -> ScheduleRow(model, j) }
            }
            Section("Issue tracker") {
                val t = s.tracker
                if (t == null) {
                    Text("No tracker is configured for this project.", style = theme.body(color = theme.muted))
                } else {
                    NumberEntry(t.intervalS, 5..3600, "settings:tracker:interval_s", before = "Look every", unit = " s", step = 5, answers = model.settingsAnswers) { model.changeProjectSetting(SettingsPayload.tracker("interval_s", it)) }
                    SettingChoice("import as", "settings:tracker:import_as", t.importAs) { model.changeProjectSetting(SettingsPayload.tracker("import_as", it)) }
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        androidx.compose.material3.Checkbox(
                            checked = t.requireLabel,
                            onCheckedChange = { model.changeProjectSetting(SettingsPayload.tracker("require_label", it)) },
                            modifier = Modifier.testTag("settings:tracker:require_label"),
                        )
                        Text("Only issues with the label \"${t.label}\"", style = theme.body())
                    }
                    if (t.token.isNotEmpty()) Text("Token: ${t.token}", style = theme.small(color = theme.muted))
                }
            }
        }
        if (s != null) {
            Section("Where runs go") {
                val r = model.remoteSettings
                if (r == null) Text("Loading where runs go.", style = theme.body(color = theme.muted))
                else RemotePlacementBody(r, s.project, { model.changeGlobalMode(it) }, { model.changeProjectMode(it) })
            }
            Section("Work in progress") { InFlightBody(model, s.inFlight) }
            Section("Test groups") { TestGroupsBody(model, s) }
        }
        Section("Approvals") {
            LaunchedEffect(model) { model.refreshStandingApprovals() }
            val now = rememberDaemonNow(model)
            model.standingNotice?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("settings:approvals:notice")) }
            if (model.standingApprovals.isEmpty()) {
                Text("No standing approval is on: changes to MASON's own rules ask you each time.", style = theme.body(color = theme.muted), modifier = Modifier.testTag("settings:approvals:none"))
            }
            model.standingApprovals.forEach { g -> StandingRow(model, g, now) }
        }
        model.notifySettings?.let { n ->
            Section("Notifications") {
                n.routes.forEach { r ->
                    Text(r.condition, style = theme.body())
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                        n.channels.forEach { ch ->
                            androidx.compose.material3.Checkbox(
                                checked = n.sends(r.condition, ch),
                                onCheckedChange = { on -> model.changeNotifySetting(SettingsPayload.route(r.condition, ch, if (on) "0" else null)) },
                                modifier = Modifier.testTag("settings:route:${r.condition}:$ch"),
                            )
                            Text(ch, style = theme.small())
                        }
                    }
                }
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                    n.channels.filter { it != "monitor" }.forEach { ch ->
                        androidx.compose.material3.TextButton(onClick = { model.testNotification(ch) }, modifier = Modifier.testTag("settings:test:$ch")) { Text("Test $ch") }
                    }
                }
            }
        }
        DevicesSection(model)
    }
}

/**
 * The body of the "Pipeline review" section (s1093): on or off, the time, how often, the last run
 * with its proposals, the next run and Run now.
 */
@Composable
internal fun ReviewSectionBody(model: MonitorModel, review: ReviewSettings, change: (String) -> Unit, runNow: () -> Unit) {
    val theme = LocalTheme.current
    Row(verticalAlignment = Alignment.CenterVertically) {
        androidx.compose.material3.Checkbox(
            checked = review.enabled,
            onCheckedChange = { change(SettingsPayload.reviewEnabled(it)) },
            modifier = Modifier.testTag("settings:review:enabled"),
        )
        Text("Review the pipeline", style = theme.body())
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Text("At ${review.at}", style = theme.body())
        listOf(
            Triple("hour:less", "-1 h", review.atMoved(hours = -1)),
            Triple("hour:more", "+1 h", review.atMoved(hours = 1)),
            Triple("minute:less", "-5 min", review.atMoved(minutes = -5)),
            Triple("minute:more", "+5 min", review.atMoved(minutes = 5)),
        ).forEach { (tag, label, at) ->
            androidx.compose.material3.TextButton(
                onClick = { change(SettingsPayload.reviewAt(at)) }, enabled = review.enabled,
                modifier = Modifier.testTag("settings:review:$tag"),
            ) { Text(label) }
        }
    }
    NumberEntry(review.everyDays, 1..30, "settings:review:every", before = "Every", after = if (review.everyDays == 1) "day" else "days", enabled = review.enabled, answers = model.settingsAnswers) { change(SettingsPayload.reviewEvery(it)) }
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        ReviewSettings.PRESETS.forEach { (name, days) ->
            androidx.compose.material3.TextButton(
                onClick = { change(SettingsPayload.reviewEvery(days)) }, enabled = review.enabled && review.everyDays != days,
                modifier = Modifier.testTag("settings:review:${name.lowercase()}"),
            ) { Text(name) }
        }
    }
    review.problem?.let { Text(it, style = theme.small(color = theme.muted)) }
    val last = review.lastTask
    if (last == null) {
        Text("Last run: none yet", style = theme.body(color = theme.muted))
    } else {
        LinkedText(model, "Last run: ${review.lastAt.orEmpty()} (#$last)", theme.body())
        LinkedText(model, review.filedText, theme.body())
        Text(review.lastSummary, style = theme.small(color = theme.muted))
    }
    LinkedText(model, review.nextText, theme.body())
    androidx.compose.material3.TextButton(
        onClick = runNow, enabled = review.runningTask == null && review.project.isNotEmpty(),
        modifier = Modifier.testTag("settings:review:run"),
    ) { Text("Run now") }
    Text(ReviewSettings.EXPLANATION, style = theme.small(color = theme.muted))
}

/** The body of the "Where runs go" section (#891): the global mode and the project's. */
@Composable
internal fun RemotePlacementBody(remote: RemoteSettings, project: String, pickGlobal: (String) -> Unit, pickProject: (String) -> Unit) {
    val theme = LocalTheme.current
    SettingChoice("All of MASON", "settings:remote:global", remote.mode, options = RemoteSettings.MODES, onPick = pickGlobal)
    remote.problem?.let { Text(it, style = theme.small(color = theme.muted)) }
    remote.changedText?.let { Text(it, style = theme.small(color = theme.muted)) }
    remote.project(project)?.let { p ->
        SettingChoice(project, "settings:remote:project", p.mode, options = RemoteSettings.MODES, onPick = pickProject)
        Text(p.sourceText, style = theme.small(color = theme.muted))
        if (p.runsOn.isNotEmpty()) Text("GitHub runner: ${p.runsOn}", style = theme.small(color = theme.muted))
    }
    Text(RemoteSettings.EXPLANATION, style = theme.small(color = theme.muted))
}

@Composable
internal fun SettingChoice(
    title: String, tag: String, value: String,
    options: List<String> = SettingsSnapshot.DISPOSITIONS, enabled: Boolean = true, onPick: (String) -> Unit,
) {
    val theme = LocalTheme.current
    val pick = onPick
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Text(title, style = theme.body())
        options.forEach { o ->
            androidx.compose.material3.TextButton(onClick = { if (o != value) pick(o) }, enabled = enabled, modifier = Modifier.testTag("$tag:$o")) {
                Text(if (o == value) "[$o]" else o, style = theme.body())
            }
        }
    }
}

/** Work in progress (#2839): the project's in-flight cap and what it counts. */
@Composable
internal fun InFlightBody(model: MonitorModel, f: SettingsSnapshot.InFlight?) {
    val theme = LocalTheme.current
    if (f == null) {
        Text("This daemon does not report the in-flight cap.", style = theme.body(color = theme.muted))
        return
    }
    val n = f.cap ?: 20
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        androidx.compose.material3.Switch(
            checked = f.cap == null,
            onCheckedChange = { none -> model.changeProjectSetting(SettingsPayload.inFlightCap(if (none) null else (if (f.takingSlots > 0) f.takingSlots else 20).coerceIn(1, 200))) },
            modifier = Modifier.testTag("settings:in-flight:none"),
        )
        Text("No cap", style = theme.body())
    }
    if (f.cap != null) {
        NumberEntry(n, 1..200, "settings:in-flight:cap", before = "At most", after = "tasks in flight", answers = model.settingsAnswers) { model.changeProjectSetting(SettingsPayload.inFlightCap(it)) }
    }
    Text(f.line, style = theme.body(color = theme.muted), modifier = Modifier.testTag("settings:in-flight:line"))
}

@Composable
private fun ScheduleRow(model: MonitorModel, job: SettingsSnapshot.Schedule) {
    val theme = LocalTheme.current
    var every by remember(job.every) { mutableStateOf(job.every) }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Text("${job.name} (${job.kind}) every", style = theme.body())
        androidx.compose.foundation.text.BasicTextField(
            value = every,
            onValueChange = { every = it },
            singleLine = true,
            textStyle = theme.body(),
            keyboardActions = androidx.compose.foundation.text.KeyboardActions(onDone = { model.changeProjectSetting(SettingsPayload.schedule(job.name, every)) }),
            keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(imeAction = androidx.compose.ui.text.input.ImeAction.Done),
            modifier = Modifier.width(90.dp).testTag("settings:every:${job.name}"),
        )
        val running = model.pendingLabelForPath("/schedules/run")
        androidx.compose.material3.TextButton(enabled = running == null, onClick = { model.runSchedule(job.name) }, modifier = Modifier.testTag("settings:run:${job.name}")) { Text(running ?: "Run now") }
    }
}

/**
 * A detail page for one section of home (`mason://section/<name>`): only that section, with
 * room for a task's progress, step, why it waits, time in state and model on one wide row.
 * The rows are the sidebar's, so they come in its order.
 */
@Composable
fun SectionPage(model: MonitorModel, name: String) {
    val theme = LocalTheme.current
    LandingPages.route(name)?.let { LandingDetailPage(model, it); return }
    if (name == "intake") { IntakePage(model); return }
    Scrolling(model) {
        when (name) {
            "needs_attention" -> NeedsYouList(model)
            "failed" -> FailedList(model)
            "cpu" -> CpuSection(model)
            "disk" -> DiskSection(model)
            "compilation" -> {
                val c = model.home?.compilation
                if (c != null) CompilationSection(model, c)
                else if (model.home == null) Section(SectionPages.title(name)) { ViewLoading(model, AwaitedView.Home, SectionPages.title(name)) }
                else Section(SectionPages.title(name)) { Text("Nothing is compiling.", style = theme.body(color = theme.muted)) }
            }
            else -> if (name.startsWith("landing-")) {
                Section("Landing") { Text("This page is not built yet.", style = theme.body(color = theme.muted)) }
            } else StageRows(model, name)
        }
    }
}

/** The questions of the Needs you tasks, one block each: the task link, then its decision card or approval inline. */
@Composable
fun NeedsYouQuestions(model: MonitorModel, items: List<AttentionItem>) {
    val theme = LocalTheme.current
    items.forEach { a ->
        val t = a.task ?: return@forEach
        Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("needs-you:${t.id}")) {
            Link("${t.project} ${t.key}: ${t.title}", theme.body(FontWeight.SemiBold)) { model.go(Page.Task(t.id)) }
            model.waitingOnOwner(t.id)?.let {
                Text(OwnerStepsRules.waitingLine(it), style = theme.small(color = theme.attention), modifier = Modifier.testTag("needs-you:${t.id}:waiting"))
            }
            a.card?.let { DecisionCardView(model, t.id, it) }
            a.approval?.let { ApprovalView(model, t.id, it, t.project) }
            a.owner_action?.let { OwnerActionNeedView(model, t.id, it) }
        }
    }
}

/** An owner-action task under Needs you: how far it is, the next open step and a button to its checklist. */
@Composable
fun OwnerActionNeedView(model: MonitorModel, id: Long, n: OwnerActionNeed) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("needs-you:owner-action:$id")) {
        Text("Steps only you can do: ${n.done} of ${n.total} done", style = theme.body(FontWeight.SemiBold), modifier = Modifier.testTag("needs-you:progress:$id"))
        if (n.name.isNotEmpty()) {
            val how = if (n.how.isEmpty()) "" else ": ${n.how}"
            Text("Next: ${n.name} (${n.kind})$how", style = theme.body(color = theme.muted), modifier = Modifier.testTag("needs-you:next:$id"))
        }
        androidx.compose.material3.Button(onClick = { model.go(Page.Task(id)) }, modifier = Modifier.testTag("needs-you:open-checklist:$id")) { Text("Open checklist") }
    }
}

/** The Needs you page: the questions as a plain vertical list in attention order, no tiles and no size controls. */
@Composable
fun NeedsYouList(model: MonitorModel) {
    val theme = LocalTheme.current
    val items = model.home?.attention.orEmpty()
    Section(SectionPages.title("needs_attention"), "needs_attention") {
        model.sectionCountText("needs_attention")?.let {
            Text(it, style = theme.body(color = theme.muted), modifier = Modifier.testTag("section-count:needs_attention"))
        }
        if (model.home == null) ViewLoading(model, AwaitedView.Home, SectionPages.title("needs_attention"))
        else if (items.isEmpty()) Text("Nothing here.", style = theme.body(color = theme.muted))
        Column(verticalArrangement = Arrangement.spacedBy(theme.spacingLarge)) { NeedsYouQuestions(model, items) }
    }
}

/**
 * The task cards of a stage page (task #2222, as the Swift #2219): a grid of shared [TaskCard]s at the page's
 * size with a 12 dp gap, sized with '-' and '+' at the top right (one size per page, default M). The page-wide
 * buttons stay above the grid; Skip testing, Land now and Approve sit in each card's accessory slot.
 */
@Composable
private fun StageRows(model: MonitorModel, name: String) {
    val theme = LocalTheme.current
    val rows = model.sectionRows(name)
    val view = TaskCardGrid.sectionView(name)
    Section(SectionPages.title(name), name, trailing = {
        TaskCardSizeControls(model, view, idPrefix = "cards:$name", fallback = TaskCardGrid.SECTION_DEFAULT, autoDefault = true)
    }) {
        if (name == "testing" && rows.isNotEmpty()) {
            Pill(model.skipAllLabel(rows) ?: "Skip testing for all", modifier = Modifier.testTag("testing:skip-all"),
                enabled = model.skipDisabledReason == null && !model.anySkipPending(rows)) { model.skipAllTests(rows) }
            (model.skipDisabledReason ?: model.skipNotice ?: model.lastResult)?.let {
                Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("testing:skip-notice"))
            }
        }
        if (name == "landing" && rows.isNotEmpty()) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                rows.map { it.project }.distinct().sorted().forEach { ExpressButton(model, it) }
            }
            (model.landDisabledReason ?: model.landNotice ?: model.lastResult)?.let {
                Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("landing:land-notice"))
            }
        }
        model.sectionCountText(name)?.let { Text(it, style = theme.body(color = theme.muted), modifier = Modifier.testTag("section-count:$name")) }
        if (model.sidebar == null) ViewLoading(model, AwaitedView.Sidebar, SectionPages.title(name))
        else if (rows.isEmpty()) Text("Nothing here.", style = theme.body(color = theme.muted))
        StageCardGrid(rows, model, view, TaskCardGrid.SECTION_DEFAULT) { r, size -> StageCard(model, name, r, size) }
    }
    TestingPauseHost(model)
}

/** Task #2990: the visible height of the main pane in dp, for the card lists that size themselves (0 when unknown). */
internal val LocalCardPageHeight = compositionLocalOf { 0.0 }

/** What a card grid showed last, to tell a change that moves cards from a new picture. */
private class CardGridTrack {
    private var epoch: Any? = null
    /** Null while the grid was empty: there were no places to keep. */
    private var shape: Any? = null
    private var places: Map<Long, Int> = emptyMap()

    /** [same]: the cards may move and fade from the last picture. */
    class Step(val same: Boolean, val moved: Int, val fresh: Set<Long>)

    fun step(epoch: Any, shape: Any?, ids: List<Long>): Step {
        val same = epoch == this.epoch && (this.shape == null || shape == this.shape)
        val now = ids.withIndex().associate { it.value to it.index }
        val step = Step(
            same,
            moved = now.count { (id, at) -> places[id].let { it != null && it != at } },
            fresh = if (same) now.keys - places.keys else emptySet(),
        )
        this.epoch = epoch
        this.shape = shape
        places = now
        return step
    }

    fun forget() {
        epoch = null
    }
}

/**
 * One card of a grid: it slides to a new place and fades in when it is [fresh]. One node per card, so
 * that a card keeps its state when it changes row.
 */
@Composable
private fun CardSlot(fresh: Boolean, slide: Boolean, moved: Int, card: @Composable () -> Unit) {
    val motion = LocalMotion.current
    val alpha = remember { Animatable(if (fresh && motion.normal > 0) 0f else 1f) }
    LaunchedEffect(alpha) { if (alpha.value < 1f) alpha.animateTo(1f, motion.normalSpec()) }
    Box(
        Modifier.animatePlacement(slide) { motion.moveSpec(moved) }
            // Without a layer of its own size, which would cut off the badge.
            .graphicsLayer { this.alpha = alpha.value; compositingStrategy = CompositingStrategy.ModulateAlpha },
    ) { card() }
}

/**
 * Rows of [TaskCardGrid.columns] cards, a 12 dp gap both ways, from the top left. The size is the view's fixed
 * size, or when it is on Auto (the default) the one [TaskCardGrid.autoSize] picks from this width, the page's
 * height (an equal share of it among [share] lists, less Home's fixed sections, when [minRows] > 1) and the count.
 *
 * With motion on, cards slide to their new places and new cards fade in (decision 3712). A new width or card
 * size, another project and the first view after a reconnect are placed at once.
 */
@Composable
internal fun StageCardGrid(
    rows: List<TaskRow>, model: MonitorModel, view: String, fallback: TaskCardSize,
    share: Int = 1, minRows: Int = 1, card: @Composable (TaskRow, TaskCardSize) -> Unit,
) {
    val gap = TaskCardGrid.GAP.dp
    val theme = LocalTheme.current
    val motion = LocalMotion.current
    val pageHeight = LocalCardPageHeight.current
    val hold = remember(view) { TaskCardAutoHold() }
    val track = remember(view) { CardGridTrack() }
    val home = view.startsWith("home.")
    val epoch = listOf(model.project, if (home) model.homeFrom else model.sidebarFrom)
    // With no view yet there is nothing to move from.
    if (if (home) model.home == null else model.sidebar == null) track.forget()
    if (rows.isEmpty()) {
        remember(track, epoch) { track.step(epoch, null, emptyList()) }
        return
    }
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val width = maxWidth.value.toDouble()
        val size = if (model.taskCardIsAuto(view, autoDefault = true)) {
            val room = if (minRows > 1 || share > 1) max(0.0, pageHeight - TaskCardGrid.HOME_FIXED_RESERVE) / max(1, share) else pageHeight
            hold.update(TaskCardGrid.autoSize(rows.size, width, room, minRows, theme.scale), rows.size).also { model.reportTaskCardAutoSize(view, it) }
        } else model.taskCardSize(view, fallback = fallback)
        val cols = TaskCardGrid.columns(width, size, theme.scale)
        val shape = listOf(width, size, theme.scale)
        val ids = rows.map { it.id }
        val step = remember(track, epoch, shape, ids) { track.step(epoch, shape, ids) }
        val slide = step.same && motion.move(step.moved) > 0
        // One layout for all the cards, not a Row per line: a card that changes line stays the same node.
        Layout(content = {
            rows.forEach { r -> key(r.id) { CardSlot(r.id in step.fresh, slide, step.moved) { card(r, size) } } }
        }) { cards, constraints ->
            // Measured and placed as a Column of Rows: top aligned, each line as tall as its tallest card.
            val space = gap.roundToPx()
            fun left(max: Int, used: Int) = if (max == Constraints.Infinity) max else (max - used).coerceAtLeast(0)
            var y = 0
            var widest = 0
            val places = mutableListOf<Pair<Placeable, IntOffset>>()
            cards.chunked(cols).forEachIndexed { i, line ->
                if (i > 0) y += space
                var x = 0
                var tallest = 0
                line.forEachIndexed { j, c ->
                    if (j > 0) x += space
                    val p = c.measure(Constraints(maxWidth = left(constraints.maxWidth, x), maxHeight = left(constraints.maxHeight, y)))
                    places += p to IntOffset(x, y)
                    x += p.width
                    tallest = max(tallest, p.height)
                }
                widest = max(widest, x)
                y += tallest
            }
            layout(constraints.constrainWidth(widest), constraints.constrainHeight(y)) {
                places.forEach { (p, at) -> p.placeRelative(at) }
            }
        }
    }
}

/**
 * One card of a stage page; the page's per-card controls in its accessory slot. Approve is always the
 * accessory's pill (with its pending state) and never the card's own line, so it shows at every size and once.
 */
@Composable
private fun StageCard(model: MonitorModel, name: String, r: TaskRow, size: TaskCardSize) {
    val content = TaskCardContent.of(r, canAct = false)
    Box(Modifier.testTag("stage-row:$name:${r.id}")) {
        TaskCard(content, size, model = model, open = { model.go(Page.Task(it)) }, accessory = stageCardAccessory(model, name, r))
    }
}

/** The per-card controls of a page: Skip testing on Testing, Land now on Landing, Approve on Proposed; null when none. */
internal fun stageCardAccessory(model: MonitorModel, name: String, r: TaskRow): (@Composable () -> Unit)? {
    val approve = name == "proposed" && model.canAct && "approve" in r.allowed_actions
    val skip = name == "testing" && model.canAct && "skip_test" in r.allowed_actions
    if (!skip && !approve) return null
    return {
        val theme = LocalTheme.current
        Column(verticalArrangement = Arrangement.spacedBy(2.dp), modifier = Modifier.padding(top = 2.dp)) {
            if (skip) {
                PendingPill(model, r.id, "skip_test", "Skip testing", modifier = Modifier.testTag("testing:skip:${r.id}")) { model.skipTest(r.id, r.step) }
                model.actionError(r.id)?.let { Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("testing:skip-error:${r.id}")) }
            }
            if (approve) {
                PendingPill(model, r.id, "approve", "Approve", prominent = true, modifier = Modifier.testTag("row:${r.id}:approve")) { model.approve(r.id, MonitorModel.DEFAULT_APPROVAL_PRIORITY) }
            }
        }
    }
}

/** The cause of a wait as a small badge on a task row (s527). */
@Composable
internal fun WaitBadge(cause: String) {
    val theme = LocalTheme.current
    Text(
        QueueWait.badge(cause),
        style = theme.small(color = theme.attention),
        modifier = Modifier.background(theme.attention.copy(alpha = 0.15f), RoundedCornerShape(50)).padding(horizontal = 6.dp)
            .testTag("wait:badge"),
    )
}

/** The lines of the queue-held banner: the summary, then the lease holding the queue (s527). */
internal fun queueHoldLines(h: mason.v1.QueueHold, now: Long): List<String> =
    listOfNotNull(h.summary, h.party?.takeIf { it.lease }?.let { QueueWait.lease(it, now) })

/** One line at the top of home when most waiting work is held by one request, gate or red test. */
@Composable
internal fun QueueHoldBanner(model: MonitorModel, h: mason.v1.QueueHold) {
    val theme = LocalTheme.current
    Column(
        verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
        modifier = Modifier.fillMaxWidth().background(theme.attention.copy(alpha = 0.12f), RoundedCornerShape(6.dp))
            .padding(theme.spacing).testTag("home:queue-hold"),
    ) {
        val lines = queueHoldLines(h, model.daemonNow())
        LinkedText(model, lines.first(), theme.body(FontWeight.SemiBold, color = theme.attention))
        lines.drop(1).forEach { LinkedText(model, it, theme.small(color = theme.muted), Modifier.testTag("home:queue-hold:lease")) }
        if (h.kind == "red") h.tasks.take(8).forEach { t -> Link("#$t") { model.go(Page.Task(t)) } }
    }
}


/** One row of a test step's phase timeline: "run 5  cargo-workspace  run 45:50 on 1 of 8 runners" (#1587). */
fun stepPhaseText(p: StepPhase): String {
    val s = if (p.end_ms >= p.start_ms) (p.end_ms - p.start_ms) / 1000 else 0
    val span = if (s >= 3600) "%d:%02d:%02d".format(s / 3600, s / 60 % 60, s % 60) else "%d:%02d".format(s / 60, s % 60)
    val what = if (p.phase == "wait") "waited" else p.phase
    val on = if (p.wanted > 0) " on ${p.granted} of ${p.wanted} runners" else ""
    return "run ${p.run}  ${p.suite}  $what $span$on"
}
