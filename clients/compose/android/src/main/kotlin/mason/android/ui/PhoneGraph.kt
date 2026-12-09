// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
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

@Composable
private fun Card(n: GraphNode, showProject: Boolean, onOpen: (Page) -> Unit) {
    val ink = Color.White
    Column(
        Modifier.size(TaskGraphGeometry.CARD_WIDTH.dp, TaskGraphGeometry.CARD_HEIGHT.dp)
            .clip(RoundedCornerShape(6.dp)).background(tone(n.status))
            .clickable { openGraphCard(n.id, onOpen) }
            .padding(start = 6.dp, top = 4.dp, end = 6.dp)
            .testTag("graph:card:${n.id}")
            .semantics { contentDescription = "${n.key} ${n.title}. ${n.status_text}" },
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(n.key, color = ink, fontSize = 11.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
            if (showProject) Text(n.project, color = ink, fontSize = 9.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
        }
        Text(n.title, color = ink, fontSize = 10.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
}

/** The full page: sideways scrolling, zone headings, edges in one layer, cards on top. */
@Composable
fun GraphPage(model: MonitorModel, onOpen: (Page) -> Unit) {
    val g = model.taskGraph
    val density = LocalDensity.current.density
    val scroll = remember { ScrollState(0) }
    var placed by remember { mutableStateOf(false) }
    LaunchedEffect(g != null) {
        if (g == null || placed) return@LaunchedEffect
        placed = true
        val slot = g.openingSlot() ?: return@LaunchedEffect
        scroll.scrollTo(((TaskGraphGeometry.MARGIN + slot * TaskGraphGeometry.SLOT_PITCH) * density).toInt())
    }
    if (g == null || g.nodes.isEmpty()) {
        Text("Nothing to show", Modifier.padding(16.dp).testTag("graph:empty"), color = MaterialTheme.colorScheme.onSurfaceVariant)
        return
    }
    val geo = remember(g) { TaskGraphGeometry.of(g) }
    val showProject = remember(g) { g.nodes.map { it.project }.toSet().size > 1 }
    val edge = edgeColor()
    val sep = MaterialTheme.colorScheme.outlineVariant
    Box(Modifier.horizontalScroll(scroll).size(geo.canvasWidth.dp, geo.canvasHeight.dp).testTag("graph:canvas")) {
        g.zones.forEachIndexed { i, z ->
            val r = geo.zoneRect(z.first_slot, z.last_slot)
            Text("${z.title} ${z.count}", Modifier.offset(r.minX.dp, r.minY.dp).width(r.width.dp),
                fontSize = 12.sp, fontWeight = FontWeight.SemiBold, maxLines = 1,
                color = MaterialTheme.colorScheme.onSurfaceVariant)
            if (i > 0) {
                Box(Modifier.offset(geo.separatorX(z.first_slot).dp, TaskGraphGeometry.MARGIN.dp)
                    .size(1.dp, (geo.canvasHeight - TaskGraphGeometry.MARGIN).dp).background(sep))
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
                drawPath(line, edge, style = Stroke(width = 1.5f * d))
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
            Box(Modifier.offset(r.minX.dp, r.minY.dp)) { Card(n, showProject, onOpen) }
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
                for ((a, b) in s.segments(g)) {
                    drawLine(edge, Offset(a.x.toFloat() * density, a.y.toFloat() * density),
                        Offset(b.x.toFloat() * density, b.y.toFloat() * density), strokeWidth = density)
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
