// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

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
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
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
import androidx.compose.ui.unit.sp
import mason.monitor.*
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

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Card(n: GraphNode, geo: TaskGraphGeometry, onOpen: (Page) -> Unit) {
    val ink = Color.White
    val layout = TaskGraphGeometry.cardLayout(geo.scale, TaskGraphGeometry.titleLinesNeeded(n.title, geo.scale), n.status_text.isNotEmpty(), false)
    var panel by remember { mutableStateOf(false) }
    val badge = TaskBadgeStyle.of(n.badge)
    Box {
    Column(
        Modifier.size(geo.cardWidth.dp, geo.cardHeight.dp)
            .clip(RoundedCornerShape(6.dp)).background(tone(n.status))
            .combinedClickable(onLongClick = { panel = true }) { openGraphCard(n.id, onOpen) }
            .clipToBounds()
            .padding(start = 6.dp, top = 4.dp, end = 6.dp)
            .testTag("graph:card:${n.id}")
            .semantics { contentDescription = "${n.key} ${n.title}. ${n.status_text}" + (badge?.let { " ${it.spoken}." } ?: "") },
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(n.key, color = ink, fontSize = 11.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
            Text(n.project, color = ink, fontSize = 9.sp, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
        }
        if (layout.titleLines > 0) Text(n.title, color = ink, fontSize = 10.sp, maxLines = layout.titleLines, overflow = TextOverflow.Ellipsis)
        if (layout.showStatus) Text(n.status_text, color = ink, fontSize = 10.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
    if (badge != null) {
        val d = (TaskBadgeStyle.DIAMETER * geo.scale).dp
        PhoneBadge(badge, d, Modifier.align(Alignment.TopEnd).offset(d / 2, -d / 2).testTag("graph:card:${n.id}:badge"))
    }
    }
    if (panel) GraphPanel(n, { panel = false; openGraphCard(it, onOpen) }) { panel = false }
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

/** The size and orientation controls, above the scrolling graph. */
@Composable
private fun GraphControls(model: MonitorModel) {
    val ink = MaterialTheme.colorScheme.onSurface
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End, verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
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

/** The full page: controls, then the graph scrolling sideways (the screen scrolls it down): zone headings, edges in one layer, cards on top. */
@Composable
fun GraphPage(model: MonitorModel, onOpen: (Page) -> Unit) {
    val g = model.taskGraph
    val density = LocalDensity.current.density
    val scroll = remember { ScrollState(0) }
    val vertical = model.graphVertical
    val scale = model.graphScale
    var placed by remember { mutableStateOf(false) }
    LaunchedEffect(g != null, vertical) {
        if (g == null) return@LaunchedEffect
        // Vertical starts at the top (Queued); the page's own scroll handles the rest.
        if (vertical || placed) return@LaunchedEffect
        placed = true
        val slot = g.openingSlot() ?: return@LaunchedEffect
        scroll.scrollTo((TaskGraphGeometry.of(g, scale, false).slotOffset(slot) * density).toInt())
    }
    if (g == null || g.nodes.isEmpty()) {
        Text("Nothing to show", Modifier.padding(16.dp).testTag("graph:empty"), color = MaterialTheme.colorScheme.onSurfaceVariant)
        return
    }
    val geo = remember(g, scale, vertical) { TaskGraphGeometry.of(g, scale, vertical) }
    val edge = edgeColor()
    val sep = MaterialTheme.colorScheme.outlineVariant
    GraphControls(model)
    Box(Modifier.horizontalScroll(scroll).size(geo.canvasWidth.dp, geo.canvasHeight.dp).testTag("graph:canvas")) {
        g.zones.forEachIndexed { i, z ->
            val r = geo.zoneRect(z.first_slot, z.last_slot)
            Text("${z.title} ${z.count}", Modifier.offset(r.minX.dp, r.minY.dp).width(r.width.dp),
                fontSize = 12.sp, fontWeight = FontWeight.SemiBold, maxLines = 1,
                color = MaterialTheme.colorScheme.onSurfaceVariant)
            if (i > 0) {
                val rule = geo.zoneRule(z.first_slot)
                Box(Modifier.offset(rule.minX.dp, rule.minY.dp).size(rule.width.dp, rule.height.dp).background(sep))
            }
        }
        Canvas(Modifier.size(geo.canvasWidth.dp, geo.canvasHeight.dp)) {
            val d = density
            for (e in geo.edges(g)) {
                val line = Path().apply {
                    moveTo(e.start.x.toFloat() * d, e.start.y.toFloat() * d)
                    val c = e.control
                    if (c != null) quadraticBezierTo(c.x.toFloat() * d, c.y.toFloat() * d, e.end.x.toFloat() * d, e.end.y.toFloat() * d)
                    else lineTo(e.end.x.toFloat() * d, e.end.y.toFloat() * d)
                }
                drawPath(line, edge, style = Stroke(width = 1.5f * d,
                    pathEffect = if (e.isHold) PathEffect.dashPathEffect(floatArrayOf(5f * d, 3f * d)) else null))
                val head = Path().apply {
                    moveTo(e.end.x.toFloat() * d, e.end.y.toFloat() * d)
                    lineTo(e.wingA.x.toFloat() * d, e.wingA.y.toFloat() * d)
                    lineTo(e.wingB.x.toFloat() * d, e.wingB.y.toFloat() * d)
                    close()
                }
                drawPath(head, edge)
            }
        }
        for (n in g.nodes) {
            val r = geo.cardRect(n)
            Box(Modifier.offset(r.minX.dp, r.minY.dp)) { Card(n, geo, onOpen) }
        }
    }
    if (g.hidden_history > 0) {
        Text("${g.hidden_history} older landed or failed tasks not shown", Modifier.padding(16.dp).testTag("graph:hidden"),
            style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
    }
}

/** The condensed graph under Home's status line; it reads only the graph. */
@Composable
fun GraphStrip(model: MonitorModel, open: () -> Unit) {
    val g = model.taskGraph
    val density = LocalDensity.current.density
    val edge = edgeColor().copy(alpha = 0.6f)
    Row(Modifier.fillMaxWidth().clickable(onClick = open).padding(horizontal = 16.dp, vertical = 4.dp)
        .testTag("home:graph-strip"), verticalAlignment = androidx.compose.ui.Alignment.CenterVertically) {
        if (g == null || g.nodes.isEmpty()) {
            Text("Task graph: nothing to show", Modifier.weight(1f).heightIn(min = TaskGraphStrip.HEIGHT.dp),
                style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        } else {
            Canvas(Modifier.weight(1f).height(TaskGraphStrip.HEIGHT.dp)
                .semantics { contentDescription = "Task graph, ${g.nodes.size} tasks" }) {
                val s = TaskGraphStrip.of(g, size.width.toDouble() / density)
                for (seg in s.segments(g)) {
                    val a = seg.from
                    val b = seg.to
                    drawLine(edge, Offset(a.x.toFloat() * density, a.y.toFloat() * density),
                        Offset(b.x.toFloat() * density, b.y.toFloat() * density), strokeWidth = density,
                        pathEffect = if (seg.isHold) PathEffect.dashPathEffect(floatArrayOf(2f * density, 2f * density)) else null)
                }
                for (n in g.nodes) {
                    val r = s.rect(n)
                    drawRoundRect(tone(n.status), Offset(r.x.toFloat() * density, r.y.toFloat() * density),
                        Size(r.width.toFloat() * density, r.height.toFloat() * density), CornerRadius(2f * density))
                }
            }
        }
        Text("›", Modifier.padding(start = 8.dp).semantics { contentDescription = "Open task graph" },
            style = MaterialTheme.typography.titleLarge)
    }
}
