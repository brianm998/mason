// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.isCtrlPressed
import androidx.compose.ui.input.pointer.onPointerEvent
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import mason.monitor.*

/** The test tags of the Timeline page, shared with the tests. */
object TimelineTags {
    const val PAGE = "timeline:page"
    const val EMPTY = "timeline:empty"
    const val AXIS = "timeline:axis"
    const val NOW_LINE = "timeline:now-line"
    const val NOW = "timeline:now"
    const val HOVER = "timeline:hover"
    const val SHOW_ALL = "timeline:show-all"
    fun span(ms: Long) = "timeline:span:$ms"
    fun state(s: String) = "timeline:state:$s"
    fun segment(task: Long, state: String) = "timeline:segment:$task:$state"
    fun badge(task: Long) = "timeline:badge:$task"
    fun tick(task: Long) = "timeline:tick:$task"
}

/** The legend, which is the filter: a chip per state with its swatch and a check mark; "Show all" resets it. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun TimelineLegend(model: MonitorModel) {
    val theme = LocalTheme.current
    FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        for (s in TimelineGeometry.barStates) {
            val on = s !in model.timelineHidden
            Row(
                Modifier.clip(RoundedCornerShape(theme.radius)).clickable { model.toggleTimelineState(s) }
                    .semantics { contentDescription = "${TimelineGeometry.stateName(s)}, ${if (on) "shown" else "hidden"}" }
                    .testTag(TimelineTags.state(s)).padding(4.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                Text(if (on) "☑" else "☐", style = theme.body(color = if (on) theme.accent else theme.muted))
                Box(Modifier.size(12.dp).clip(RoundedCornerShape(3.dp)).background(theme.stateColor(s)))
                Text(TimelineGeometry.stateName(s), style = theme.body(color = if (on) theme.text else theme.muted))
            }
        }
        Text("Show all", style = theme.body(color = theme.accent),
            modifier = Modifier.clickable { model.showAllTimelineStates() }.padding(4.dp).testTag(TimelineTags.SHOW_ALL))
    }
}

/** The page: a span picker and the legend on top, a time axis, then one row per packed lane. [fixedNowMs] is for tests. */
@Composable
fun TimelinePage(model: MonitorModel, fixedNowMs: Long? = null) {
    val theme = LocalTheme.current
    var now by remember { mutableStateOf(fixedNowMs ?: model.daemonNow()) }
    if (fixedNowMs == null) {
        LaunchedEffect(Unit) { while (true) { now = model.daemonNow(); delay(30_000) } }
    }
    Column(Modifier.fillMaxSize().testTag(TimelineTags.PAGE).padding(theme.spacingLarge), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            Text("Timeline", style = theme.title())
            for (c in TimelineRules.spans) {
                val on = c.ms == model.timelineSpanMs
                Text(c.label, style = theme.body(if (on) FontWeight.SemiBold else FontWeight.Normal, if (on) theme.text else theme.muted),
                    modifier = Modifier.clip(RoundedCornerShape(theme.radius)).background(if (on) theme.surface else theme.background)
                        .border(1.dp, theme.border, RoundedCornerShape(theme.radius))
                        .clickable { model.setTimelineSpan(c.ms) }.padding(horizontal = 8.dp, vertical = 4.dp)
                        .testTag(TimelineTags.span(c.ms)))
            }
        }
        TimelineLegend(model)
        TimelineBody(model, now)
    }
}

@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun ColumnScope.TimelineBody(model: MonitorModel, now: Long) {
    val theme = LocalTheme.current
    val v = model.timeline
    val span = model.timelineSpanMs
    val from = if (now > span) now - span else 0L
    val layout = remember(v, model.timelineHidden, from, now) {
        v?.let { TimelineGeometry.layout(it, model.timelineVisible, from, now, TimelineRules.tzOffsetMs(now)) }
    }
    if (v == null) {
        Text("Loading…", style = theme.body(color = theme.muted), modifier = Modifier.testTag("timeline:loading"))
        return
    }
    if (layout == null || layout.isEmpty) {
        Text(TimelineRules.emptyText(span), style = theme.body(color = theme.muted), modifier = Modifier.testTag(TimelineTags.EMPTY))
        return
    }
    var zoom by remember { mutableStateOf(1.0) }
    var hover by remember { mutableStateOf("") }
    val scroll = rememberScrollState()
    var pinned by remember { mutableStateOf(true) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(scroll) { snapshotFlow { scroll.value }.collect { pinned = scroll.value >= scroll.maxValue - 4 } }
    LaunchedEffect(zoom, layout.nowMs) {
        if (pinned) { snapshotFlow { scroll.maxValue }.first { it > 0 || zoom <= 1.0 }; scroll.scrollTo(scroll.maxValue) }
    }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Text("+", style = theme.title(), modifier = Modifier.clickable { zoom = TimelineRules.clamp(zoom * 1.5) }.padding(horizontal = 8.dp).testTag("timeline:zoom-in")
            .semantics { contentDescription = "Zoom in" })
        Text("−", style = theme.title(), modifier = Modifier.clickable { zoom = TimelineRules.clamp(zoom / 1.5) }.padding(horizontal = 8.dp).testTag("timeline:zoom-out")
            .semantics { contentDescription = "Zoom out" })
        if (!pinned) {
            Text("Now", style = theme.body(color = theme.accent), modifier = Modifier.clickable { scope.launch { scroll.animateScrollTo(scroll.maxValue) } }.padding(4.dp).testTag(TimelineTags.NOW))
        }
        Text(hover.ifEmpty { "Hover a bar for its task, state and length; click it to open the task." }, style = theme.small(),
            modifier = Modifier.testTag(TimelineTags.HOVER))
    }
    BoxWithConstraints(Modifier.fillMaxWidth().weight(1f).onPointerEvent(PointerEventType.Scroll) { e ->
        if (e.keyboardModifiers.isCtrlPressed) {
            val dy = e.changes.firstOrNull()?.scrollDelta?.y ?: 0f
            zoom = TimelineRules.clamp(zoom * if (dy < 0) 1.25 else 0.8)
        }
    }) {
        val width = (maxWidth.value * zoom).dp
        val rowH = (22 * theme.scale).dp
        val gap = 4.dp
        Column(Modifier.verticalScroll(rememberScrollState())) {
            Column(Modifier.horizontalScroll(scroll)) {
                Axis(layout, width)
                Box(Modifier.width(width).height((rowH + gap) * layout.rows.size)) {
                    layout.rows.forEachIndexed { i, row ->
                        Box(Modifier.offset(y = (rowH + gap) * i).width(width).height(rowH)) {
                            for (s in row.segments) Segment(model, s, width, rowH) { hover = it }
                            for (b in row.badges) Badge(model, v, b, width, rowH) { hover = it }
                            for (t in row.ticks) Tick(model, t, width, rowH) { hover = it }
                        }
                    }
                    Box(Modifier.offset(x = width - 1.5.dp).width(1.5.dp).fillMaxHeight().background(theme.accent).testTag(TimelineTags.NOW_LINE))
                }
            }
        }
    }
    v.hidden.takeIf { it > 0 }?.let { Text("$it older tasks not shown", style = theme.body(color = theme.muted), modifier = Modifier.testTag("timeline:hidden")) }
}

@Composable
private fun Axis(layout: TimelineGeometry.Layout, width: androidx.compose.ui.unit.Dp) {
    val theme = LocalTheme.current
    Box(Modifier.width(width).height((20 * theme.scale).dp).testTag(TimelineTags.AXIS)) {
        for (t in layout.ticks) {
            val x = width * t.x.toFloat()
            Box(Modifier.offset(x = x).width(1.dp).fillMaxHeight().background(theme.border))
            Text(TimelineRules.axisLabel(t), style = theme.small(), maxLines = 1, softWrap = false, modifier = Modifier.offset(x = x + 2.dp))
        }
    }
}

@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun Segment(model: MonitorModel, s: TimelineGeometry.Segment, width: androidx.compose.ui.unit.Dp, height: androidx.compose.ui.unit.Dp, hover: (String) -> Unit) {
    val theme = LocalTheme.current
    val w = maxOf(1.dp, width * (s.x1 - s.x0).toFloat())
    val text = TimelineGeometry.hover(s, TimelineRules::clock)
    Box(
        Modifier.offset(x = width * s.x0.toFloat()).width(w).height(height).clip(RoundedCornerShape(4.dp)).background(theme.stateColor(s.state))
            .onPointerEvent(PointerEventType.Enter) { hover(text) }
            .onPointerEvent(PointerEventType.Exit) { hover("") }
            .clickable { model.go(Page.Task(s.taskId)) }
            .semantics { contentDescription = text }
            .testTag(TimelineTags.segment(s.taskId, s.state)),
    ) {
        if (s.first && TimelineRules.keyFits(s.key, w.value.toDouble(), theme.scale)) {
            Text(s.key, style = theme.small(FontWeight.SemiBold, androidx.compose.ui.graphics.Color.White), maxLines = 1, softWrap = false,
                modifier = Modifier.padding(start = 4.dp).align(Alignment.CenterStart))
        }
    }
}

@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun Badge(model: MonitorModel, v: mason.v1.TimelineView, b: TimelineGeometry.Mark, width: androidx.compose.ui.unit.Dp, height: androidx.compose.ui.unit.Dp, hover: (String) -> Unit) {
    val title = v.tasks.firstOrNull { it.id == b.taskId }?.title.orEmpty()
    val text = TimelineGeometry.hoverBadge(b, title, TimelineRules::clock)
    val bitmap = remember { Mascot.icon("landed", 20, scale = 3) }
    Box(
        Modifier.offset(x = width * b.x.toFloat() + 1.dp).size(height)
            .onPointerEvent(PointerEventType.Enter) { hover(text) }
            .onPointerEvent(PointerEventType.Exit) { hover("") }
            .clickable { model.go(Page.Task(b.taskId)) }
            .semantics { contentDescription = "${b.key} landed" }
            .testTag(TimelineTags.badge(b.taskId)),
    ) {
        if (bitmap != null) Image(bitmap, contentDescription = null, modifier = Modifier.fillMaxSize())
        else Text("\u2713", style = LocalTheme.current.body(color = LocalTheme.current.ok))
    }
}

@OptIn(ExperimentalComposeUiApi::class)
@Composable
private fun Tick(model: MonitorModel, t: TimelineGeometry.Mark, width: androidx.compose.ui.unit.Dp, height: androidx.compose.ui.unit.Dp, hover: (String) -> Unit) {
    val text = TimelineGeometry.hoverTick(t, TimelineRules::clock)
    Box(
        Modifier.offset(x = width * t.x.toFloat() - 1.dp).width(2.dp).height(height).background(LocalTheme.current.muted)
            .onPointerEvent(PointerEventType.Enter) { hover(text) }
            .onPointerEvent(PointerEventType.Exit) { hover("") }
            .semantics { contentDescription = text }
            .testTag(TimelineTags.tick(t.taskId)),
    )
}
