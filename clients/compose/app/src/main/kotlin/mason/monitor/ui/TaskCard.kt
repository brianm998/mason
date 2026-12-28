// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.SnapSpec
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.ExperimentalComposeUiApi
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.input.pointer.PointerEventType
import androidx.compose.ui.input.pointer.onPointerEvent
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import kotlinx.coroutines.delay
import mason.monitor.*
import mason.v1.GraphNode

/** The graph's hold on a card's box while its size changes (#3766): [box] sizes it, [fade] is for its lines. */
internal class CardResize(val box: Modifier, val fade: FiniteAnimationSpec<Float>)

/**
 * Task #2217 (mirror of the Swift `TaskCard`, #2216): the one task card. Filled with the status colour, text
 * in the canvas colour, the progress bar along the bottom, the health badge in the corner. The first line is
 * the key and the project; what else shows is [TaskCardLayout.fit]'s answer for the size and the width.
 *
 * Two layouts: fixed ([width] null: exactly the size's box, for the graph) and fluid (a given width, the
 * height from the lines that fit it, for lists). An optional [accessory] sits under the card for a view's own
 * controls. A click opens the task page; links inside open their own targets. With a [node] the hover panel
 * opens below the card.
 *
 * Task #2221: a list that keeps its own content (the sidebar) passes [body], drawn in place of the key line and
 * the fitted lines in the fluid layout; [selected] draws a 2 dp accent ring; [tagPrefix] and [description]
 * replace the card's test tag ("<prefix>", badge "<prefix>:badge") and its spoken text. With a [body] the
 * badge sits inside the corner, not over it, so it stays clear of the neighbouring cards.
 */
@OptIn(ExperimentalComposeUiApi::class)
@Composable
internal fun TaskCard(
    content: TaskCardContent,
    size: TaskCardSize = TaskCardSize.S,
    width: Dp? = null,
    model: MonitorModel? = null,
    node: GraphNode? = null,
    open: (Long) -> Unit = {},
    approve: ((Long) -> Unit)? = null,
    accessory: (@Composable () -> Unit)? = null,
    selected: Boolean = false,
    tagPrefix: String? = null,
    description: String? = null,
    resize: CardResize? = null,
    body: (@Composable ColumnScope.() -> Unit)? = null,
) {
    val theme = LocalTheme.current
    val id = content.id
    // Read per card, keyed by task id: a progress message recomposes only the card whose cells changed.
    val cells by remember(model, id) {
        derivedStateOf {
            model?.sidebar?.sections?.firstNotNullOfOrNull { sec -> sec.rows.firstOrNull { it.id == id } }?.progress ?: emptyList()
        }
    }
    val segments = GraphProgress.segments(cells, content.state)
    val c = content.copy(countText = if (segments.isEmpty()) "" else cells.running?.countText ?: "")
    val zoom = theme.scale
    val boxWidth = width?.value?.toDouble() ?: size.width(zoom)
    val fit = TaskCardLayout.fit(c, size, boxWidth, zoom)
    val badge = TaskBadgeStyle.of(c.badge)
    var overCard by remember { mutableStateOf(false) }
    var overPanel by remember { mutableStateOf(false) }
    var shown by remember { mutableStateOf(false) }
    LaunchedEffect(overCard, overPanel) {
        if (overCard || overPanel) shown = true else { delay(150); shown = false }
    }
    val density = LocalDensity.current.density
    val boxHeight = if (width == null) size.height(zoom) else fit.height
    val shape = RoundedCornerShape(6.dp)
    // The fill blends to a new status colour. Keyed so that it never blends from another task's colour,
    // across a reconnect or across a change of theme.
    val motion = LocalMotion.current
    val target = theme.graph(GraphTone.of(c.status), c.isWaiting)
    val blended = if (motion.normal == 0) null else key(id, model?.viewsFrom, theme.dark) {
        animateColorAsState(target, motion.normalSpec(), label = "card-fill")
    }
    val tag = tagPrefix ?: "graph:card:$id"
    Column {
        Box(Modifier.onPointerEvent(PointerEventType.Enter) { overCard = true }.onPointerEvent(PointerEventType.Exit) { overCard = false }) {
            Column(
                (resize?.box ?: if (width == null) Modifier.size(size.width(zoom).dp, size.height(zoom).dp) else Modifier.width(width))
                    .clip(shape)
                    // Read in the draw phase: a blend does not recompose the card.
                    .drawBehind { drawRect(blended?.value ?: target) }
                    .let { if (selected) it.border(SidebarCard.RING.dp, theme.accent, shape) else it }
                    .clickable { open(id) }
                    .testTag(tag)
                    .semantics { contentDescription = description ?: ("${c.key} ${c.title}. ${c.activity}" + (if (c.isWaiting) " ${c.waitingPhrase}." else "") + (if (c.priorityPhrase.isEmpty()) "" else ". ${c.priorityPhrase}") + (badge?.let { " ${it.spoken}." } ?: "")) },
            ) {
                val textModifier = (if (width == null) Modifier.weight(1f) else Modifier).fillMaxWidth().clipToBounds()
                    .padding(start = (TaskCardLayout.LEFT_PAD * zoom).dp, top = (TaskCardLayout.TOP_PAD * zoom).dp, end = (TaskCardLayout.RIGHT_PAD * zoom).dp)
                if (body != null) {
                    Column(Modifier.fillMaxWidth().padding(start = (TaskCardLayout.LEFT_PAD * zoom).dp, top = (TaskCardLayout.TOP_PAD * zoom).dp,
                        end = (TaskCardLayout.RIGHT_PAD * zoom).dp, bottom = 4.dp), verticalArrangement = Arrangement.spacedBy(2.dp), content = body)
                } else Column(textModifier) {
                    KeyLine(c, size)
                    if (resize == null || motion.normal == 0) for (line in fit.lines) CardLine(line, c, fit, model, open, approve)
                    else Fading(size, fit.lines.map { it to fit }, resize.fade, fade = resize.fade !is SnapSpec<*>) { line, was ->
                        CardLine(line, c, was, model, open, approve)
                    }
                }
                val count: @Composable () -> Unit = {
                    Text(c.countText, style = theme.small(color = theme.background), maxLines = 1, overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.padding(horizontal = (TaskCardLayout.LEFT_PAD * zoom).dp).height((TaskCardLayout.COUNT_LINE * zoom).dp).testTag("graph:card:$id:count"))
                }
                if (resize == null || motion.normal == 0) { if (fit.showCount) count() }
                else Fading(size, if (fit.showCount) listOf(0 to Unit) else emptyList(), resize.fade, fade = resize.fade !is SnapSpec<*>) { _, _ -> count() }
                // Keyed like the list the cells come from: another task, project or connection shows its value at once.
                if (segments.isNotEmpty()) key(id, model?.sidebarFrom, model?.sidebarProject) { GraphProgressBar(segments, theme.background, id) }
                else Spacer(Modifier.height((TaskCardLayout.barBlock(false) * zoom).dp))
            }
            if (badge != null) {
                // The sidebar's badge keeps its 14 dp.
                val d = if (body != null) 14.dp else TaskBadgeStyle.DIAMETER.dp
                val at = if (body != null) Modifier.align(Alignment.TopEnd).padding(3.dp) else Modifier.align(Alignment.TopEnd).offset(d / 2, -d / 2)
                TaskBadgeView(badge, d, at, tag = "$tag:badge")
            }
            if (shown && node != null) {
                Popup(offset = IntOffset(0, (boxHeight * density).toInt())) {
                    GraphNodePanel(node, open, Modifier.onPointerEvent(PointerEventType.Enter) { overPanel = true }
                        .onPointerEvent(PointerEventType.Exit) { overPanel = false }, model, cells)
                }
            }
        }
        if (accessory != null) Box(Modifier.width(boxWidth.dp)) { accessory() }
    }
}

@Composable
private fun KeyLine(c: TaskCardContent, size: TaskCardSize) {
    val theme = LocalTheme.current
    Row(Modifier.height((TaskCardLayout.KEY_LINE * theme.scale).dp), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(c.key, style = theme.body(FontWeight.SemiBold, theme.background), maxLines = 1)
        Text(c.project, style = theme.body(color = theme.background), maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f, fill = false).testTag("graph:card:${c.id}:project"))
        val word = c.priorityShown(size)
        if (word.isNotEmpty()) {
            val color = priorityColor(c.priority, theme)
            Text(if (size == TaskCardSize.XS) "●" else word, style = theme.body(FontWeight.SemiBold, color), maxLines = 1, softWrap = false,
                modifier = Modifier.testTag("card:${c.id}:priority"))
        }
        // A chip has its own click, so it opens GitHub and not the task page.
        val uri = LocalUriHandler.current
        for (g in c.github.take(3)) {
            Text(g.title, style = theme.body(FontWeight.SemiBold, theme.background).copy(textDecoration = TextDecoration.Underline), maxLines = 1, softWrap = false,
                modifier = Modifier.clickable { runCatching { uri.openUri(g.url) } }.semantics { contentDescription = "GitHub ${g.title}" }
                    .testTag("card:${c.id}:github:${g.kind}"))
        }
    }
}

/** Urgent the attention colour, High the warm (slow) one, Low the muted one; Normal the card's own text colour. */
internal fun priorityColor(level: String, theme: Theme): Color = when (level) {
    "urgent" -> theme.attention
    "high" -> theme.slow
    "low" -> theme.muted
    else -> theme.background
}

@Composable
private fun CardText(text: String, lines: Int = 1, tag: String? = null) {
    val theme = LocalTheme.current
    Text(text, style = theme.body(color = theme.background), maxLines = lines, overflow = TextOverflow.Ellipsis,
        modifier = Modifier.fillMaxWidth().height((TaskCardLayout.TEXT_LINE * lines * theme.scale).dp).let { if (tag != null) it.testTag(tag) else it })
}

@Composable
private fun CardLine(line: TaskCardLayout.Line, c: TaskCardContent, fit: TaskCardLayout.Fit, model: MonitorModel?, open: (Long) -> Unit, approve: ((Long) -> Unit)?) {
    val theme = LocalTheme.current
    val tag = { s: String -> "card:${c.id}:$s" }
    when (line) {
        TaskCardLayout.Line.TITLE -> CardText(c.title, fit.titleLines, tag("title"))
        TaskCardLayout.Line.ACTIVITY -> CardText(c.activity, tag = tag("activity"))
        TaskCardLayout.Line.TIME -> {
            val now = if (model != null) rememberDaemonNow(model) else System.currentTimeMillis()
            CardText(c.timeText(now) ?: "", tag = tag("time"))
        }
        TaskCardLayout.Line.MODEL -> CardText(c.model, tag = tag("model"))
        TaskCardLayout.Line.STEP -> CardText("step: ${c.step}", tag = tag("step"))
        TaskCardLayout.Line.CHECK -> CardText(c.check, tag = tag("check"))
        TaskCardLayout.Line.DOING -> CardText(c.doing, tag = tag("doing"))
        TaskCardLayout.Line.RUN_ON -> CardText(c.runOn, tag = tag("run-on"))
        TaskCardLayout.Line.ACCOUNT -> CardText(c.account, tag = tag("account"))
        TaskCardLayout.Line.BLOCKERS -> CardLinks("blocked by", c.blockers, open, tag("blockers"))
        TaskCardLayout.Line.ISSUE -> {
            val uri = LocalUriHandler.current
            val text = "issue #${c.issue}"
            Text(text, style = theme.body(color = theme.background).let { if (c.issueUrl.isNotEmpty()) it.copy(textDecoration = TextDecoration.Underline) else it },
                maxLines = 1, overflow = TextOverflow.Ellipsis,
                modifier = Modifier.fillMaxWidth().height((TaskCardLayout.TEXT_LINE * theme.scale).dp)
                    .let { if (c.issueUrl.isNotEmpty()) it.clickable { runCatching { uri.openUri(c.issueUrl) } } else it }
                    .testTag(tag("issue")))
        }
        TaskCardLayout.Line.APPROVE -> {
            Box(Modifier.height((TaskCardLayout.APPROVE_LINE * theme.scale).dp), contentAlignment = Alignment.CenterStart) {
                Text("Approve", style = theme.body(FontWeight.SemiBold, theme.background).copy(textDecoration = TextDecoration.Underline),
                    modifier = Modifier.let { if (approve != null) it.clickable { approve(c.id) } else it }.testTag(tag("approve")))
            }
        }
        TaskCardLayout.Line.SUMMARY -> CardText(c.summary, fit.summaryLines, tag("summary"))
        TaskCardLayout.Line.BLOCKS -> CardLinks("blocks", c.blocks, open, tag("blocks"))
        TaskCardLayout.Line.PROPOSAL -> CardText(c.proposal, tag = tag("proposal"))
        TaskCardLayout.Line.MARKS -> CardText(c.marks ?: "", tag = tag("marks"))
    }
}

/** "blocked by #1 (landed) #2": each task a link to its page. */
@Composable
private fun CardLinks(label: String, links: List<TaskCardLink>, open: (Long) -> Unit, tag: String) {
    val theme = LocalTheme.current
    Row(Modifier.height((TaskCardLayout.TEXT_LINE * theme.scale).dp).clipToBounds().testTag(tag), horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(label, style = theme.body(color = theme.background), maxLines = 1, softWrap = false)
        for (l in links.take(6)) {
            Text(l.text, style = theme.body(color = theme.background).copy(textDecoration = TextDecoration.Underline), maxLines = 1, softWrap = false,
                modifier = Modifier.clickable { open(l.id) }.testTag("card:link:${l.id}"))
        }
    }
}

/**
 * "-" and "+" (smaller and larger cards) for a view's card size, kept in the preferences under a key per
 * view ([fallback] when none was kept), and "A" (Auto, task #2990) for the lists that size themselves
 * ([autoDefault]). "-" and "+" are disabled at their end. The buttons are tagged "<idPrefix>:smaller",
 * "<idPrefix>:bigger" and "<idPrefix>:auto".
 */
@Composable
internal fun TaskCardSizeControls(
    model: MonitorModel, view: String, legacyScaleKey: String? = null, idPrefix: String = "cards",
    fallback: TaskCardSize = TaskCardSize.S, autoDefault: Boolean = false,
) {
    val theme = LocalTheme.current
    val isAuto = autoDefault && model.taskCardIsAuto(view, legacyScaleKey, true)
    Row(verticalAlignment = Alignment.CenterVertically) {
        IconButton(onClick = { model.stepTaskCardSize(view, false, legacyScaleKey, fallback, autoDefault) }, enabled = model.canStepTaskCardSize(view, false, legacyScaleKey, fallback, autoDefault),
            modifier = Modifier.testTag("$idPrefix:smaller").semantics { contentDescription = "Smaller cards" }) {
            Text("−", style = theme.title())
        }
        IconButton(onClick = { model.stepTaskCardSize(view, true, legacyScaleKey, fallback, autoDefault) }, enabled = model.canStepTaskCardSize(view, true, legacyScaleKey, fallback, autoDefault),
            modifier = Modifier.testTag("$idPrefix:bigger").semantics { contentDescription = "Larger cards" }) {
            Text("+", style = theme.title())
        }
        if (autoDefault) {
            IconButton(onClick = { model.setTaskCardAuto(view) },
                modifier = Modifier.testTag("$idPrefix:auto").background(if (isAuto) theme.accent.copy(alpha = 0.35f) else Color.Transparent)
                    .semantics { contentDescription = "Automatic card size"; selected = isAuto }) {
                Text("A", style = theme.title())
            }
        }
    }
}
