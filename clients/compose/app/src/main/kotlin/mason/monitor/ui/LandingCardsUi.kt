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
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.ProjectLanding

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
    Row(Modifier.width(width.dp).testTag("landing:card:${c.project}")) {
        DragEdge(left = true, onDelta = drag(true), tag = "landing:edge-left:${c.project}")
        Column(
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
            val items = c.items
            val cur = LandingCards.current(c)
            if (cur != null) {
                val group = LandingBatchGroup(cur.id, cur, items.filter { it.batch == cur.id })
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
                    group.members.forEach { LandingTaskRow(model, it) }
                } else {
                    split.forEach { s ->
                        LinkedText(model, "${s.label}: ${s.tasks.joinToString(" ") { "#$it" }}", theme.body(color = theme.muted))
                        s.tasks.forEach { t -> items.firstOrNull { it.task == t }?.let { LandingTaskRow(model, it) } }
                    }
                }
                Pill("Batch view", modifier = Modifier.testTag("landing:batch:${c.project}")) { model.go(LandingCards.batchRoute(cur.id)) }
            } else {
                Text("No batch is running.", style = theme.body(color = theme.muted))
            }
            val planned = LandingCards.plannedOrdered(c)
            if (planned.isNotEmpty()) {
                Text("Waiting to land", style = theme.body(FontWeight.SemiBold))
                planned.forEachIndexed { i, g -> LinkedText(model, LandingCards.plannedText(g, i == 0), theme.body(color = theme.muted)) }
            }
            Pill("History", modifier = Modifier.testTag("landing:history:${c.project}")) { model.go(LandingCards.historyRoute(c.project)) }
            if (c.debts.isNotEmpty()) {
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                    Text(LandingCards.debtLine(c.debts.size), style = theme.body(color = theme.attention))
                    Pill("Debts", modifier = Modifier.testTag("landing:debts:${c.project}")) { model.go(LandingCards.debtRoute(c.project)) }
                }
            }
        }
        DragEdge(left = false, onDelta = drag(false), tag = "landing:edge-right:${c.project}")
    }
}

@Composable
private fun LandingTaskRow(model: MonitorModel, i: mason.v1.TaskLanding) {
    val theme = LocalTheme.current
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), modifier = Modifier.padding(start = theme.spacingLarge)) {
        Link(landingItemText(i)) { model.go(Page.Task(i.task)) }
        LandNowButton(model, LandNowTarget.Task(i.task), model.canLandNow(i))
    }
}

@Composable
private fun DragEdge(left: Boolean, onDelta: (Float) -> Unit, tag: String) {
    val state = rememberDraggableState { onDelta(it) }
    Box(Modifier.width(6.dp).fillMaxHeight().draggable(state, Orientation.Horizontal).testTag(tag))
}
