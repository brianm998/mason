// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.IconButton
import androidx.compose.material3.TextButton
import androidx.compose.ui.graphics.drawscope.rotate
import mason.v1.GraphNeed
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.Typography
import androidx.compose.ui.text.TextStyle
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.flow.first
import mason.monitor.TaskCardSize
import androidx.compose.ui.unit.sp
import androidx.compose.animation.core.SnapSpec
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInParent
import kotlin.math.roundToInt
import mason.monitor.*
import mason.monitor.ui.Fading
import mason.monitor.ui.GraphRelayAnimation
import mason.monitor.ui.KeepAnchor
import mason.monitor.ui.graphCanvasBox
import mason.monitor.ui.graphCardBox
import mason.monitor.ui.GraphCardAnimation
import mason.monitor.ui.GraphMotion
import mason.monitor.ui.distinctKeys
import mason.monitor.ui.glide
import mason.monitor.ui.noInput
import mason.monitor.ui.normalSpec
import mason.v1.GraphNode
import mason.v1.TaskGraphView

/** Tapping a card opens that task's page. */
internal fun openGraphCard(id: Long, onOpen: (Page) -> Unit) = onOpen(Page.Task(id))

private val Running = Color(0xFF2E7D32)
private val Waiting = Color(0xFFF9A825)
private val Problem = Color(0xFFC62828)
private val Done = Color(0xFF78909C)

private fun tone(status: String): Color = when (GraphTone.of(status)) {
    GraphTone.Running -> Running
    GraphTone.Waiting -> Waiting
    GraphTone.Problem -> Problem
    GraphTone.Done -> Done
}

@Composable
private fun edgeColor() = MaterialTheme.colorScheme.onSurface.copy(alpha = 0.55f)

/** A long press shows this: key and project, title, summary, status word and text, and a link per need. */
@Composable
internal fun GraphPanel(n: GraphNode, openNeed: (Long) -> Unit, dismiss: () -> Unit) {
    AlertDialog(
        onDismissRequest = dismiss,
        modifier = Modifier.testTag("graph:panel"),
        title = { Text(listOf(n.key, n.project).filter { it.isNotEmpty() }.joinToString("  ")) },
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                TaskBadgeStyle.of(n.badge)?.let { b ->
                    Row(Modifier.testTag("graph:panel:badge"), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        PhoneBadge(b, 16.dp)
                        Column {
                            Text(b.text, Modifier.testTag("graph:panel:badge-text"), fontWeight = FontWeight.SemiBold)
                            if (b.detail.isNotEmpty()) Text(b.detail, Modifier.testTag("graph:panel:badge-detail"), style = MaterialTheme.typography.bodySmall)
                        }
                    }
                }
                Text(n.title, fontWeight = FontWeight.SemiBold)
                if (n.summary.isNotEmpty()) Text(n.summary, style = MaterialTheme.typography.bodySmall)
                Text(GraphTone.of(n.status).word, Modifier.testTag("graph:panel:status"), fontWeight = FontWeight.SemiBold, color = tone(n.status))
                if (n.status_text.isNotEmpty()) Text(n.status_text, style = MaterialTheme.typography.bodySmall)
                if (n.needs.isNotEmpty()) {
                    Text("Needs", fontWeight = FontWeight.SemiBold)
                    for (need in n.needs) NeedLink(need, openNeed)
                }
            }
        },
        confirmButton = { TextButton(onClick = dismiss) { Text("Close") } },
    )
}

@Composable
private fun NeedLink(need: GraphNeed, open: (Long) -> Unit) {
    val label = listOf(need.key, need.title, need.state.takeIf { it.isNotEmpty() }?.let { "($it)" }).filterNotNull().filter { it.isNotEmpty() }.joinToString(" ")
    Text(label, Modifier.clickable { open(need.id) }.testTag("graph:panel:need:${need.id}"),
        color = MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.bodyMedium)
}

/** The priority's colour from the theme tokens: urgent the attention colour, high the warm one, low the muted one; null for Normal and unknown. */
@Composable
internal fun phonePriorityColor(priority: String): Color? {
    val dark = androidx.compose.foundation.isSystemInDarkTheme()
    val hex = when (priority) {
        "urgent" -> if (dark) mason.MasonTokens.colorDarkAttention else mason.MasonTokens.colorLightAttention
        "high" -> if (dark) mason.MasonTokens.colorDarkSlow else mason.MasonTokens.colorLightSlow
        "low" -> if (dark) mason.MasonTokens.colorDarkTextMuted else mason.MasonTokens.colorLightTextMuted
        else -> return null
    }
    return Color(("FF" + hex.removePrefix("#")).toLong(16))
}

/** The phone graph card's text styles: all from the theme's typography, none with a size of their own. */
internal class PhoneCardStyles(val key: TextStyle, val project: TextStyle, val title: TextStyle, val status: TextStyle)

internal fun phoneCardStyles(t: Typography): PhoneCardStyles {
    val body = t.bodyMedium
    return PhoneCardStyles(key = body.copy(fontWeight = FontWeight.SemiBold), project = body, title = body, status = body)
}

/** The lines a phone card draws under its key line, each with its line count. */
internal fun phoneCardLines(fit: TaskCardLayout.Fit): List<Pair<TaskCardLayout.Line, Int>> = listOfNotNull(
    (TaskCardLayout.Line.TITLE to fit.titleLines).takeIf { fit.titleLines > 0 },
    (TaskCardLayout.Line.ACTIVITY to 1).takeIf { fit.shows(TaskCardLayout.Line.ACTIVITY) },
)

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Card(n: GraphNode, geo: TaskGraphGeometry, holder: GraphMotion, leaving: Boolean, onOpen: (Page) -> Unit) {
    val ink = Color.White
    // Task #2835: the text uses the theme's styles (sp, so it follows the system text size) and the box and
    // line metrics grow with that same zoom.
    val zoom = LocalDensity.current.fontScale.toDouble()
    val content = TaskCardContent.of(n)
    val cardSize = geo.size ?: TaskCardSize.S
    val fit = TaskCardLayout.fit(content, cardSize, geo.cardWidth, zoom)
    val prio = content.priority
    val prioWord = TaskPriority.cardWord(prio, cardSize).ifEmpty { TaskPriority.mark(prio, cardSize) }
    val prioColor = phonePriorityColor(prio) ?: ink
    val styles = phoneCardStyles(MaterialTheme.typography)
    var panel by remember { mutableStateOf(false) }
    val generation = holder.generation
    val lineFade = holder.lineFade
    val badge = TaskBadgeStyle.of(n.badge)
    // The fill blends to a new status colour, but never from the colour shown before a reset.
    val motion = LocalMotion.current
    val target = tone(n.status)
    val blended = if (motion.normal == 0) null else key(generation) { animateColorAsState(target, motion.normalSpec(), label = "card-fill") }
    Box {
    Column(
        Modifier.graphCardBox(holder, geo)
            .clip(RoundedCornerShape(6.dp))
            // Read in the draw phase: a blend does not recompose the card.
            .drawBehind { drawRect(blended?.value ?: target) }
            .combinedClickable(onLongClick = { panel = true }) { openGraphCard(n.id, onOpen) }
            .clipToBounds()
            .padding(start = (TaskCardLayout.LEFT_PAD * zoom).dp, top = (TaskCardLayout.TOP_PAD * zoom).dp, end = (TaskCardLayout.RIGHT_PAD * zoom).dp)
            .testTag("graph:card:${n.id}")
            .semantics {
                contentDescription = "${n.key} ${n.title}. ${n.status_text}" + (badge?.let { " ${it.spoken}." } ?: "") +
                    (TaskPriority.spoken(prio).takeIf { it.isNotEmpty() }?.let { " $it." } ?: "")
            },
    ) {
        Row(Modifier.height((TaskCardLayout.KEY_LINE * zoom).dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(n.key, color = ink, style = styles.key, maxLines = 1)
            Text(n.project, color = ink, style = styles.project, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
            if (prioWord.isNotEmpty()) Text(prioWord, color = prioColor, style = styles.key, maxLines = 1, softWrap = false, modifier = Modifier.testTag("graph:card:${n.id}:priority"))
        }
        // Keyed by the generation: nothing fades across a new project or connection.
        key(generation) {
            Fading(cardSize, phoneCardLines(fit), lineFade, fade = lineFade !is SnapSpec<*>) { line, count ->
                if (line == TaskCardLayout.Line.TITLE) Text(n.title, color = ink, style = styles.title, maxLines = count, overflow = TextOverflow.Ellipsis)
                else Text(n.status_text, color = ink, style = styles.status, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
    if (badge != null) {
        val d = (TaskBadgeStyle.DIAMETER * geo.scale).dp
        PhoneBadge(badge, d, Modifier.align(Alignment.TopEnd).offset(d / 2, -d / 2).testTag("graph:card:${n.id}:badge"))
    }
    }
    if (panel && !leaving) GraphPanel(n, { panel = false; openGraphCard(it, onOpen) }) { panel = false }
}

/** The health badge: a circle ringed in the surface colour; amber warns, red acts, gray informs. Decorative (the card label speaks it). */
@Composable
internal fun PhoneBadge(style: TaskBadgeStyle, diameter: androidx.compose.ui.unit.Dp, modifier: Modifier = Modifier) {
    val fill = when (style.level) {
        TaskBadgeStyle.Level.WARN -> Waiting
        TaskBadgeStyle.Level.ACT -> Problem
        TaskBadgeStyle.Level.INFO -> Done
    }
    val mark = style.count?.toString() ?: when (style.icon) {
        TaskBadgeStyle.Icon.ZZZ -> "z"
        TaskBadgeStyle.Icon.HOURGLASS -> "\u231B"
        TaskBadgeStyle.Icon.CLOCK -> "\u23F1"
        TaskBadgeStyle.Icon.REPEAT -> "\u21BB"
        TaskBadgeStyle.Icon.QUESTION -> "?"
        TaskBadgeStyle.Icon.PAUSE -> "\u23F8"
        TaskBadgeStyle.Icon.EXCLAMATION -> "!"
    }
    Box(modifier.size(diameter).clip(androidx.compose.foundation.shape.CircleShape).background(MaterialTheme.colorScheme.surface),
        contentAlignment = androidx.compose.ui.Alignment.Center) {
        Box(Modifier.size(diameter * 0.76f).clip(androidx.compose.foundation.shape.CircleShape).background(fill), contentAlignment = androidx.compose.ui.Alignment.Center) {
            Text(mark, color = Color.White, fontSize = (diameter.value * 0.5f).sp, fontWeight = FontWeight.Bold)
        }
    }
}

/** The label of a board group, worded as the desktop clients do: a pool says it has no dependencies; a cluster over several projects lists them. */
internal fun phoneGroupTitle(g: mason.v1.GraphGroup): String =
    if (g.kind == "pool") "No dependencies \u00B7 ${g.label}"
    else if (g.projects.size > 1) "${g.label}\n${g.projects.joinToString(", ")}" else g.label

/** The group labels a view draws (board layout only). */
internal fun phoneGroupLabels(g: TaskGraphView): List<String> = g.groups.map(::phoneGroupTitle)

/** The priority band labels a view draws (the board's band labels sit outside its group labels). */
internal fun phoneBandLabels(g: TaskGraphView): List<String> =
    g.bands.map { "${it.priority.replaceFirstChar { c -> c.uppercase() }} ${it.count}" }

/** The Auto / Timeline / Board choice as a compact menu; a choice is kept and sent as `Subscribe.graph_layout`. */
@Composable
private fun GraphLayoutMenu(model: MonitorModel) {
    var open by remember { mutableStateOf(false) }
    Box {
        TextButton({ open = true }, Modifier.testTag("graph:layout").semantics { contentDescription = "Graph layout: Auto, Timeline or Board" }) {
            Text(model.graphLayout.title)
        }
        androidx.compose.material3.DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            for (c in GraphLayoutChoice.values()) {
                androidx.compose.material3.DropdownMenuItem(
                    text = { Text(c.title) },
                    onClick = { model.pickGraphLayout(c); open = false },
                    modifier = Modifier.testTag("graph:layout:${c.wire}"),
                )
            }
        }
    }
}

/** The size, layout and orientation controls, above the scrolling graph. */
@Composable
private fun GraphControls(model: MonitorModel) {
    val ink = MaterialTheme.colorScheme.onSurface
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End, verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
        GraphLayoutMenu(model)
        IconButton(model::graphSmaller, Modifier.testTag("graph:smaller"), enabled = model.graphScale > TaskGraphGeometry.SCALES.first()) {
            Text("\u2212", style = MaterialTheme.typography.titleLarge)
        }
        IconButton(model::graphBigger, Modifier.testTag("graph:bigger"), enabled = model.graphScale < TaskGraphGeometry.SCALES.last()) {
            Text("+", style = MaterialTheme.typography.titleLarge)
        }
        IconButton(model::toggleGraphOrientation, Modifier.testTag("graph:rotate").semantics { contentDescription = "Rotate graph" }) {
            Canvas(Modifier.size(20.dp)) {
                val w = 2.dp.toPx()
                rotate(-30f) {
                    drawRoundRect(ink, Offset(size.width * 0.25f, size.height * 0.33f), Size(size.width * 0.5f, size.height * 0.34f),
                        CornerRadius(2.dp.toPx()), style = Stroke(w))
                }
                drawArc(ink, 200f, 120f, false, style = Stroke(w))
            }
        }
    }
}

/**
 * The graph itself: zone headings, edges in one layer, cards on top; shared by the page and Home's
 * miniature. Cards, edges and labels move to their new places (#3764); [connection] is the one the
 * view came over, and nothing moves across a new one.
 */
@Composable
private fun GraphCanvas(g: mason.v1.TaskGraphView, geo: TaskGraphGeometry, connection: Int, onOpen: (Page) -> Unit, modifier: Modifier, tag: String = "graph:canvas", shown: GraphMotion = remember { GraphMotion() }) {
    val density = LocalDensity.current.density
    val edge = edgeColor()
    val sep = MaterialTheme.colorScheme.outlineVariant
    shown.update(g, geo, connection, LocalMotion.current)
    GraphRelayAnimation(shown, shown.relay)
    Box(modifier.graphCanvasBox(shown, geo).testTag(tag)) {
        val zoneKeys = distinctKeys(g.zones.map { it.state })
        g.zones.forEachIndexed { i, z ->
            key(shown.generation, "zone", zoneKeys[i]) {
                val r = geo.zoneRect(z.first_slot, z.last_slot)
                Text("${z.title} ${z.count}", glide(shown, r.minX, r.minY).width(r.width.dp),
                    style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.SemiBold), maxLines = 1,
                    color = MaterialTheme.colorScheme.onSurfaceVariant)
                if (i > 0) {
                    val rule = geo.zoneRule(z.first_slot)
                    Box(glide(shown, rule.minX, rule.minY).size(rule.width.dp, rule.height.dp).background(sep))
                }
            }
        }
        val bandKeys = distinctKeys(g.bands.map { it.priority })
        g.bands.forEachIndexed { i, b ->
            key(shown.generation, "band", bandKeys[i]) {
                val r = geo.bandLabelRect(b)
                Text(phoneBandLabels(g)[i], glide(shown, r.minX, r.minY).width(r.width.dp).testTag("graph:band:${b.priority}"),
                    style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.SemiBold), maxLines = 1, color = MaterialTheme.colorScheme.onSurfaceVariant)
                if (i > 0) {
                    val rule = geo.bandRule(b)
                    Box(glide(shown, rule.minX, rule.minY).size(rule.width.dp, rule.height.dp)
                        .background(if (geo.bandGutter > 0) MaterialTheme.colorScheme.onSurface.copy(alpha = 0.7f) else sep))
                }
            }
        }
        val groupKeys = distinctKeys(g.groups.map { it.kind to it.label })
        g.groups.forEachIndexed { i, grp ->
            key(shown.generation, "group", groupKeys[i]) {
                val r = geo.groupLabelRect(grp)
                Text(phoneGroupTitle(grp), glide(shown, r.minX, r.minY).size(r.width.dp, r.height.dp).testTag("graph:group:$i"),
                    style = MaterialTheme.typography.bodySmall.copy(fontWeight = FontWeight.SemiBold), maxLines = if (geo.vertical) 3 else 6,
                    overflow = TextOverflow.Ellipsis, color = MaterialTheme.colorScheme.onSurfaceVariant)
                if (i > 0 && g.bands.none { it.first_lane == grp.first_lane }) {
                    val rule = geo.groupRule(grp)
                    Box(glide(shown, rule.minX, rule.minY).size(rule.width.dp, rule.height.dp).background(sep).testTag("graph:group-rule:$i"))
                }
            }
        }
        val updates = shown.updates
        Canvas(Modifier.graphCanvasBox(shown, geo)) {
            val d = density
            if (updates == 0) return@Canvas
            for ((alpha, edges) in shown.edgesByAlpha(g.edges, geo)) for (e in edges) {
                val shade = edge.copy(alpha = edge.alpha * alpha)
                val line = Path().apply {
                    moveTo(e.start.x.toFloat() * d, e.start.y.toFloat() * d)
                    val c = e.control
                    if (c != null) quadraticBezierTo(c.x.toFloat() * d, c.y.toFloat() * d, e.end.x.toFloat() * d, e.end.y.toFloat() * d)
                    else lineTo(e.end.x.toFloat() * d, e.end.y.toFloat() * d)
                }
                drawPath(line, shade, style = Stroke(width = 1.5f * d,
                    pathEffect = if (e.isHold) PathEffect.dashPathEffect(floatArrayOf(5f * d, 3f * d)) else null))
                val head = Path().apply {
                    moveTo(e.end.x.toFloat() * d, e.end.y.toFloat() * d)
                    lineTo(e.wingA.x.toFloat() * d, e.wingA.y.toFloat() * d)
                    lineTo(e.wingB.x.toFloat() * d, e.wingB.y.toFloat() * d)
                    close()
                }
                drawPath(head, shade)
            }
        }
        for (c in shown.cards()) {
            // By id alone, so that a card keeps its open panel wherever the view lists it.
            key(c.node.id) {
                val leaving = c.leaving
                val position = c.position
                val alpha = c.alpha
                GraphCardAnimation(shown, c.node.id, position, c.target, alpha, leaving)
                Box(Modifier.offset { IntOffset(position.value.x.dp.roundToPx(), position.value.y.dp.roundToPx()) }
                    // ModulateAlpha: an offscreen layer would cut off the badge, which sticks out of the card.
                    .graphicsLayer { this.alpha = alpha.value; compositingStrategy = CompositingStrategy.ModulateAlpha }
                    .let { if (leaving) it.clearAndSetSemantics {}.noInput() else it }) {
                    Card(c.node, geo, shown, leaving, if (leaving) ({}) else onOpen)
                }
            }
        }
    }
}

/** The screen's scroll, for a page that keeps its place in it; null where the page is not in one. */
internal val LocalPageScroll = compositionLocalOf<ScrollState?> { null }

/** How far the screen, scrolled to [page] px, is into a canvas that starts at [canvasTop]; 0 above it. */
internal fun phoneCanvasScroll(page: Int, canvasTop: Int): Int = (page - canvasTop).coerceAtLeast(0)

/** The screen scroll that is [into] px into the canvas; a screen still above the canvas stays where it is. */
internal fun phonePageScroll(page: Int, canvasTop: Int, into: Int): Int =
    if (into <= 0 && page <= canvasTop) page else canvasTop + into

/** The full page: controls, then the graph scrolling sideways (the screen scrolls it down): zone headings, edges in one layer, cards on top. */
@Composable
fun GraphPage(model: MonitorModel, onOpen: (Page) -> Unit) {
    val g = model.taskGraph
    val density = LocalDensity.current.density
    val fontScale0 = LocalDensity.current.fontScale.toDouble()
    val scroll = remember { ScrollState(0) }
    val vertical = model.graphVertical
    val scale = model.graphScale
    var placed by remember { mutableStateOf(false) }
    TextButton({ onOpen(Page.Timeline) }, Modifier.padding(horizontal = 8.dp).testTag("graph:timeline")) { Text("Timeline") }
    // The opening scroll is for the first view; a later rotate or size change keeps its place (#3766).
    LaunchedEffect(g != null) {
        if (g == null || placed) return@LaunchedEffect
        placed = true
        // Vertical starts at the top (Queued); the page's own scroll handles the rest.
        if (vertical) return@LaunchedEffect
        val slot = g.openingSlot() ?: return@LaunchedEffect
        scroll.scrollTo((TaskGraphGeometry.of(g, scale, false, fontScale0, TaskCardSize.fromLegacyScale(scale)).slotOffset(slot) * density).toInt())
    }
    if (g == null) {
        PhoneViewLoading(model, AwaitedView.TaskGraph)
        return
    }
    if (g.nodes.isEmpty()) {
        Text("Nothing to show", Modifier.padding(16.dp).testTag("graph:empty"), color = MaterialTheme.colorScheme.onSurfaceVariant)
        return
    }
    val fontScale = LocalDensity.current.fontScale.toDouble()
    val geo = remember(g, scale, vertical, fontScale) { TaskGraphGeometry.of(g, scale, vertical, fontScale, TaskCardSize.fromLegacyScale(scale)) }
    GraphControls(model)
    val shown = remember { GraphMotion() }
    shown.update(g, geo, model.taskGraphFrom, LocalMotion.current)
    // The screen's own scroll is the graph's way down; [canvasTop] is where the canvas starts in it.
    val page = LocalPageScroll.current
    var canvasTop by remember { mutableStateOf(0) }
    KeepAnchor(shown, geo,
        viewport = { GPoint(scroll.viewportSize / density.toDouble(), 0.0) },
        read = { GPoint(scroll.value / density.toDouble(), phoneCanvasScroll(page?.value ?: 0, canvasTop) / density.toDouble()) },
        write = {
            scroll.scrollTo((it.x * density).roundToInt())
            page?.scrollTo(phonePageScroll(page.value, canvasTop, (it.y * density).roundToInt()))
        })
    GraphCanvas(g, geo, model.taskGraphFrom, onOpen,
        Modifier.onGloballyPositioned { canvasTop = it.positionInParent().y.roundToInt() }.horizontalScroll(scroll), shown = shown)
    if (g.hidden_history > 0) {
        Text("${g.hidden_history} older landed or failed tasks not shown", Modifier.padding(16.dp).testTag("graph:hidden"),
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** The height of Home's mini graph in dp: two xs lanes, the heading row and the scroll margin (the same 180 as the desktop monitors). */
const val MINI_GRAPH_HEIGHT = 180

/**
 * Home's miniature of the task graph: the real graph at card size XS, always horizontal, in a fixed-height
 * two-way scroll area that opens on the first running card. A tap on a card opens the task; the arrow
 * beside it opens the full page, so touch scrolling never does.
 */
@Composable
fun MiniTaskGraph(model: MonitorModel, onOpen: (Page) -> Unit) {
    val g = model.taskGraph
    val density = LocalDensity.current.density
    val horizontal = remember { ScrollState(0) }
    val down = remember { ScrollState(0) }
    Row(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        if (g == null) {
            Box(Modifier.weight(1f).testTag("home:graph-strip")) { PhoneViewLoading(model, AwaitedView.TaskGraph, modifier = Modifier) }
        } else if (g.nodes.isEmpty()) {
            Text("Task graph: nothing to show", Modifier.weight(1f).testTag("home:graph-strip"),
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        } else {
            val fontScale = LocalDensity.current.fontScale.toDouble()
            val geo = remember(g, fontScale) { TaskGraphGeometry.of(g, 0.75, false, fontScale, TaskCardSize.XS) }
            LaunchedEffect(g.openingSlot()) {
                val slot = g.openingSlot() ?: return@LaunchedEffect
                val x = geo.slotOffset(slot) * density
                snapshotFlow { horizontal.maxValue }.first { it > 0 || x <= 0 }
                horizontal.scrollTo(x.toInt())
            }
            Box(Modifier.weight(1f).height(MINI_GRAPH_HEIGHT.dp).verticalScroll(down).horizontalScroll(horizontal)
                .testTag("home:graph-strip")) {
                GraphCanvas(g, geo, model.taskGraphFrom, onOpen, Modifier, "home:graph-canvas")
            }
        }
        IconButton({ onOpen(Page.Graph) }, Modifier.testTag("home:graph-open")) {
            Text("\u203A", Modifier.semantics { contentDescription = "Open task graph" }, style = MaterialTheme.typography.titleLarge)
        }
    }
}
