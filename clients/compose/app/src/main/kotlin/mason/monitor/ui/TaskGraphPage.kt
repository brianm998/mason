// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.input.pointer.onPointerEvent
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.window.Popup
import androidx.compose.ui.graphics.drawscope.rotate
import kotlinx.coroutines.delay
import mason.v1.GraphNeed
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.Alignment
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import kotlinx.coroutines.flow.first
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.GraphNode
import mason.v1.ProgressCell
import mason.v1.TaskGraphView

/** A card's colour by status: running green, waiting amber, problem red, done the muted neutral. */
internal fun Theme.graph(tone: GraphTone): Color = when (tone) {
    GraphTone.Running -> ok
    GraphTone.Waiting -> slow
    GraphTone.Problem -> attention
    GraphTone.Done -> muted
}

private fun Theme.edgeColor() = text.copy(alpha = 0.55f)

private fun GPoint.offset(scale: Float = 1f) = Offset(x.toFloat() * scale, y.toFloat() * scale)

/** Every edge of [graph] in one layer, in dp coordinates scaled by the density. */
@Composable
internal fun TaskGraphEdges(graph: TaskGraphView, geometry: TaskGraphGeometry, modifier: Modifier = Modifier) {
    val color = LocalTheme.current.edgeColor()
    val d = LocalDensity.current.density
    Canvas(modifier) {
        for (e in geometry.edges(graph)) {
            val line = Path().apply {
                moveTo(e.start.x.toFloat() * d, e.start.y.toFloat() * d)
                val c = e.control
                if (c != null) quadraticTo(c.x.toFloat() * d, c.y.toFloat() * d, e.end.x.toFloat() * d, e.end.y.toFloat() * d)
                else lineTo(e.end.x.toFloat() * d, e.end.y.toFloat() * d)
            }
            drawPath(line, color, style = Stroke(width = 1.5f * d))
            val head = Path().apply {
                moveTo(e.end.x.toFloat() * d, e.end.y.toFloat() * d)
                lineTo(e.wingA.x.toFloat() * d, e.wingA.y.toFloat() * d)
                lineTo(e.wingB.x.toFloat() * d, e.wingB.y.toFloat() * d)
                close()
            }
            drawPath(head, color)
        }
    }
}

/** The hover panel's contents: key and project, full title, summary, status word and text, and a link per need. */
@Composable
internal fun GraphNodePanel(node: GraphNode, openNeed: (Long) -> Unit, modifier: Modifier = Modifier, model: MonitorModel? = null, cells: List<ProgressCell> = emptyList()) {
    val theme = LocalTheme.current
    Column(modifier.widthIn(max = 320.dp).background(theme.surface).padding(theme.spacing).testTag("graph:panel"),
        verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        Text(listOf(node.key, node.project).filter { it.isNotEmpty() }.joinToString("  "), style = theme.small(FontWeight.SemiBold, theme.text),
            modifier = Modifier.testTag("graph:panel:key"))
        TaskBadgeStyle.of(node.badge)?.let { b ->
            Row(horizontalArrangement = Arrangement.spacedBy(6.dp), modifier = Modifier.testTag("graph:panel:badge")) {
                TaskBadgeView(b, 16.dp)
                Column {
                    Text(b.text, style = theme.small(FontWeight.SemiBold, theme.text), modifier = Modifier.testTag("graph:panel:badge-text"))
                    if (b.detail.isNotEmpty()) Text(b.detail, style = theme.small(color = theme.muted), modifier = Modifier.testTag("graph:panel:badge-detail"))
                }
            }
        }
        Text(node.title, style = theme.small(FontWeight.SemiBold, theme.text), modifier = Modifier.testTag("graph:panel:title"))
        if (node.summary.isNotEmpty()) Text(node.summary, style = theme.small(color = theme.text), modifier = Modifier.testTag("graph:panel:summary"))
        Text(GraphTone.of(node.status).word, style = theme.small(FontWeight.SemiBold, theme.graph(GraphTone.of(node.status))),
            modifier = Modifier.testTag("graph:panel:status"))
        if (node.status_text.isNotEmpty()) Text(node.status_text, style = theme.small(color = theme.text), modifier = Modifier.testTag("graph:panel:status-text"))
        val run = if (node.state in GraphProgress.FINISHED) null else cells.running
        if (run != null) {
            val now = if (model != null) rememberDaemonNow(model) else System.currentTimeMillis()
            val line = listOf(run.countText, run.message, run.timeText(now)).filter { it.isNotEmpty() }.joinToString(" · ")
            if (line.isNotEmpty()) Text(line, style = theme.small(color = theme.text), modifier = Modifier.testTag("graph:panel:progress"))
        }
        if (node.needs.isNotEmpty()) {
            Text("Needs", style = theme.small(FontWeight.SemiBold, theme.muted))
            for (n in node.needs) GraphNeedLink(n, openNeed)
        }
    }
}

@Composable
private fun GraphNeedLink(n: GraphNeed, open: (Long) -> Unit) {
    val theme = LocalTheme.current
    val label = listOf(n.key, n.title, n.state.takeIf { it.isNotEmpty() }?.let { "($it)" }).filterNotNull().filter { it.isNotEmpty() }.joinToString(" ")
    Text(label, style = theme.small(color = theme.link), maxLines = 2, overflow = TextOverflow.Ellipsis,
        modifier = Modifier.clickable { open(n.id) }.testTag("graph:panel:need:${n.id}"))
}

/**
 * One card: key, title lines, status text and project as the card size allows. The fill is opaque.
 * Hovering the card opens [GraphNodePanel] below it; it stays while the pointer is over the card or the panel.
 */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
internal fun TaskGraphCard(
    node: GraphNode,
    geometry: TaskGraphGeometry = TaskGraphGeometry(0, 0),
    model: MonitorModel? = null,
    open: (Long) -> Unit,
) {
    val theme = LocalTheme.current
    // Read per card, keyed by task id: a progress message recomposes only the card whose cells changed.
    val cells by remember(model, node.id) {
        derivedStateOf {
            model?.sidebar?.sections?.firstNotNullOfOrNull { sec -> sec.rows.firstOrNull { it.id == node.id } }?.progress ?: emptyList()
        }
    }
    val segments = GraphProgress.segments(cells, node.state)
    val countText = if (segments.isEmpty()) "" else GraphProgress.countLabel(cells, geometry.scale)
    val showCount = countText.isNotEmpty() && segments.isNotEmpty()
    val layout = TaskGraphGeometry.cardLayout(geometry.scale, TaskGraphGeometry.titleLinesNeeded(node.title, geometry.scale), node.status_text.isNotEmpty(), showCount)
    var overCard by remember { mutableStateOf(false) }
    var overPanel by remember { mutableStateOf(false) }
    var shown by remember { mutableStateOf(false) }
    LaunchedEffect(overCard, overPanel) {
        if (overCard || overPanel) shown = true else { delay(150); shown = false }
    }
    val density = LocalDensity.current.density
    val badge = TaskBadgeStyle.of(node.badge)
    Box(Modifier.onPointerEvent(PointerEventType.Enter) { overCard = true }.onPointerEvent(PointerEventType.Exit) { overCard = false }) {
        Column(
            Modifier.size(geometry.cardWidth.dp, geometry.cardHeight.dp)
                .clip(RoundedCornerShape(6.dp))
                .background(theme.graph(GraphTone.of(node.status)))
                .clickable { open(node.id) }
                .testTag("graph:card:${node.id}")
                .semantics { contentDescription = "${node.key} ${node.title}. ${node.status_text}" + (badge?.let { " ${it.spoken}." } ?: "") },
        ) {
          Column(Modifier.weight(1f).fillMaxWidth().clipToBounds().padding(start = 6.dp, top = TaskGraphGeometry.CARD_TOP_PAD.dp, end = 6.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(node.key, style = theme.small(FontWeight.SemiBold, theme.background), maxLines = 1)
                Text(node.project, style = theme.small(color = theme.background), maxLines = 1, overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f, fill = false).testTag("graph:card:${node.id}:project"))
            }
            if (layout.titleLines > 0) Text(node.title, style = theme.small(color = theme.background), maxLines = layout.titleLines, overflow = TextOverflow.Ellipsis)
            if (layout.showStatus) {
                Text(node.status_text, style = theme.small(color = theme.background), maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
          }
            if (showCount) {
                Text(countText, style = theme.small(color = theme.background), maxLines = 1, overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(horizontal = 6.dp).height(TaskGraphGeometry.COUNT_LINE_HEIGHT.dp).testTag("graph:card:${node.id}:count"))
            }
            if (segments.isNotEmpty()) GraphProgressBar(segments, theme.background, node.id, geometry.scale)
        }
        if (badge != null) {
            val d = (TaskBadgeStyle.DIAMETER * geometry.scale).dp
            TaskBadgeView(badge, d, Modifier.align(Alignment.TopEnd).offset(d / 2, -d / 2), tag = "graph:card:${node.id}:badge")
        }
        if (shown) {
            Popup(offset = IntOffset(0, (geometry.cardHeight * density).toInt())) {
                GraphNodePanel(node, open, Modifier.onPointerEvent(PointerEventType.Enter) { overPanel = true }
                    .onPointerEvent(PointerEventType.Exit) { overPanel = false }, model, cells)
            }
        }
    }
}

/** The progress bar: about 4 dp high in the card's bottom inset, one segment per step, in the card's foreground colour. */
@Composable
internal fun GraphProgressBar(segments: List<BarSegment>, color: Color, id: Long, scale: Double = 1.0) {
    Row(Modifier.fillMaxWidth().padding(start = 6.dp, end = 6.dp, bottom = TaskGraphGeometry.CARD_BOTTOM_PAD.dp).height(TaskGraphGeometry.BAR_HEIGHT.dp * scale.toFloat() + TaskGraphGeometry.CARD_BOTTOM_PAD.dp).testTag("graph:card:$id:bar"),
        horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        for ((i, s) in segments.withIndex()) {
            BoxWithConstraints(Modifier.weight(1f).fillMaxHeight().background(color.copy(alpha = 0.25f)).testTag("graph:card:$id:bar:$i")) {
                if (s.fraction > 0f) Box(Modifier.fillMaxHeight().fillMaxWidth(s.fraction).background(color.copy(alpha = if (s.typical) 0.5f else 1f)))
                for ((t, at) in s.ticks.withIndex()) {
                    Box(Modifier.offset(maxWidth * at).width(0.5.dp).fillMaxHeight().background(color.copy(alpha = 0.55f)).testTag("graph:card:$id:bar:$i:tick:$t"))
                }
                s.tip?.let { GraphTipView(it, maxWidth) }
            }
        }
    }
}

/**
 * A zone heading: the tile's state icon above the full name, left-aligned. The icon frame keeps
 * its size when the state is unknown, so headings stay level. The name wraps; it is never cut.
 */
@Composable
internal fun ZoneHeading(state: String, text: String, modifier: Modifier = Modifier) {
    val theme = LocalTheme.current
    Column(modifier, verticalArrangement = Arrangement.spacedBy((TaskGraphGeometry.HEADING_ICON_GAP * theme.scale).dp)) {
        Box(Modifier.size(theme.mascotIconSmall).testTag("graph:zone-icon")) { StateIcon(state) }
        Text(text, style = theme.small(FontWeight.SemiBold), modifier = Modifier.testTag("graph:zone-text"))
    }
}

/**
 * What a zone heading does with a click that landed [clicks] times in a row: a double click does what
 * a double click on the state's tile does (the model's rules); a single click does nothing.
 */
internal fun zoneHeadingClicked(model: MonitorModel, state: String, clicks: Int) {
    if (clicks >= 2) model.tileDoubleClicked(state)
}

/** Makes a heading a double-click target for its state's page; nothing without a model or a page. */
@Composable
internal fun Modifier.zoneHeadingDoubleClick(model: MonitorModel?, state: String): Modifier {
    if (model == null || Page.sectionPage(state) == null) return this
    val interval = remember { (java.awt.Toolkit.getDefaultToolkit().getDesktopProperty("awt.multiClickInterval") as? Int ?: 500).toLong() }
    return this
        .pointerHoverIcon(PointerIcon.Hand)
        .pointerInput(state) {
            var last = 0L
            var clicks = 0
            awaitEachGesture {
                awaitFirstDown(requireUnconsumed = false)
                val now = System.currentTimeMillis()
                clicks = if (now - last <= interval) clicks + 1 else 1
                last = now
                val up = waitForUpOrCancellation()
                if (up != null) {
                    zoneHeadingClicked(model, state, clicks)
                    if (clicks >= 2) clicks = 0
                }
            }
        }
        .semantics { onClick(label = "Double-click to open all $state tasks") { false } }
        .testTag("graph:zone")
}

/** The whole graph: zone headings and separators, then the edges, then the cards on top. */
@Composable
internal fun TaskGraphCanvas(
    graph: TaskGraphView,
    openLanded: () -> Unit = {},
    scale: Double = 1.0,
    vertical: Boolean = false,
    model: MonitorModel? = null,
    open: (Long) -> Unit,
) {
    val theme = LocalTheme.current
    val g = remember(graph, scale, vertical, theme.scale) { TaskGraphGeometry.of(graph, scale, vertical, theme.scale) }
    Box(Modifier.size(g.canvasWidth.dp, g.canvasHeight.dp).testTag("graph:canvas")) {
        graph.zones.forEachIndexed { i, z ->
            val r = g.zoneRect(z.first_slot, z.last_slot)
            Box(Modifier.offset(r.minX.dp, r.minY.dp).width(r.width.dp).zoneHeadingDoubleClick(model, z.state)) {
                ZoneHeading(z.state, "${z.title} ${z.count}", Modifier.fillMaxWidth().testTag("graph:zone:$i"))
            }
            if (i > 0) {
                val rule = g.zoneRule(z.first_slot)
                Box(Modifier.offset(rule.minX.dp, rule.minY.dp).size(rule.width.dp, rule.height.dp).background(theme.border))
            }
        }
        graph.bands.forEachIndexed { i, b ->
            val r = g.bandLabelRect(b)
            Text("${b.priority.replaceFirstChar { it.uppercase() }} ${b.count}", style = theme.small(FontWeight.SemiBold, theme.muted), maxLines = 1,
                modifier = Modifier.offset(r.minX.dp, r.minY.dp).width(r.width.dp).testTag("graph:band:${b.priority}"))
            if (i > 0) {
                val rule = g.bandRule(b)
                Box(Modifier.offset(rule.minX.dp, rule.minY.dp).size(rule.width.dp, rule.height.dp).background(theme.border).testTag("graph:band-rule:${b.priority}"))
            }
        }
        if (g.hasLanded) {
            val r = g.landedRect()
            ZoneHeading("landed", LandedPageData.cellText(graph.landed_count),
                Modifier.offset(r.minX.dp, r.minY.dp).width(r.width.dp).clickable(onClick = openLanded).testTag("graph:landed"))
        }
        TaskGraphEdges(graph, g, Modifier.size(g.canvasWidth.dp, g.canvasHeight.dp).testTag("graph:edges"))
        for (n in graph.nodes) {
            val r = g.cardRect(n)
            Box(Modifier.offset(r.minX.dp, r.minY.dp)) { TaskGraphCard(n, g, model, open) }
        }
    }
}

/** The "rotate" icon: a tilted rectangle with an arc around it. */
@Composable
internal fun RotateIcon(color: Color, modifier: Modifier = Modifier) {
    Canvas(modifier.size(20.dp)) {
        val w = 2.dp.toPx()
        rotate(-30f) {
            drawRoundRect(color, Offset(size.width * 0.25f, size.height * 0.33f), Size(size.width * 0.5f, size.height * 0.34f),
                CornerRadius(2.dp.toPx()), style = Stroke(w))
        }
        drawArc(color, 200f, 120f, false, style = Stroke(w))
    }
}

/** The size and orientation controls, in the page's upper right, outside the scroll area. */
@Composable
internal fun GraphControls(model: MonitorModel) {
    val theme = LocalTheme.current
    Row(verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
        IconButton(onClick = model::graphSmaller, enabled = model.graphScale > TaskGraphGeometry.SCALES.first(),
            modifier = Modifier.testTag("graph:smaller").semantics { contentDescription = "Smaller cards" }) {
            Text("\u2212", style = theme.title())
        }
        IconButton(onClick = model::graphBigger, enabled = model.graphScale < TaskGraphGeometry.SCALES.last(),
            modifier = Modifier.testTag("graph:bigger").semantics { contentDescription = "Bigger cards" }) {
            Text("+", style = theme.title())
        }
        IconButton(onClick = model::toggleGraphOrientation,
            modifier = Modifier.testTag("graph:rotate").semantics {
                contentDescription = if (model.graphVertical) "Show the graph horizontally" else "Show the graph vertically"
            }) {
            RotateIcon(theme.text)
        }
    }
}

/**
 * The full page of the task graph: scrolls sideways (and down when there are many lanes). It opens
 * on the first running card; its sideways position is what the history keeps for it.
 */
@Composable
fun TaskGraphPage(model: MonitorModel) {
    val theme = LocalTheme.current
    val g = model.taskGraph
    val visit = model.history.visit
    val restore = model.history.restore
    val horizontal = remember(visit) { ScrollState(0) }
    val down = remember(visit) { ScrollState(0) }
    var placed by remember(visit) { mutableStateOf(false) }
    val density = LocalDensity.current.density
    val vertical = model.graphVertical
    val scale = model.graphScale
    LaunchedEffect(visit, g != null, vertical) {
        if (g == null) return@LaunchedEffect
        val geo = TaskGraphGeometry.of(g, scale, vertical, theme.scale)
        val slot = g.openingSlot()
        if (vertical) {
            placed = true
            if (slot == null) return@LaunchedEffect
            val y = geo.slotOffset(slot) * density
            snapshotFlow { down.maxValue }.first { it > 0 || y <= 0 }
            down.scrollTo(y.toInt())
            return@LaunchedEffect
        }
        if (placed) return@LaunchedEffect
        placed = true
        if (restore > 0) {
            snapshotFlow { horizontal.maxValue }.first { it > 0 || restore == 0 }
            horizontal.scrollTo(restore)
        } else {
            if (slot == null) return@LaunchedEffect
            val x = geo.slotOffset(slot) * density
            snapshotFlow { horizontal.maxValue }.first { it > 0 || x <= 0 }
            horizontal.scrollTo(x.toInt())
        }
    }
    LaunchedEffect(visit, vertical) {
        if (!vertical) snapshotFlow { horizontal.value }.collect { if (placed) model.reportScroll(it) }
    }
    Column(Modifier.fillMaxSize().padding(theme.spacingLarge), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Row(Modifier.fillMaxWidth().testTag("graph:title-row"), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
            Text("Task graph", style = theme.title(), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
            GraphControls(model)
        }
        Column(Modifier.weight(1f).fillMaxWidth().verticalScroll(down), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
            if (g != null && (g.nodes.isNotEmpty() || g.landed_count > 0)) {
                Box(Modifier.fillMaxWidth().horizontalScroll(horizontal)) {
                    TaskGraphCanvas(g, openLanded = { model.go(Page.Landed) }, scale = scale, vertical = vertical, model = model) { model.go(Page.Task(it)) }
                }
                if (g.hidden_history > 0) {
                    Text("${g.hidden_history} older failed tasks not shown", style = theme.small(),
                        modifier = Modifier.testTag("graph:hidden"))
                }
            } else {
                Text("Nothing to show", style = theme.body(color = theme.muted), modifier = Modifier.testTag("graph:empty"))
            }
        }
    }
}

/** The condensed graph of Home. It reads only the graph, so graph updates recompose nothing else. */
@Composable
internal fun TaskGraphStripView(model: MonitorModel) {
    TaskGraphStripContent(model.taskGraph, Modifier.clickable { model.go(Page.Graph) })
}

/** The strip itself: a rounded rect per node (no text), thin edges behind. */
@Composable
internal fun TaskGraphStripContent(graph: TaskGraphView?, modifier: Modifier = Modifier) {
    val theme = LocalTheme.current
    if (graph == null || graph.nodes.isEmpty()) {
        Text("Nothing to show", style = theme.small(),
            modifier = modifier.fillMaxWidth().heightIn(min = TaskGraphStrip.HEIGHT.dp).testTag("home:graph-strip"))
        return
    }
    val edge = theme.edgeColor().copy(alpha = 0.33f)
    val tones = theme
    val attention = theme.attention
    val slow = theme.slow
    val d = LocalDensity.current.density
    Canvas(modifier.fillMaxWidth().height(TaskGraphStrip.HEIGHT.dp).testTag("home:graph-strip")
        .semantics { contentDescription = "Task graph, ${graph.nodes.size} tasks" }) {
        val s = TaskGraphStrip.of(graph, size.width.toDouble() / d)
        for ((a, b) in s.segments(graph)) drawLine(edge, a.offset(d), b.offset(d), strokeWidth = 1f * d)
        for (n in graph.nodes) {
            val r = s.rect(n)
            drawRoundRect(tones.graph(GraphTone.of(n.status)), Offset(r.x.toFloat() * d, r.y.toFloat() * d),
                Size(r.width.toFloat() * d, r.height.toFloat() * d), CornerRadius(2f * d))
            TaskBadgeStyle.of(n.badge)?.takeIf { it.level != TaskBadgeStyle.Level.INFO }?.let { b ->
                drawRect(if (b.level == TaskBadgeStyle.Level.ACT) attention else slow,
                    Offset(r.x.toFloat() * d, r.y.toFloat() * d), Size(r.width.toFloat() * d, 2f * d))
            }
        }
    }
}
