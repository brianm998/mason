// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.ProjectLanding
import mason.v1.TaskLanding

/** The Landing page (#1570): one card per project with something going on, then the Waiting card. */
@Composable
internal fun LandingCardRow(model: MonitorModel, cards: List<ProjectLanding>) {
    val theme = LocalTheme.current
    Row(
        Modifier.horizontalScroll(rememberScrollState()).testTag("landing:cards"),
        horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge),
        verticalAlignment = Alignment.Top,
    ) {
        LandingCards.ordered(cards).forEach { LandingCard(model, it) }
        val waiting = LandingCards.waiting(cards)
        if (waiting.isNotEmpty()) {
            Column(
                Modifier.width(LandingCards.defaultWidth(model.sidebarBase).dp).testTag("landing:waiting")
                    .background(theme.surface, RoundedCornerShape(theme.radius)).padding(theme.spacingLarge),
                verticalArrangement = Arrangement.spacedBy(theme.spacing),
            ) {
                Text("Waiting", style = theme.title())
                waiting.forEach { Text(it, style = theme.body(color = theme.muted)) }
            }
        }
    }
}

@Composable
private fun LandingCard(model: MonitorModel, c: ProjectLanding) {
    val theme = LocalTheme.current
    val density = LocalDensity.current
    val width = model.cardWidth(c.project)
    fun drag(left: Boolean) = { px: Float -> model.setCardWidth(c.project, LandingCards.dragged(model.cardWidth(c.project), px / density.density.toDouble(), left)) }
    val inner = LandingCards.innerWidth(width - 2 * LandingCards.EDGE_WIDTH, theme.spacingLarge.value.toDouble())
    Row(Modifier.width(width.dp).height(IntrinsicSize.Min).testTag("landing:card:${c.project}")) {
        DragEdge(left = true, onDelta = drag(true), tag = "landing:edge-left:${c.project}")
        CompositionLocalProvider(LocalLandingInnerWidth provides inner) { Column(
            Modifier.weight(1f).background(theme.surface, RoundedCornerShape(theme.radius)).padding(theme.spacingLarge),
            verticalArrangement = Arrangement.spacedBy(theme.spacing),
        ) {
            Text(c.project, style = theme.title())
            if (c.mode.isNotEmpty()) Text(c.mode, style = theme.small(color = theme.muted))
            LandingCards.drainHold(c)?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("landing:drain:${c.project}")) }
            c.freezes.forEach { f ->
                Text("Frozen: ${f.reason}", style = theme.body(color = theme.attention))
                LandingCards.freezeLines(f).forEach { LinkedText(model, it, theme.small(color = theme.muted)) }
                if (f.fix_task > 0) {
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                        if (LandingCards.canApproveFix(f)) {
                            TextButton(onClick = { model.approve(f.fix_task) }, modifier = Modifier.testTag("landing:fix-approve:${f.project}")) { Text("Approve") }
                        }
                        TextButton(onClick = { model.go(Page.Task(f.fix_task)) }, modifier = Modifier.testTag("landing:fix-open:${f.project}")) { Text("Open") }
                    }
                }
            }
            LandingCards.holdLines(c).forEach { Text("Held: $it", style = theme.small(color = theme.attention)) }
            val cur = LandingCards.current(c)
            if (cur != null) {
                val group = LandingBatchGroup(cur.id, cur, c.items.filter { it.batch == cur.id })
                val color = batchSeverityColor(cur.severity, theme)
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                    Text(batchHeaderText(group), style = theme.body(FontWeight.SemiBold, color = color), modifier = Modifier.weight(1f, fill = false))
                    LandNowButton(model, LandNowTarget.Batch(cur.id), model.canLandNow(cur))
                }
                if (cur.severity_reason.isNotEmpty() && cur.severity != "ok") Text(cur.severity_reason, style = theme.body(color = color))
                cur.ci?.let { ci ->
                    Text(batchCiText(ci), style = theme.body(color = if (batchCiFailed(ci)) theme.attention else theme.muted))
                }
                val split = LandingCards.split(cur)
                if (split.isEmpty()) {
                    LandingCards.members(c, cur).forEach { LandingTaskCard(model, it) }
                } else {
                    split.forEach { s ->
                        Text(s.label, style = theme.small(FontWeight.SemiBold, if (s.label == "Parked") theme.attention else theme.muted),
                            modifier = Modifier.testTag("landing:split:${c.project}:${s.label}"))
                        s.tasks.forEach { t ->
                            val standing = cur.members.firstOrNull { it.task == t }?.standing.orEmpty()
                            val i = LandingCards.item(c, t)
                            LandingTaskCard(model, if (standing.isNotEmpty()) i.copy(standing = standing) else i)
                        }
                    }
                }
                Pill("Batch view", modifier = Modifier.testTag("landing:batch:${c.project}")) { model.go(LandingCards.batchRoute(cur.id)) }
            } else {
                Text("No batch is running.", style = theme.body(color = theme.muted))
            }
            val planned = LandingCards.plannedOrdered(c)
            if (planned.isNotEmpty()) {
                Text("Waiting to land", style = theme.body(FontWeight.SemiBold))
                planned.forEachIndexed { n, g ->
                    LinkedText(model, LandingCards.plannedText(g, n == 0), theme.body(color = theme.muted))
                    g.tasks.forEach { t -> LandingTaskCard(model, LandingCards.item(c, t)) }
                }
            }
            val rest = LandingCards.unplanned(c)
            if (rest.isNotEmpty()) {
                Text("Queued", style = theme.body(FontWeight.SemiBold), modifier = Modifier.testTag("landing:queued:${c.project}"))
                rest.forEach { LandingTaskCard(model, it) }
            }
            Pill("History", modifier = Modifier.testTag("landing:history:${c.project}")) { model.go(LandingCards.historyRoute(c.project)) }
            if (c.debts.isNotEmpty()) {
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                    Text(LandingCards.debtLine(c.debts.size), style = theme.body(color = theme.attention))
                    Pill("Debts", modifier = Modifier.testTag("landing:debts:${c.project}")) { model.go(LandingCards.debtRoute(c.project)) }
                }
            }
        } }
        DragEdge(left = false, onDelta = drag(false), tag = "landing:edge-right:${c.project}", grip = "landing:grip:${c.project}")
    }
}

/** The inner width of the project card a view sits in, in dp (null outside one: Home's list). */
internal val LocalLandingInnerWidth = compositionLocalOf<Double?> { null }

/**
 * One task of the Landing page as a shared task card (#2223): fluid, at the project card's inner width, its
 * size from that width ([LandingCards.taskCardSize]) unless [size] is given (Home's list uses S). Its
 * extras (standing, or place and why) and Land now sit in the accessory slot.
 */
@Composable
internal fun LandingTaskCard(model: MonitorModel, item: TaskLanding, size: TaskCardSize? = null) {
    val theme = LocalTheme.current
    val w = LocalLandingInnerWidth.current ?: 260.0
    val sz = size ?: LandingCards.taskCardSize(w)
    val extra = LandingCards.extras(item)
    val showLand = model.canLandNow(item)
    TaskCard(
        LandingCards.taskContent(item), sz, width = w.dp, model = model,
        open = { model.go(Page.Task(it)) },
        accessory = if (extra.isEmpty() && !showLand) null else ({
            Column(Modifier.padding(top = theme.spacingSmall), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                if (extra.isNotEmpty()) Text(extra, style = theme.small(color = theme.muted), modifier = Modifier.testTag("landing:extras:${item.task}"))
                LandNowButton(model, LandNowTarget.Task(item.task), showLand)
            }
        }),
    )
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
