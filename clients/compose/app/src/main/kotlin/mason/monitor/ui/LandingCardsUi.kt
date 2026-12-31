// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.TooltipArea
import androidx.compose.foundation.focusable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.layoutId
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.role
import androidx.compose.ui.text.style.TextDecoration
import mason.monitor.*
import mason.v1.BatchLine
import mason.v1.FlakyTests
import mason.v1.ProjectLanding
import mason.v1.TaskLanding

/** The Landing page (#1570): one card per project with something going on, then the idle projects on one line. */
@Composable
internal fun LandingCardRow(model: MonitorModel, cards: List<ProjectLanding>) {
    val theme = LocalTheme.current
    val layout = remember(cards) { LandingCards.layout(cards) }
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Row(
            Modifier.horizontalScroll(rememberScrollState()).testTag("landing:cards"),
            horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge),
            verticalAlignment = Alignment.Top,
        ) {
            // Another project or connection is another list of cards: nothing in them moves or fades (#3772).
            key(model.project, model.landingFrom) {
                layout.cards.forEach { card -> key(card.project) { LandingCard(model, card) } }
            }
        }
        LandingCards.idleLine(layout.waiting)?.let {
            Text(it, style = theme.body(color = theme.muted), modifier = Modifier.testTag("landing:waiting"))
        }
    }
}

/** One project: its problems (a line each), running batches, the next planned batches, history and debts. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun LandingCard(model: MonitorModel, c: ProjectLanding) {
    val theme = LocalTheme.current
    val density = LocalDensity.current
    val width = model.cardWidth(c.project)
    val requester = remember { BringIntoViewRequester() }
    var placed by remember { mutableStateOf(false) }
    val focused = model.landingFocus == c.project
    LaunchedEffect(focused, placed) {
        if (focused && placed) {
            requester.bringIntoView()
            model.consumeLandingFocus(c.project)
        }
    }
    fun drag(left: Boolean) = { px: Float -> model.setCardWidth(c.project, LandingCards.dragged(model.cardWidth(c.project), px / density.density.toDouble(), left)) }
    fun openQueue() = model.go(LandingCards.queueRoute(c.project))
    Row(Modifier.width(width.dp).height(IntrinsicSize.Min).testTag("landing:card:${c.project}")) {
        DragEdge(left = true, onDelta = drag(true), tag = "landing:edge-left:${c.project}")
        Column(
            Modifier.weight(1f).background(theme.surface, RoundedCornerShape(theme.radius)).padding(theme.spacingLarge),
            verticalArrangement = Arrangement.spacedBy(theme.spacing),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                // The queue page holds the settings and every problem in full, waiting tasks or not.
                Box(Modifier.weight(1f)) {
                    OpensPage("", "${c.project}, open queue", "Open queue", ::openQueue,
                        Modifier.testTag("landing:title:${c.project}")) {
                        Text(c.project, style = theme.title(), modifier = Modifier.bringIntoViewRequester(requester)
                            .onGloballyPositioned { placed = true })
                    }
                }
                ExpressButton(model, c.project)
            }
            LandingCards.problems(c).forEach { p ->
                ProblemText(model, c.project, p, oneLine = true, flaky = c.develop_flaky)
                if (p.kind == LandingCards.ProblemKind.Freeze) {
                    c.freezes.getOrNull(p.key.substringAfter(':').toInt())?.takeIf { it.fix_task > 0 }?.let { f ->
                        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                            if (LandingCards.canApproveFix(f)) {
                                TextButton(onClick = { model.approve(f.fix_task) }, modifier = Modifier.testTag("landing:fix-approve:${f.project}")) { Text("Approve") }
                            }
                            TextButton(onClick = { model.go(Page.Task(f.fix_task)) }, modifier = Modifier.testTag("landing:fix-open:${f.project}")) { Text("Open") }
                        }
                    }
                }
            }
            TestingPausedPill(model, c.project)
            LandingBatches(model, c)
            PlannedCards(c, ::openQueue)
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge)) {
                Link("History", theme.small(), Modifier.testTag("landing:history:${c.project}")) { model.go(LandingCards.historyRoute(c.project)) }
                LandingCards.debtsLink(c)?.let {
                    Text(it, style = theme.small(color = theme.attention).copy(textDecoration = TextDecoration.Underline),
                        modifier = Modifier.testTag("landing:debts:${c.project}").pointingHand()
                            .clickable { model.go(LandingCards.debtRoute(c.project)) })
                }
            }
        }
        DragEdge(left = false, onDelta = drag(false), tag = "landing:edge-right:${c.project}", grip = "landing:grip:${c.project}")
    }
}

/**
 * The running batches of a project card. A new one fades in, one that ends collapses (#3772), and one whose
 * place changed slides there.
 */
@Composable
private fun LandingBatches(model: MonitorModel, c: ProjectLanding) {
    val theme = LocalTheme.current
    val motion = LocalMotion.current
    val holder = remember { ShownRows<BatchLine>() }
    val live = LandingCards.liveBatches(c)
    val rows = holder.update(live.map { it.id.toString() to it }, Unit, motion.normal > 0)
    val order = rows.map { it.key }
    val last = remember { arrayOf(order) }
    val reordered = remember(order) { (last[0] != order && last[0].toSet() == order.toSet()).also { last[0] = order } }
    if (rows.isNotEmpty()) Column {
        rows.forEachIndexed { i, row ->
            key(row.key) {
                val state = remember(holder.generation) { MutableTransitionState(!row.entering) }
                state.targetState = !row.leaving
                AnimatedVisibility(
                    state,
                    modifier = Modifier.animatePlacement(reordered && motion.move(order.size) > 0) { motion.moveSpec(order.size) },
                    enter = fadeIn(motion.normalSpec()),
                    exit = shrinkVertically(motion.normalSpec()) + fadeOut(motion.normalSpec()),
                ) {
                    val batch = row.value
                    // The first batch's tag carries no batch number.
                    val suffix = if (batch.id == live.firstOrNull()?.id) c.project else "${c.project}:${batch.id}"
                    Box(Modifier.padding(top = if (i > 0) theme.spacing else 0.dp)) {
                        LandingBatchCard(model, LandingCards.batchCard(batch), "landing:batch-card:$suffix")
                    }
                }
                if (row.leaving) LaunchedEffect(state.isIdle, state.currentState) {
                    if (state.isIdle && !state.currentState) holder.drop(row.key)
                }
            }
        }
    }
}

/**
 * One running batch (#4282): its number and size, one line and a progress bar. Everything else is on the
 * batch page.
 */
@Composable
internal fun LandingBatchCard(model: MonitorModel, card: LandingCards.BatchCard, tag: String) {
    val theme = LocalTheme.current
    val color = batchSeverityColor(card.severity, theme)
    val warned = card.severity == "warn" || card.severity == "stuck"
    val shape = RoundedCornerShape(theme.radius)
    OpensPage(
        card.hover, "${card.title}, ${card.tasks}, ${card.hover}", "Open batch",
        { model.go(LandingCards.batchRoute(card.id)) }, Modifier.testTag(tag),
    ) {
        Column(
            Modifier.testTag("batch-progress-card:${card.id}").fillMaxWidth().border(1.dp, if (warned) color else theme.muted.copy(alpha = 0.3f), shape).padding(theme.spacing),
            verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                Text(card.title, style = theme.body(FontWeight.SemiBold), modifier = Modifier.weight(1f))
                Text(card.tasks, style = theme.small(color = theme.muted))
            }
            Text(card.line, style = theme.body(color = color), maxLines = 2, overflow = TextOverflow.Ellipsis)
            card.progress?.let { GrowingBar(it, color, Modifier.testTag("batch-progress:${card.id}")) }
        }
    }
}

/** A thin bar filled to [fraction] in [color]; it grows as the other progress fills do (#3774). */
@Composable
private fun GrowingBar(fraction: Double, color: Color, modifier: Modifier) {
    val theme = LocalTheme.current
    val shown = rememberGrowing(fraction.toFloat())
    Box(modifier.fillMaxWidth().height(3.dp).background(theme.muted.copy(alpha = 0.25f)).drawBehind {
        drawRect(color, size = Size(size.width * shown(), size.height))
    })
}

/** #4283: the next two planned batches as dashed cards, and how many more tasks wait; all open the queue page. */
@Composable
private fun PlannedCards(c: ProjectLanding, open: () -> Unit) {
    val theme = LocalTheme.current
    val waiting = LandingCards.waitingSummary(c)
    waiting.planned.forEach { g ->
        key(g.ordinal) {
            OpensPage(g.line, "${g.heading}, ${g.tasks}, ${g.line}", "Open queue", open,
                Modifier.testTag("landing:planned:${c.project}:${g.ordinal}")) {
                Column(
                    Modifier.fillMaxWidth().drawBehind {
                        val dash = PathEffect.dashPathEffect(floatArrayOf(4.dp.toPx(), 3.dp.toPx()))
                        drawRoundRect(theme.muted.copy(alpha = 0.6f), cornerRadius = CornerRadius(theme.radius.toPx()),
                            style = Stroke(1.dp.toPx(), pathEffect = dash))
                    }.padding(theme.spacing),
                    verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
                ) {
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                        Text(g.heading, style = theme.body(FontWeight.SemiBold), modifier = Modifier.weight(1f))
                        Text(g.tasks, style = theme.small(color = theme.muted))
                    }
                    if (g.line.isNotEmpty()) Text(g.line, style = theme.body(), maxLines = 2, overflow = TextOverflow.Ellipsis)
                }
            }
        }
    }
    waiting.more?.let { more ->
        OpensPage("", more, "Open queue", open, Modifier.testTag("landing:more:${c.project}")) {
            Text(more, style = theme.body(color = theme.muted))
        }
    }
}

/**
 * How a card of the Landing page opens its page: a double-click, Enter with keyboard focus, or the
 * accessibility action. A single click does nothing. [hover] is the tooltip before "Double-click to open".
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun OpensPage(hover: String, label: String, action: String, open: () -> Unit, modifier: Modifier, content: @Composable () -> Unit) {
    val theme = LocalTheme.current
    val current by rememberUpdatedState(open)
    var focused by remember { mutableStateOf(false) }
    Tooltip(listOf(hover, "Double-click to open").filter { it.isNotEmpty() }.joinToString("\n")) {
        Box(
            modifier
                .onFocusChanged { focused = it.isFocused }
                .onKeyEvent { e ->
                    val enter = e.key == Key.Enter || e.key == Key.NumPadEnter
                    if (enter && e.type == KeyEventType.KeyDown) current()
                    enter
                }
                .focusable()
                .pointerInput(Unit) { detectTapGestures(onDoubleTap = { current() }) }
                .semantics(mergeDescendants = true) {
                    role = Role.Button
                    contentDescription = label
                    onClick(label = action) { current(); true }
                }
                .border(1.dp, if (focused) theme.accent else Color.Transparent, RoundedCornerShape(theme.radius)),
        ) { content() }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Tooltip(text: String, content: @Composable () -> Unit) {
    val theme = LocalTheme.current
    TooltipArea(tooltip = {
        Text(text, style = theme.small(color = theme.text),
            modifier = Modifier.widthIn(max = 480.dp).background(theme.surface).border(1.dp, theme.border).padding(theme.spacing))
    }, content = content)
}

/** One problem of a project (#4284): on its card one line cut with "…" and all of it in the tooltip; else all of it. */
@Composable
internal fun ProblemText(
    model: MonitorModel, project: String, p: LandingCards.Problem, oneLine: Boolean = false, flaky: FlakyTests? = null,
) {
    val theme = LocalTheme.current
    val kind = when (p.kind) {
        LandingCards.ProblemKind.Drain -> "drain"
        LandingCards.ProblemKind.DevelopRed -> "base-red"
        LandingCards.ProblemKind.DevelopFlaky -> "base-flaky"
        LandingCards.ProblemKind.DevelopConfirming -> "base-confirming"
        LandingCards.ProblemKind.Freeze -> "freeze"
        LandingCards.ProblemKind.Hold -> "hold"
        LandingCards.ProblemKind.Settings -> "settings-error"
    }
    val style = theme.body(color = if (p.attention) theme.attention else theme.muted)
    val tag = Modifier.testTag("landing:$kind:$project")
    val list = if (p.warning) FlakyText.of(flaky, model.daemonNow()) else null
    if (list != null) {
        // The whole line opens the list, which holds the task links.
        val line = @Composable { FlakyLine(model, list, "landing:$kind:$project", if (oneLine) 1 else Int.MAX_VALUE) }
        if (oneLine) Tooltip(p.full) { line() } else line()
        return
    }
    if (oneLine) Tooltip(p.full) { LinkedText(model, p.line, style, tag, maxLines = 1) }
    else LinkedText(model, p.full, style, tag)
}

/** The Landing queue page of a project (#4283, `mason://landing/queue/<project>`). */
@Composable
internal fun LandingQueuePage(model: MonitorModel, project: String) {
    val theme = LocalTheme.current
    Scrolling(model, ready = model.landing != null) {
        Text("Landing queue: $project", style = theme.title())
        LandingQueueContent(model, project)
    }
}

/** The queue page without its scroll view: the problems in full, the settings, the planned groups and the queue. */
@Composable
internal fun LandingQueueContent(model: MonitorModel, project: String) {
    val theme = LocalTheme.current
    val landing = model.landing ?: return ViewLoading(model, AwaitedView.Landing)
    val c = landing.cards.firstOrNull { it.project == project } ?: ProjectLanding(project = project)
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        LandingCards.problems(c).forEach { ProblemText(model, project, it, flaky = c.develop_flaky) }
        LandingCards.settingsText(c)?.let {
            Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("landing:settings:$project"))
        }
        if (model.project.isNotEmpty() && model.project != project) {
            // The daemon sends only the selected project's landing view, so nothing is known here.
            Text("Select $project or all projects to see its queue.", style = theme.body(color = theme.muted))
        } else if (c.planned.isEmpty() && LandingCards.unplanned(c).isEmpty()) {
            Text("Nothing is waiting to land.", style = theme.body(color = theme.muted))
        }
        // Another project or connection is another list: nothing in it moves (#3772).
        key(model.project, model.landingFrom, project) { LandingWaitingList(model, c) }
    }
}

/** The planned groups and the queue, in one list so that a task keeps its state when it changes group. */
@Composable
private fun LandingWaitingList(model: MonitorModel, c: ProjectLanding) {
    val theme = LocalTheme.current
    val planned = LandingCards.plannedOrdered(c)
    val rest = LandingCards.unplanned(c)
    val rows = buildList {
        planned.forEachIndexed { n, g ->
            add(LandingRow("group:${g.ordinal}") {
                Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                        LinkedText(model, LandingCards.plannedText(g, n == 0), theme.body(FontWeight.SemiBold),
                            modifier = Modifier.weight(1f, fill = false))
                        CloseWindowButton(model, c.project, g.tasks.size, model.canCloseWindow(g))
                    }
                    BadgeRows(model, LandingCards.plannedBadges(g), "landing:badges:${c.project}:${g.ordinal}")
                    if (g.starts.isNotEmpty()) LinkedText(model, "Starts: ${g.starts}", theme.small(color = theme.muted))
                }
            })
            g.tasks.forEach { t -> add(taskRow(model, LandingCards.item(c, t))) }
        }
        if (rest.isNotEmpty()) {
            add(LandingRow("queued") { Text("Queued", style = theme.body(FontWeight.SemiBold), modifier = Modifier.testTag("landing:queued:${c.project}")) })
            rest.forEach { add(taskRow(model, it)) }
        }
    }
    LandingRows(c, rows)
}

/** One entry of the queue page's list; a task's [key] is its id. */
private class LandingRow(val key: Any, val isTask: Boolean = false, val content: @Composable () -> Unit)

private fun taskRow(model: MonitorModel, item: TaskLanding) = LandingRow(item.task, isTask = true) { LandingTaskCard(model, item) }

/**
 * [rows] as a grid: task cards of one width side by side, every other row on a line of its own. All are
 * keyed children of one layout. A task slides to its new place when [data] changed the order of the tasks;
 * a change that keeps the order (a time, a text) moves nothing.
 */
@Composable
private fun LandingRows(data: ProjectLanding, rows: List<LandingRow>) {
    if (rows.isEmpty()) return
    val theme = LocalTheme.current
    val motion = LocalMotion.current
    val order = rows.filter { it.isTask }.map { it.key }
    val last = remember { arrayOf(order) }
    val reordered = remember(data, order) { (last[0] != order).also { last[0] = order } }
    CompositionLocalProvider(LocalLandingInnerWidth provides TaskCardGrid.SECTION_DEFAULT.width(theme.scale)) {
        WrappingRows(TaskCardGrid.GAP.dp, theme.spacing) {
            rows.forEach { r ->
                key(r.key) {
                    if (r.isTask) {
                        Box(Modifier.animatePlacement(reordered && motion.move(order.size) > 0) { motion.moveSpec(order.size) }) { r.content() }
                    } else Box(Modifier.layoutId(WHOLE_LINE)) { r.content() }
                }
            }
        }
    }
}

private const val WHOLE_LINE = "line"

/**
 * Children side by side, wrapping, and one marked [WHOLE_LINE] on a line of its own. FlowRow is not used
 * here: it left keyed children in their old places when they only changed order.
 */
@Composable
private fun WrappingRows(gapX: Dp, gapY: Dp, content: @Composable () -> Unit) {
    Layout(content) { measurables, constraints ->
        val width = constraints.maxWidth
        var x = 0
        var y = 0
        var line = 0
        val placed = measurables.map { m ->
            val whole = m.layoutId == WHOLE_LINE
            val p = m.measure(Constraints(minWidth = if (whole) width else 0, maxWidth = width))
            if (x > 0 && (whole || x + p.width > width)) {
                y += line + gapY.roundToPx()
                x = 0
                line = 0
            }
            val at = IntOffset(x, y)
            x += p.width + gapX.roundToPx()
            line = maxOf(line, p.height)
            p to at
        }
        layout(width, y + line) { placed.forEach { (p, at) -> p.placeRelative(at) } }
    }
}

/** The inner width of the project card a view sits in, in dp (null for the flat Landing list). */
internal val LocalLandingInnerWidth = compositionLocalOf<Double?> { null }

/**
 * One task of the Landing page as a shared task card (#2223): fluid, at the project card's inner width, its
 * size from that width ([LandingCards.taskCardSize]) unless [size] is given (the flat Landing list uses S). Its
 * extras (standing, or place and why) and Land now sit in the accessory slot.
 */
@Composable
internal fun LandingTaskCard(model: MonitorModel, item: TaskLanding, size: TaskCardSize? = null) {
    val theme = LocalTheme.current
    val w = LocalLandingInnerWidth.current ?: 260.0
    val sz = size ?: LandingCards.taskCardSize(w)
    val extra = LandingCards.extras(item)
    val badges = ConflictPlan.badges(item)
    val chip = ConflictPlan.difficultChip(item)
    TaskCard(
        LandingCards.taskContent(item), sz, width = w.dp, model = model,
        open = { model.go(Page.Task(it)) },
        accessory = if (extra.isEmpty() && badges.isEmpty() && chip == null) null else ({
            Column(Modifier.padding(top = theme.spacingSmall), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                if (extra.isNotEmpty()) Text(extra, style = theme.small(color = theme.muted), modifier = Modifier.testTag("landing:extras:${item.task}"))
                // #2827: conflict badges and the difficult chip; the evidence is the badge's description.
                chip?.let { CappedLabel(it, theme.attention, Modifier.testTag("landing:difficult:${item.task}")) }
                badges.forEach { b ->
                    key(b.detail) {
                        CappedLabel(b.text, theme.muted,
                            Modifier.testTag("landing:conflict:${item.task}").semantics { contentDescription = b.detail })
                    }
                }
            }
        }),
    )
}

/**
 * A conflict label or the difficult chip: at most three lines (#4279). A click on one that is cut shows all
 * of it, and a second click cuts it again; a label that fits takes no click.
 */
@Composable
private fun CappedLabel(text: String, border: Color, modifier: Modifier) {
    val theme = LocalTheme.current
    var expanded by remember(text) { mutableStateOf(false) }
    var cut by remember(text) { mutableStateOf(false) }
    Text(
        text, style = theme.small(FontWeight.SemiBold, theme.attention),
        maxLines = if (expanded) Int.MAX_VALUE else 3, overflow = TextOverflow.Ellipsis,
        onTextLayout = { if (!expanded) cut = it.hasVisualOverflow },
        modifier = modifier.let { m -> if (cut || expanded) m.clickable { expanded = !expanded } else m }
            .borderedLabel(border),
    )
}

/**
 * The border of a label or chip, as the Swift monitor draws it (#4278). The corner is a fixed size, about half
 * a one-line small label, so a wrapped label keeps it; the padding holds the text clear of the line and the arc.
 */
@Composable
internal fun Modifier.borderedLabel(color: Color): Modifier {
    val scale = LocalTheme.current.scale
    return border(1.dp, color, RoundedCornerShape((8 * scale).dp))
        .padding(horizontal = (6 * scale).dp, vertical = (2 * scale).dp)
}

/**
 * A drag strip of a project card. With a [grip] tag it draws a grip line like the sidebar divider, so the
 * owner can see where to drag; the left strip stays invisible. Both show the resize cursor.
 */
@Composable
private fun DragEdge(left: Boolean, onDelta: (Float) -> Unit, tag: String, grip: String? = null) {
    val theme = LocalTheme.current
    val state = rememberDraggableState { onDelta(it) }
    Box(
        Modifier.width(LandingCards.EDGE_WIDTH.dp).fillMaxHeight()
            .pointerHoverIcon(PointerIcon(java.awt.Cursor(java.awt.Cursor.E_RESIZE_CURSOR)))
            .draggable(state, Orientation.Horizontal).testTag(tag),
        contentAlignment = Alignment.CenterEnd,
    ) {
        if (grip != null) {
            Box(Modifier.fillMaxHeight().padding(vertical = 12.dp).padding(end = 2.dp).width(2.dp)
                .background(theme.muted.copy(alpha = 0.6f)).testTag(grip))
        }
    }
}

/** Rank, priority and client-only chips, then one linked line per kept-apart or waits-on entry (#2960). Nothing for an older daemon. */
@Composable
internal fun BadgeRows(model: MonitorModel, b: LandingCards.Badges, tag: String) {
    if (b.isEmpty) return
    val theme = LocalTheme.current
    Column(Modifier.testTag(tag), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        if (b.chips.isNotEmpty()) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                b.chips.forEach {
                    Text(it, style = theme.small(FontWeight.SemiBold, theme.muted),
                        modifier = Modifier.testTag("$tag:chip").borderedLabel(theme.muted))
                }
            }
        }
        b.lines.forEach { LinkedText(model, it, theme.small(color = theme.muted)) }
    }
}
