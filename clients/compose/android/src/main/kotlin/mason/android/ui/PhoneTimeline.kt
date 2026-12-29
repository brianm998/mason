// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import mason.MasonTokens as T
import mason.monitor.*

/** The state's bar colour from the `state_*` tokens (light or dark). */
internal fun timelineStateColor(state: String, dark: Boolean): Color {
    val hex = if (dark) when (state) {
        "queued" -> T.colorDarkStateQueued; "exploring" -> T.colorDarkStateExploring; "developing" -> T.colorDarkStateDeveloping
        "testing" -> T.colorDarkStateTesting; "review" -> T.colorDarkStateReview; "landing" -> T.colorDarkStateLanding
        "needs_attention" -> T.colorDarkStateNeedsAttention; "failed" -> T.colorDarkStateFailed
        "proposed" -> T.colorDarkStateProposed; "deferred" -> T.colorDarkStateDeferred; else -> T.colorDarkTextMuted
    } else when (state) {
        "queued" -> T.colorLightStateQueued; "exploring" -> T.colorLightStateExploring; "developing" -> T.colorLightStateDeveloping
        "testing" -> T.colorLightStateTesting; "review" -> T.colorLightStateReview; "landing" -> T.colorLightStateLanding
        "needs_attention" -> T.colorLightStateNeedsAttention; "failed" -> T.colorLightStateFailed
        "proposed" -> T.colorLightStateProposed; "deferred" -> T.colorLightStateDeferred; else -> T.colorLightTextMuted
    }
    return Color(("FF" + hex.removePrefix("#")).toLong(16))
}

/**
 * The phone's Timeline page (#2622): the same layout as the desktop page (`TimelineGeometry` in core). A tap on a
 * bar shows its text (task, state, length) in the line above; a long press or a double tap opens the task; two
 * fingers zoom with the right edge pinned to now; the legend wraps.
 */
@OptIn(ExperimentalLayoutApi::class, ExperimentalFoundationApi::class)
@Composable
fun TimelinePage(model: MonitorModel, onOpen: (Page) -> Unit, fixedNowMs: Long? = null) {
    val dark = isSystemInDarkTheme()
    var now by remember { mutableStateOf(fixedNowMs ?: model.daemonNow()) }
    if (fixedNowMs == null) LaunchedEffect(Unit) { while (true) { now = model.daemonNow(); delay(30_000) } }
    Column(Modifier.fillMaxWidth().padding(12.dp).testTag("timeline:page"), verticalArrangement = Arrangement.spacedBy(8.dp)) {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            for (c in TimelineRules.spans) {
                val on = c.ms == model.timelineSpanMs
                TextButton({ model.setTimelineSpan(c.ms) }, Modifier.testTag("timeline:span:${c.ms}")) {
                    Text(c.label, color = if (on) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            for (s in TimelineGeometry.barStates) {
                val on = s !in model.timelineHidden
                Row(Modifier.clip(RoundedCornerShape(6.dp)).clickable { model.toggleTimelineState(s) }
                    .semantics { contentDescription = "${TimelineGeometry.stateName(s)}, ${if (on) "shown" else "hidden"}" }
                    .testTag("timeline:state:$s").padding(horizontal = 6.dp, vertical = 8.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                    Text(if (on) "☑" else "☐", color = if (on) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.onSurfaceVariant)
                    Box(Modifier.size(12.dp).clip(RoundedCornerShape(3.dp)).background(timelineStateColor(s, dark)))
                    Text(TimelineGeometry.stateName(s), style = MaterialTheme.typography.bodySmall)
                }
            }
            TextButton({ model.showAllTimelineStates() }, Modifier.testTag("timeline:show-all")) { Text("Show all") }
        }
        TimelineBody(model, onOpen, now, dark)
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun TimelineBody(model: MonitorModel, onOpen: (Page) -> Unit, now: Long, dark: Boolean) {
    val v = model.timeline
    val span = model.timelineSpanMs
    val from = if (now > span) now - span else 0L
    val layout = remember(v, model.timelineHidden, from, now) {
        v?.let { TimelineGeometry.layout(it, model.timelineVisible, from, now, TimelineRules.tzOffsetMs(now)) }
    }
    if (v == null) { PhoneViewLoading(model, AwaitedView.Timeline, modifier = Modifier); return }
    if (layout == null || layout.isEmpty) {
        Text(TimelineRules.emptyText(span), Modifier.testTag("timeline:empty"), color = MaterialTheme.colorScheme.onSurfaceVariant)
        return
    }
    var zoom by remember { mutableStateOf(1.0) }
    var shown by remember { mutableStateOf("") }
    val scroll = rememberScrollState()
    val scope = rememberCoroutineScope()
    var pinned by remember { mutableStateOf(true) }
    LaunchedEffect(scroll) { snapshotFlow { scroll.value }.collect { pinned = scroll.value >= scroll.maxValue - 4 } }
    LaunchedEffect(zoom, layout.nowMs) {
        if (pinned) { snapshotFlow { scroll.maxValue }.first { it > 0 || zoom <= 1.0 }; scroll.scrollTo(scroll.maxValue) }
    }
    Row(verticalAlignment = Alignment.CenterVertically) {
        TextButton({ zoom = TimelineRules.clamp(zoom / 1.5) }, Modifier.testTag("timeline:zoom-out")) { Text("−") }
        TextButton({ zoom = TimelineRules.clamp(zoom * 1.5) }, Modifier.testTag("timeline:zoom-in")) { Text("+") }
        if (!pinned) TextButton({ scope.launch { scroll.animateScrollTo(scroll.maxValue) } }, Modifier.testTag("timeline:now")) { Text("Now") }
    }
    Text(shown.ifEmpty { "Tap a bar for its task, state and length; long press to open the task." }, Modifier.testTag("timeline:hover"),
        style = MaterialTheme.typography.bodySmall)
    BoxWithConstraints(Modifier.fillMaxWidth().pointerInput(Unit) {
        // Two fingers zoom; one finger is left to the scroll.
        awaitEachGesture {
            awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
            do {
                val e = awaitPointerEvent(PointerEventPass.Initial)
                if (e.changes.size >= 2) {
                    val z = e.calculateZoom()
                    if (z != 1f) { zoom = TimelineRules.clamp(zoom * z); e.changes.forEach { it.consume() } }
                }
            } while (e.changes.any { it.pressed })
        }
    }) {
        val width = (maxWidth.value * zoom).dp
        val rowH = 30.dp
        val gap = 4.dp
        Column(Modifier.horizontalScroll(scroll)) {
            Box(Modifier.width(width).height(20.dp).testTag("timeline:axis")) {
                for (t in layout.ticks) {
                    val x = width * t.x.toFloat()
                    Box(Modifier.offset(x = x).width(1.dp).fillMaxHeight().background(MaterialTheme.colorScheme.outlineVariant))
                    Text(TimelineRules.axisLabel(t), Modifier.offset(x = x + 2.dp), style = MaterialTheme.typography.labelSmall, maxLines = 1, softWrap = false)
                }
            }
            Box(Modifier.width(width).height((rowH + gap) * layout.rows.size)) {
                layout.rows.forEachIndexed { i, row ->
                    Box(Modifier.offset(y = (rowH + gap) * i).width(width).height(rowH)) {
                        for (s in row.segments) {
                            val text = TimelineGeometry.hover(s, TimelineRules::clock)
                            val w = maxOf(2.dp, width * (s.x1 - s.x0).toFloat())
                            Box(Modifier.offset(x = width * s.x0.toFloat()).width(w).height(rowH).clip(RoundedCornerShape(4.dp))
                                .background(timelineStateColor(s.state, dark))
                                .combinedClickable(onClick = { shown = text },
                                    onDoubleClick = { onOpen(Page.Task(s.taskId)) }, onLongClick = { onOpen(Page.Task(s.taskId)) })
                                .semantics { contentDescription = text }.testTag("timeline:segment:${s.taskId}:${s.state}")) {
                                if (s.first && TimelineRules.keyFits(s.key, w.value.toDouble(), 1.0)) {
                                    Text(s.key, Modifier.padding(start = 4.dp).align(Alignment.CenterStart), color = Color.White,
                                        style = MaterialTheme.typography.labelSmall, maxLines = 1, softWrap = false)
                                }
                            }
                        }
                        for (b in row.badges) {
                            val title = v.tasks.firstOrNull { it.id == b.taskId }?.title.orEmpty()
                            val text = TimelineGeometry.hoverBadge(b, title, TimelineRules::clock)
                            Box(Modifier.offset(x = width * b.x.toFloat() + 1.dp).size(rowH)
                                .combinedClickable(onClick = { shown = text }, onDoubleClick = { onOpen(Page.Task(b.taskId)) }, onLongClick = { onOpen(Page.Task(b.taskId)) })
                                .semantics { contentDescription = "${b.key} landed" }.testTag("timeline:badge:${b.taskId}"),
                                contentAlignment = Alignment.Center) { Text("✓", color = MaterialTheme.colorScheme.primary) }
                        }
                        for (t in row.ticks) {
                            Box(Modifier.offset(x = width * t.x.toFloat() - 1.dp).width(2.dp).height(rowH)
                                .background(MaterialTheme.colorScheme.onSurfaceVariant).testTag("timeline:tick:${t.taskId}"))
                        }
                    }
                }
                Box(Modifier.offset(x = width - 1.5.dp).width(1.5.dp).fillMaxHeight().background(MaterialTheme.colorScheme.primary).testTag("timeline:now-line"))
            }
        }
    }
    v.hidden.takeIf { it > 0 }?.let { Text("$it older tasks not shown", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
}
