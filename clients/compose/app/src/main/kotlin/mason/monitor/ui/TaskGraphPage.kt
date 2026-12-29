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
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.window.Popup
import androidx.compose.ui.graphics.drawscope.rotate
import kotlinx.coroutines.delay
import mason.v1.GraphNeed
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.Alignment
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import kotlinx.coroutines.flow.first
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import kotlin.math.roundToInt
import mason.monitor.*
import mason.v1.GraphNode
import mason.v1.ProgressCell
import mason.v1.TaskGraphView
import kotlin.math.roundToInt

/** A card's colour by status: running green, waiting amber, problem red, done the muted neutral. */
internal fun Theme.graph(tone: GraphTone, waiting: Boolean = false): Color {
    val c = when (tone) {
        GraphTone.Running -> ok
        GraphTone.Waiting -> slow
        GraphTone.Problem -> attention
        GraphTone.Done -> muted
    }
    if (!waiting) return c
    // A waiting card keeps the hue and the lightness at 45% of the saturation (#3057).
    val (r, g, b) = CardFade.fade(c.red.toDouble(), c.green.toDouble(), c.blue.toDouble(), true)
    return Color(r.toFloat(), g.toFloat(), b.toFloat(), c.alpha)
}

private fun Theme.edgeColor() = text.copy(alpha = 0.55f)

private fun GPoint.offset(scale: Float = 1f) = Offset(x.toFloat() * scale, y.toFloat() * scale)

/** Every edge of [graph] in one layer, in dp coordinates scaled by the density, ending at the cards as [motion] shows them. */
@Composable
internal fun TaskGraphEdges(graph: TaskGraphView, geometry: TaskGraphGeometry, motion: GraphMotion, modifier: Modifier = Modifier) {
    val color = LocalTheme.current.edgeColor()
    val d = LocalDensity.current.density
    val updates = motion.updates
    Canvas(modifier) {
        if (updates == 0) return@Canvas
        for ((alpha, edges) in motion.edgesByAlpha(graph.edges, geometry)) {
            val shade = color.copy(alpha = color.alpha * alpha)
            for (e in edges) {
                val line = Path().apply {
                    moveTo(e.start.x.toFloat() * d, e.start.y.toFloat() * d)
                    val c = e.control
                    if (c != null) quadraticTo(c.x.toFloat() * d, c.y.toFloat() * d, e.end.x.toFloat() * d, e.end.y.toFloat() * d)
                    else lineTo(e.end.x.toFloat() * d, e.end.y.toFloat() * d)
                }
                drawPath(line, shade, style = Stroke(width = 1.5f * d,
                        pathEffect = when {
                            e.isHold -> PathEffect.dashPathEffect(floatArrayOf(5f * d, 3f * d))
                            e.isWait -> PathEffect.dashPathEffect(floatArrayOf(1.5f * d, 3.5f * d))
                            else -> null
                        }))
                val head = Path().apply {
                    moveTo(e.end.x.toFloat() * d, e.end.y.toFloat() * d)
                    lineTo(e.wingA.x.toFloat() * d, e.wingA.y.toFloat() * d)
                    lineTo(e.wingB.x.toFloat() * d, e.wingB.y.toFloat() * d)
                    close()
                }
                drawPath(head, shade)
            }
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
        CardFade.phrase(node.row?.waiting_on ?: "").takeIf { it.isNotEmpty() }?.let {
            Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("graph:panel:waiting"))
        }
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

/** The progress bar: about 4 dp high in the card's bottom inset, one segment per step, in the card's foreground colour. */
@Composable
internal fun GraphProgressBar(segments: List<BarSegment>, color: Color, id: Long, scale: Double = 1.0) {
    Row(Modifier.fillMaxWidth().padding(start = 6.dp, end = 6.dp, bottom = TaskGraphGeometry.CARD_BOTTOM_PAD.dp).height(TaskGraphGeometry.BAR_HEIGHT.dp * scale.toFloat() + TaskGraphGeometry.CARD_BOTTOM_PAD.dp).testTag("graph:card:$id:bar"),
        horizontalArrangement = Arrangement.spacedBy(2.dp)) {
        for ((i, s) in segments.withIndex()) {
            val fraction = rememberGrowing(s.fraction)
            BoxWithConstraints(Modifier.weight(1f).fillMaxHeight().background(color.copy(alpha = 0.25f))
                // The fill, read in the draw phase: a growing bar does not recompose the card.
                .drawBehind {
                    val w = (size.width * fraction()).roundToInt().toFloat()
                    val left = if (layoutDirection == LayoutDirection.Rtl) size.width - w else 0f
                    if (w > 0f) drawRect(color.copy(alpha = if (s.typical) 0.5f else 1f), Offset(left, 0f), Size(w, size.height))
                }
                .testTag("graph:card:$id:bar:$i")) {
                for ((t, at) in s.ticks.withIndex()) {
                    Box(Modifier.offset(maxWidth * at).width(0.5.dp).fillMaxHeight().background(color.copy(alpha = 0.55f)).testTag("graph:card:$id:bar:$i:tick:$t"))
                }
                // A tip at the edge of the fill moves with it; one for a step with no total stays at the start.
                s.tip?.let { tip -> GraphTipView(tip, maxWidth, position = { if (tip.position == s.fraction) fraction() else tip.position }) }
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

/** The zone headings and the "Landed N >" cell at their canvas positions, in a box of the canvas' size. */
@Composable
internal fun TaskGraphHeadingCells(graph: TaskGraphView, g: TaskGraphGeometry, model: MonitorModel?, openLanded: () -> Unit, motion: GraphMotion = rememberGraphMotion(graph, g, model)) {
    Box(Modifier.size(g.canvasWidth.dp, g.canvasHeight.dp)) {
        val keys = distinctKeys(graph.zones.map { it.state })
        graph.zones.forEachIndexed { i, z ->
            key(motion.generation, keys[i]) {
                val r = g.zoneRect(z.first_slot, z.last_slot)
                Box(glide(motion, r.minX, r.minY).width(r.width.dp).zoneHeadingDoubleClick(model, z.state)) {
                    ZoneHeading(z.state, "${z.title} ${z.count}", Modifier.fillMaxWidth().testTag("graph:zone:$i"))
                }
            }
        }
        if (g.hasLanded) {
            key(motion.generation, "landed") {
                val r = g.landedRect()
                ZoneHeading("landed", LandedPageData.cellText(graph.landed_count),
                    glide(motion, r.minX, r.minY).width(r.width.dp).clickable(onClick = openLanded).testTag("graph:landed"))
            }
        }
    }
}

/** The label of a board group, as the Swift monitor words it: a pool says it has no dependencies; a cluster over several projects lists them. */
internal fun groupTitle(g: mason.v1.GraphGroup): String =
    if (g.kind == "pool") "No dependencies · ${g.label}"
    else if (g.projects.size > 1) "${g.label}\n${g.projects.joinToString(", ")}" else g.label

/** The priority labels of the bands and the board layout's group labels at their canvas positions; [background] puts the page colour behind each. */
@Composable
internal fun TaskGraphBandCells(graph: TaskGraphView, g: TaskGraphGeometry, background: Boolean = false, motion: GraphMotion = rememberGraphMotion(graph, g, null)) {
    val theme = LocalTheme.current
    Box(Modifier.size(g.canvasWidth.dp, g.canvasHeight.dp)) {
        val bandKeys = distinctKeys(graph.bands.map { it.priority })
        graph.bands.forEachIndexed { i, b ->
            key(motion.generation, bandKeys[i]) {
                val r = g.bandLabelRect(b)
                Text("${b.priority.replaceFirstChar { it.uppercase() }} ${b.count}", style = theme.small(FontWeight.SemiBold, theme.muted), maxLines = 1,
                    modifier = glide(motion, r.minX, r.minY).width(r.width.dp).let { if (background) it.background(theme.background) else it }
                        .testTag("graph:band:${b.priority}"))
            }
        }
        // The board layout's group labels follow the band labels' column.
        val groupKeys = distinctKeys(graph.groups.map { it.kind to it.label })
        graph.groups.forEachIndexed { i, grp ->
            key(motion.generation, groupKeys[i]) {
                val r = g.groupLabelRect(grp)
                Text(groupTitle(grp), style = theme.small(FontWeight.SemiBold, theme.muted), maxLines = if (g.vertical) 3 else 6, overflow = TextOverflow.Ellipsis,
                    modifier = glide(motion, r.minX, r.minY).size(r.width.dp, r.height.dp).let { if (background) it.background(theme.background) else it }
                        .testTag("graph:group:$i"))
            }
        }
    }
}

/** A strip pinned to the left (or top) edge: [extent] thick (null: no strip, no background), cells moved by [shift] dp. */
@Composable
private fun PinnedStrip(left: Boolean, extent: Double?, shiftX: Double, shiftY: Double, tag: String, cells: @Composable () -> Unit) {
    val theme = LocalTheme.current
    val base = if (left) Modifier.fillMaxHeight().let { if (extent != null) it.width(extent.dp) else it.fillMaxWidth() }
               else Modifier.fillMaxWidth().let { if (extent != null) it.height(extent.dp) else it.fillMaxHeight() }
    Box(base.clipToBounds().let { if (extent != null) it.background(theme.background) else it }.testTag(tag)) {
        Box(Modifier.wrapContentSize(Alignment.TopStart, unbounded = true).offset(shiftX.dp, shiftY.dp)) { cells() }
    }
}

/**
 * The state labels and the band labels pinned over a scrolled graph. [scrollX] and [scrollY] are the
 * scroll offsets in dp. The state labels are drawn after the band labels, so they are above them in the corner.
 */
@Composable
internal fun TaskGraphPinnedLayers(
    graph: TaskGraphView,
    scrollX: Double,
    scrollY: Double,
    size: TaskCardSize = TaskCardSize.S,
    vertical: Boolean = false,
    model: MonitorModel? = null,
    motion: GraphMotion? = null,
    openLanded: () -> Unit = {},
) {
    val theme = LocalTheme.current
    val g = remember(graph, size, vertical, theme.scale) { TaskGraphGeometry.of(graph, 1.0, vertical, theme.scale, size) }
    val shown = rememberGraphMotion(graph, g, model, motion)
    Box(Modifier.fillMaxSize().clipToBounds()) {
        if (graph.bands.isNotEmpty() || graph.groups.isNotEmpty()) {
            val s = g.pinnedShift(scrollX, scrollY, headings = false)
            if (vertical) PinnedStrip(false, g.bandStripExtent, s.x, s.y, "graph:pinned-bands") { TaskGraphBandCells(graph, g, motion = shown) }
            else Box(Modifier.testTag("graph:pinned-bands").wrapContentSize(Alignment.TopStart, unbounded = true).offset(s.x.dp, s.y.dp)) {
                TaskGraphBandCells(graph, g, background = true, motion = shown)
            }
        }
        val h = g.pinnedShift(scrollX, scrollY, headings = true)
        PinnedStrip(vertical, g.headingStripExtent, h.x, h.y, "graph:pinned-headings") { TaskGraphHeadingCells(graph, g, model, openLanded, shown) }
    }
}

/** [given], or a holder of this composition's own, brought up to [graph]. */
@Composable
internal fun rememberGraphMotion(graph: TaskGraphView, g: TaskGraphGeometry, model: MonitorModel?, given: GraphMotion? = null): GraphMotion {
    val motion = given ?: remember { GraphMotion() }
    motion.update(graph, g, model?.taskGraphFrom ?: 0, LocalMotion.current)
    return motion
}

/** The whole graph: zone headings and separators, then the edges, then the cards on top. With [labels] off the zone and band labels are left to the pinned layers. */
@Composable
internal fun TaskGraphCanvas(
    graph: TaskGraphView,
    openLanded: () -> Unit = {},
    size: TaskCardSize = TaskCardSize.S,
    vertical: Boolean = false,
    model: MonitorModel? = null,
    labels: Boolean = true,
    motion: GraphMotion? = null,
    open: (Long) -> Unit,
) {
    val theme = LocalTheme.current
    val g = remember(graph, size, vertical, theme.scale) { TaskGraphGeometry.of(graph, 1.0, vertical, theme.scale, size) }
    val shown = rememberGraphMotion(graph, g, model, motion)
    GraphRelayAnimation(shown, shown.relay)
    Box(Modifier.graphCanvasBox(shown, g).testTag("graph:canvas")) {
        if (labels) {
            TaskGraphHeadingCells(graph, g, model, openLanded, shown)
            TaskGraphBandCells(graph, g, motion = shown)
        }
        val zoneKeys = distinctKeys(graph.zones.map { it.state })
        graph.zones.forEachIndexed { i, z ->
            if (i > 0) key(shown.generation, "zone", zoneKeys[i]) {
                val rule = g.zoneRule(z.first_slot)
                Box(glide(shown, rule.minX, rule.minY).size(rule.width.dp, rule.height.dp).background(theme.border).testTag("graph:zone-rule:$i"))
            }
        }
        val groupKeys = distinctKeys(graph.groups.map { it.kind to it.label })
        graph.groups.forEachIndexed { i, grp ->
            // A group rule at a band's first lane is left to the band's own, darker rule.
            if (i > 0 && graph.bands.none { it.first_lane == grp.first_lane }) key(shown.generation, "group", groupKeys[i]) {
                val rule = g.groupRule(grp)
                Box(glide(shown, rule.minX, rule.minY).size(rule.width.dp, rule.height.dp).background(theme.border).testTag("graph:group-rule:$i"))
            }
        }
        val bandKeys = distinctKeys(graph.bands.map { it.priority })
        graph.bands.forEachIndexed { i, b ->
            if (i > 0) key(shown.generation, "band", bandKeys[i]) {
                val rule = g.bandRule(b)
                Box(glide(shown, rule.minX, rule.minY).size(rule.width.dp, rule.height.dp)
                    .background(if (g.bandGutter > 0) theme.text.copy(alpha = 0.7f) else theme.border).testTag("graph:band-rule:${b.priority}"))
            }
        }
        TaskGraphEdges(graph, g, shown, Modifier.graphCanvasBox(shown, g).testTag("graph:edges"))
        for (c in shown.cards()) {
            key(shown.generation, c.node.id) {
                val leaving = c.leaving
                val position = c.position
                val alpha = c.alpha
                GraphCardAnimation(shown, c.node.id, position, c.target, alpha, leaving)
                Box(Modifier.offset { IntOffset(position.value.x.dp.roundToPx(), position.value.y.dp.roundToPx()) }
                    // ModulateAlpha: an offscreen layer would cut off the badge, which sticks out of the card.
                    .graphicsLayer { this.alpha = alpha.value; compositingStrategy = CompositingStrategy.ModulateAlpha }
                    .let { if (leaving) it.clearAndSetSemantics {}.noInput() else it }) {
                    TaskCard(TaskCardContent.of(c.node), size, model = model, node = c.node.takeUnless { leaving }, open = if (leaving) ({}) else open,
                        resize = CardResize(Modifier.graphCardBox(shown, g), shown.lineFade))
                }
            }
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

/** The Auto / Timeline / Board picker (#2757): a menu button; a choice is kept and sent as `Subscribe.graph_layout`. */
@Composable
internal fun GraphLayoutPicker(model: MonitorModel) {
    val theme = LocalTheme.current
    var open by remember { mutableStateOf(false) }
    Box {
        Link("Layout: ${model.graphLayout.title}", modifier = Modifier.padding(horizontal = 8.dp).testTag("graph:layout").semantics {
            contentDescription = "Graph layout: Auto, Timeline or Board"
        }) { open = true }
        androidx.compose.material3.DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            for (c in GraphLayoutChoice.values()) {
                androidx.compose.material3.DropdownMenuItem(
                    text = { Text(c.title, style = theme.small(color = theme.text)) },
                    onClick = { model.pickGraphLayout(c); open = false },
                    modifier = Modifier.testTag("graph:layout:${c.wire}"),
                )
            }
        }
    }
}

/** The size and orientation controls, in the page's upper right, outside the scroll area. */
@Composable
internal fun GraphControls(model: MonitorModel) {
    val theme = LocalTheme.current
    Row(verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
        TaskCardSizeControls(model, "graph", MonitorModel.KEY_GRAPH_SCALE, "graph")
        GraphLayoutPicker(model)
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
    val size = model.graphSize
    // The opening scroll is for the first view of a visit; a later rotate or size change keeps its place (#3766).
    LaunchedEffect(visit, g != null) {
        if (g == null || placed) return@LaunchedEffect
        val geo = TaskGraphGeometry.of(g, 1.0, vertical, theme.scale, size)
        val slot = g.openingSlot()
        if (vertical) {
            placed = true
            if (slot == null) return@LaunchedEffect
            val y = geo.slotOffset(slot) * density
            snapshotFlow { down.maxValue }.first { it > 0 || y <= 0 }
            down.scrollTo(y.toInt())
            return@LaunchedEffect
        }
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
    val filled = g != null && (g.nodes.isNotEmpty() || g.landed_count > 0)
    // Shared by the canvas and the pinned labels over it; a new visit starts with nothing to move from.
    val motion = remember(visit, filled) { GraphMotion() }
    if (filled && g != null) {
        val geo = remember(g, size, vertical, theme.scale) { TaskGraphGeometry.of(g, 1.0, vertical, theme.scale, size) }
        rememberGraphMotion(g, geo, model, motion)
        KeepAnchor(motion, geo,
            viewport = { GPoint(horizontal.viewportSize / density.toDouble(), down.viewportSize / density.toDouble()) },
            read = { GPoint(horizontal.value / density.toDouble(), down.value / density.toDouble()) },
            write = { horizontal.scrollTo((it.x * density).roundToInt()); down.scrollTo((it.y * density).roundToInt()) })
    }
    Column(Modifier.fillMaxSize().padding(theme.spacingLarge), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Row(Modifier.fillMaxWidth().testTag("graph:title-row"), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
            Text("Task graph", style = theme.title(), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
            Link("Timeline", modifier = Modifier.padding(horizontal = 8.dp).testTag("graph:timeline")) { model.go(Page.Timeline) }
            GraphControls(model)
        }
        Box(Modifier.weight(1f).fillMaxWidth()) {
        Column(Modifier.fillMaxSize().verticalScroll(down), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
            if (g != null && (g.nodes.isNotEmpty() || g.landed_count > 0)) {
                Box(Modifier.fillMaxWidth().horizontalScroll(horizontal)) {
                    TaskGraphCanvas(g, openLanded = { model.go(Page.Landed) }, size = size, vertical = vertical, model = model, labels = false, motion = motion) { model.go(Page.Task(it)) }
                }
                if (g.hidden_history > 0) {
                    Text("${g.hidden_history} older failed tasks not shown", style = theme.small(),
                        modifier = Modifier.testTag("graph:hidden"))
                }
            } else if (g == null) {
                ViewLoading(model, AwaitedView.TaskGraph)
            } else {
                Text("Nothing to show", style = theme.body(color = theme.muted), modifier = Modifier.testTag("graph:empty"))
            }
        }
        if (g != null && (g.nodes.isNotEmpty() || g.landed_count > 0)) {
            // Pinned over the scrolled graph: it is the Column's first child, so its origin is this box's.
            TaskGraphPinnedLayers(g, horizontal.value / density.toDouble(), down.value / density.toDouble(), size, vertical, model, motion = motion) { model.go(Page.Landed) }
        }
        }
    }
}

/** The height of Home's mini graph, in dp at text scale 1 (decision 2132: two xs lanes plus the scroll bar). */
internal const val MINI_GRAPH_HEIGHT = 180

/**
 * Home's miniature of the task graph: the real graph at the smallest card size, always horizontal, in a
 * fixed-height two-way scroll area that opens on the first running card. It never writes the page's
 * size, orientation or scroll state.
 */
@Composable
internal fun MiniTaskGraph(model: MonitorModel) {
    val theme = LocalTheme.current
    val g = model.taskGraph
    if (g == null) {
        Box(Modifier.fillMaxWidth().testTag("home:graph-strip")) { ViewLoading(model, AwaitedView.TaskGraph) }
        return
    }
    if (g.nodes.isEmpty() && g.landed_count == 0) {
        Text("Nothing to show", style = theme.small(), modifier = Modifier.fillMaxWidth().testTag("home:graph-strip"))
        return
    }
    val horizontal = remember { ScrollState(0) }
    val down = remember { ScrollState(0) }
    val motion = remember { GraphMotion() }
    val density = LocalDensity.current.density
    LaunchedEffect(g.openingSlot()) {
        val slot = g.openingSlot() ?: return@LaunchedEffect
        val x = TaskGraphGeometry.of(g, 1.0, false, theme.scale, TaskCardSize.XS).slotOffset(slot) * density
        snapshotFlow { horizontal.maxValue }.first { it > 0 || x <= 0 }
        horizontal.scrollTo(x.toInt())
    }
    Box(Modifier.fillMaxWidth().height((MINI_GRAPH_HEIGHT * theme.scale).dp).testTag("home:graph-strip")) {
        Box(Modifier.fillMaxSize().verticalScroll(down).horizontalScroll(horizontal)) {
            TaskGraphCanvas(g, openLanded = { model.go(Page.Landed) }, size = TaskCardSize.XS, vertical = false, model = model, labels = false, motion = motion) { model.go(Page.Task(it)) }
        }
        TaskGraphPinnedLayers(g, horizontal.value / density.toDouble(), down.value / density.toDouble(), TaskCardSize.XS, false, model, motion = motion) { model.go(Page.Landed) }
    }
}
