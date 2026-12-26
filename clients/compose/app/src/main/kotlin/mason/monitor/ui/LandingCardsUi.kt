// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.ProjectLanding
import mason.v1.TaskLanding

/** The Landing page (#1570): one card per project with something going on, then the Waiting card. */
@Composable
internal fun LandingCardRow(model: MonitorModel, cards: List<ProjectLanding>) {
    val theme = LocalTheme.current
    val layout = remember(cards) { LandingCards.layout(cards) }
    Row(
        Modifier.horizontalScroll(rememberScrollState()).testTag("landing:cards"),
        horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge),
        verticalAlignment = Alignment.Top,
    ) {
        layout.cards.forEach { card -> key(card.project) { LandingCard(model, card) } }
        val waiting = layout.waiting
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

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun LandingCard(model: MonitorModel, c: ProjectLanding) {
    val theme = LocalTheme.current
    val density = LocalDensity.current
    val width = model.cardWidth(c.project)
    val requester = remember { BringIntoViewRequester() }
    var placed by remember { mutableStateOf(false) }
    val focused = model.landingFocus == c.project
    LaunchedEffect(focused, placed) {
        if (focused && placed) {
            requester.bringIntoView()
            model.consumeLandingFocus(c.project)
        }
    }
    fun drag(left: Boolean) = { px: Float -> model.setCardWidth(c.project, LandingCards.dragged(model.cardWidth(c.project), px / density.density.toDouble(), left)) }
    val inner = LandingCards.innerWidth(width - 2 * LandingCards.EDGE_WIDTH, theme.spacingLarge.value.toDouble())
    Row(Modifier.width(width.dp).height(IntrinsicSize.Min).testTag("landing:card:${c.project}")) {
        DragEdge(left = true, onDelta = drag(true), tag = "landing:edge-left:${c.project}")
        CompositionLocalProvider(LocalLandingInnerWidth provides inner) { Column(
            Modifier.weight(1f).background(theme.surface, RoundedCornerShape(theme.radius)).padding(theme.spacingLarge),
            verticalArrangement = Arrangement.spacedBy(theme.spacing),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                Text(c.project, style = theme.title(), modifier = Modifier.weight(1f).bringIntoViewRequester(requester)
                    .onGloballyPositioned { placed = true })
                ExpressButton(model, c.project)
            }
            if (c.mode.isNotEmpty()) Text(c.mode, style = theme.small(color = theme.muted))
            TestingPausedPill(model, c.project)
            LandingCards.drainHold(c)?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("landing:drain:${c.project}")) }
            LandingCards.developRed(c)?.let { LinkedText(model, it, theme.small(color = theme.attention)) }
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
            val live = LandingCards.liveBatches(c)
            live.forEach { cur -> key(cur.id) {
                // A click on the batch part of the card opens the batch page; the buttons inside keep their own (#2988).
                Column(
                    Modifier.clickable { model.go(LandingCards.batchRoute(cur.id)) }.testTag(if (cur.id == live.first().id) "landing:batch-card:${c.project}" else "landing:batch-card:${c.project}:${cur.id}"),
                    verticalArrangement = Arrangement.spacedBy(theme.spacing),
                ) {
                    val group = LandingBatchGroup(cur.id, cur, c.items.filter { it.batch == cur.id })
                    val hasSteps = cur.steps.isNotEmpty()
                    val color = batchSeverityColor(cur.severity, theme)
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                        Text(batchHeaderText(group, withTime = !hasSteps), style = theme.body(FontWeight.SemiBold, color = color), modifier = Modifier.weight(1f, fill = false))
                        GithubHeaderLink(cur, "landing:github")
                    }
                    BadgeRows(model, LandingCards.batchBadges(cur), "landing:badges:${c.project}:${cur.id}")
                    ConflictPlan.batchLines(cur).forEach { LinkedText(model, it, theme.small(color = theme.muted)) }
                    if (hasSteps) LandingStepStrip(cur, model.daemonNow())
                    else {
                        batchStepBar(group)?.let { StepBar(it, theme) }
                        if (cur.severity_reason.isNotEmpty() && cur.severity != "ok") Text(cur.severity_reason, style = theme.body(color = color))
                    }
                    LandingSteps.nothingReported(cur)?.let { Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("landing:progress:${cur.id}")) }
                    cur.ci?.let { ci ->
                        Text(batchCiText(ci), style = theme.body(color = if (batchCiFailed(ci)) theme.attention else theme.muted))
                    }
                    GithubLinks.batch(cur).takeIf { it.isNotEmpty() }?.let { GithubLinkList(it, "landing:github-list") }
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
                    Pill("Batch view", modifier = Modifier.testTag(if (cur.id == live.first().id) "landing:batch:${c.project}" else "landing:batch:${c.project}:${cur.id}")) { model.go(LandingCards.batchRoute(cur.id)) }
                }
            } }
            if (live.isEmpty()) Text("No batch is running.", style = theme.body(color = theme.muted))
            val planned = LandingCards.plannedOrdered(c)
            if (planned.isNotEmpty()) {
                Text("Waiting to land", style = theme.body(FontWeight.SemiBold))
                planned.forEachIndexed { n, g ->
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                        LinkedText(model, LandingCards.plannedText(g, n == 0), theme.body(color = theme.muted), modifier = Modifier.weight(1f, fill = false))
                        CloseWindowButton(model, c.project, g.tasks.size, model.canCloseWindow(g))
                    }
                    BadgeRows(model, LandingCards.plannedBadges(g), "landing:badges:${c.project}:${g.ordinal}")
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

/** The inner width of the project card a view sits in, in dp (null for the flat Landing list). */
internal val LocalLandingInnerWidth = compositionLocalOf<Double?> { null }

/**
 * One task of the Landing page as a shared task card (#2223): fluid, at the project card's inner width, its
 * size from that width ([LandingCards.taskCardSize]) unless [size] is given (the flat Landing list uses S). Its
 * extras (standing, or place and why) and Land now sit in the accessory slot.
 */
@Composable
internal fun LandingTaskCard(model: MonitorModel, item: TaskLanding, size: TaskCardSize? = null) {
    val theme = LocalTheme.current
    val w = LocalLandingInnerWidth.current ?: 260.0
    val sz = size ?: LandingCards.taskCardSize(w)
    val extra = LandingCards.extras(item)
    val badges = ConflictPlan.badges(item)
    val chip = ConflictPlan.difficultChip(item)
    TaskCard(
        LandingCards.taskContent(item), sz, width = w.dp, model = model,
        open = { model.go(Page.Task(it)) },
        accessory = if (extra.isEmpty() && badges.isEmpty() && chip == null) null else ({
            Column(Modifier.padding(top = theme.spacingSmall), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                if (extra.isNotEmpty()) Text(extra, style = theme.small(color = theme.muted), modifier = Modifier.testTag("landing:extras:${item.task}"))
                // #2827: conflict badges and the difficult chip; the evidence is the badge's description.
                chip?.let { Text(it, style = theme.small(FontWeight.SemiBold, theme.attention), modifier = Modifier.testTag("landing:difficult:${item.task}")) }
                badges.forEach { b ->
                    Text(b.text, style = theme.small(FontWeight.SemiBold, theme.attention),
                        modifier = Modifier.testTag("landing:conflict:${item.task}").semantics { contentDescription = b.detail })
                }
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

/** Rank, priority and client-only chips, then one linked line per kept-apart or waits-on entry (#2960). Nothing for an older daemon. */
@Composable
internal fun BadgeRows(model: MonitorModel, b: LandingCards.Badges, tag: String) {
    if (b.isEmpty) return
    val theme = LocalTheme.current
    Column(Modifier.testTag(tag), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        if (b.chips.isNotEmpty()) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                b.chips.forEach { Text(it, style = theme.small(FontWeight.SemiBold, theme.muted)) }
            }
        }
        b.lines.forEach { LinkedText(model, it, theme.small(color = theme.muted)) }
    }
}
