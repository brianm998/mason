// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.TooltipArea
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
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

/** One card: key, title on one line, a project tag when several projects are shown. The fill is opaque. */
@OptIn(androidx.compose.foundation.ExperimentalFoundationApi::class)
@Composable
internal fun TaskGraphCard(node: GraphNode, showProject: Boolean, open: (Long) -> Unit) {
    val theme = LocalTheme.current
    val tip = node.status_text.ifEmpty { node.title }
    TooltipArea(tooltip = {
        Text(tip, style = theme.small(color = theme.text), modifier = Modifier.background(theme.surface).padding(theme.spacing))
    }) {
        Column(
            Modifier.size(TaskGraphGeometry.CARD_WIDTH.dp, TaskGraphGeometry.CARD_HEIGHT.dp)
                .clip(RoundedCornerShape(6.dp))
                .background(theme.graph(GraphTone.of(node.status)))
                .clickable { open(node.id) }
                .padding(start = 6.dp, top = 4.dp, end = 6.dp)
                .testTag("graph:card:${node.id}")
                .semantics { contentDescription = "${node.key} ${node.title}. ${node.status_text}" },
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(node.key, style = theme.small(FontWeight.SemiBold, theme.background), maxLines = 1)
                if (showProject) Text(node.project, style = theme.small(color = theme.background), maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
            Text(node.title, style = theme.small(color = theme.background), maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
    }
}

/**
 * A zone heading: the state icon above the text, left-aligned. The icon row keeps its height
 * when the state is unknown or empty, so headings stay level.
 */
@Composable
internal fun ZoneHeading(state: String, text: String, modifier: Modifier = Modifier) {
    val theme = LocalTheme.current
    Column(modifier, verticalArrangement = Arrangement.spacedBy(TaskGraphGeometry.HEADING_ICON_GAP.dp)) {
        Box(Modifier.height(TaskGraphGeometry.HEADING_ICON_HEIGHT.dp).testTag("graph:zone-icon")) { StateIcon(state) }
        Text(text, style = theme.small(FontWeight.SemiBold), maxLines = 1,
            modifier = Modifier.height(TaskGraphGeometry.HEADING_TEXT_HEIGHT.dp).testTag("graph:zone-text"))
    }
}

/** The whole graph at full size: zone headings and separators, then the edges, then the cards on top. */
@Composable
internal fun TaskGraphCanvas(graph: TaskGraphView, openLanded: () -> Unit = {}, open: (Long) -> Unit) {
    val theme = LocalTheme.current
    val g = remember(graph) { TaskGraphGeometry.of(graph) }
    val showProject = remember(graph) { graph.nodes.map { it.project }.toSet().size > 1 }
    Box(Modifier.size(g.canvasWidth.dp, g.canvasHeight.dp).testTag("graph:canvas")) {
        graph.zones.forEachIndexed { i, z ->
            val r = g.zoneRect(z.first_slot, z.last_slot)
            ZoneHeading(z.state, "${z.title} ${z.count}", Modifier.offset(r.minX.dp, r.minY.dp).width(r.width.dp).testTag("graph:zone:$i"))
            if (i > 0) {
                Box(Modifier.offset(g.separatorX(z.first_slot).dp, TaskGraphGeometry.MARGIN.dp)
                    .size(1.dp, (g.canvasHeight - TaskGraphGeometry.MARGIN).dp).background(theme.border))
            }
        }
        graph.bands.forEachIndexed { i, b ->
            val r = g.bandLabelRect(b)
            Text("${b.priority.replaceFirstChar { it.uppercase() }} ${b.count}", style = theme.small(FontWeight.SemiBold, theme.muted), maxLines = 1,
                modifier = Modifier.offset(r.minX.dp, r.minY.dp).width(r.width.dp).testTag("graph:band:${b.priority}"))
            if (i > 0) {
                Box(Modifier.offset(TaskGraphGeometry.MARGIN.dp, g.bandSeparatorY(b).dp)
                    .size((g.canvasWidth - 2 * TaskGraphGeometry.MARGIN).dp, 1.dp).background(theme.border).testTag("graph:band-rule:${b.priority}"))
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
            Box(Modifier.offset(r.minX.dp, r.minY.dp)) { TaskGraphCard(n, showProject, open) }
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
    var placed by remember(visit) { mutableStateOf(false) }
    val density = LocalDensity.current.density
    LaunchedEffect(visit, g != null) {
        if (g == null || placed) return@LaunchedEffect
        placed = true
        if (restore > 0) {
            snapshotFlow { horizontal.maxValue }.first { it > 0 || restore == 0 }
            horizontal.scrollTo(restore)
        } else {
            val slot = g.openingSlot() ?: return@LaunchedEffect
            val x = (TaskGraphGeometry.MARGIN + slot * TaskGraphGeometry.SLOT_PITCH) * density
            snapshotFlow { horizontal.maxValue }.first { it > 0 || x <= 0 }
            horizontal.scrollTo(x.toInt())
        }
    }
    LaunchedEffect(visit) {
        snapshotFlow { horizontal.value }.collect { if (placed) model.reportScroll(it) }
    }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(theme.spacingLarge),
        verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Text("Task graph", style = theme.title())
        if (g != null && (g.nodes.isNotEmpty() || g.landed_count > 0)) {
            Box(Modifier.horizontalScroll(horizontal)) { TaskGraphCanvas(g, openLanded = { model.go(Page.Landed) }) { model.go(Page.Task(it)) } }
            if (g.hidden_history > 0) {
                Text("${g.hidden_history} older failed tasks not shown", style = theme.small(),
                    modifier = Modifier.testTag("graph:hidden"))
            }
        } else {
            Text("Nothing to show", style = theme.body(color = theme.muted), modifier = Modifier.testTag("graph:empty"))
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
    val d = LocalDensity.current.density
    Canvas(modifier.fillMaxWidth().height(TaskGraphStrip.HEIGHT.dp).testTag("home:graph-strip")
        .semantics { contentDescription = "Task graph, ${graph.nodes.size} tasks" }) {
        val s = TaskGraphStrip.of(graph, size.width.toDouble() / d)
        for ((a, b) in s.segments(graph)) drawLine(edge, a.offset(d), b.offset(d), strokeWidth = 1f * d)
        for (n in graph.nodes) {
            val r = s.rect(n)
            drawRoundRect(tones.graph(GraphTone.of(n.status)), Offset(r.x.toFloat() * d, r.y.toFloat() * d),
                Size(r.width.toFloat() * d, r.height.toFloat() * d), CornerRadius(2f * d))
        }
    }
}
