// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.text
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.layoutId
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.SidebarSection
import mason.v1.TaskRow

/**
 * The sidebar, on every page. Pinned above the list: a Home row and search. In the scrolling
 * part: one collapsible section per state (the daemon's order and sorting), then the other
 * pages. [width] is the drawn width, already fitted to the window.
 */
@Composable
fun SidebarPane(model: MonitorModel, width: Dp) {
    val theme = LocalTheme.current
    // Rebuilt only when its inputs change, not on every recomposition.
    val sidebar = model.sidebar
    val search = model.search
    val expanded = sidebar?.sections?.map { model.isExpanded(it) }
    val entries = remember(sidebar, search, expanded) { model.sidebarEntries() }
    val state = rememberLazyListState()
    // A tile was clicked: scroll to its section. The pinned area is outside the list, so
    // index 0 of the list is just below it.
    val target = model.scrollTarget
    LaunchedEffect(target, entries.size) {
        if (target != null) {
            val i = entries.indexOfFirst { it is SidebarEntry.Header && it.section.state == target }
            // Clear first: a cancelled animation must not leave the target set.
            model.scrollTarget = null
            if (i >= 0) state.animateScrollToItem(i)
        }
    }
    Column(Modifier.width(width).fillMaxHeight().background(theme.surface.copy(alpha = 0.6f)).testTag("sidebar-pane")) {
        Column {
            // The toggle has its own spot at the trailing end of the header row.
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.weight(1f)) { NavRow("⌂  Home", "sidebar:home", model.page == Page.Home, bold = true) { model.goHome() } }
                SidebarToggle(model)
                Spacer(Modifier.width(theme.spacing))
            }
            SearchBox(model)
        }
        HorizontalDivider(color = theme.border)
        val keys = buildList {
            if (model.searchMatchesNothing) add(NO_RESULTS_KEY)
            entries.forEach { add(it.key) }
        }
        val motion = LocalMotion.current
        val moves = sidebarListAnimates(motion, search)
        // Another project, connection or search is another list: it starts with nothing to move or fade.
        key(model.sidebarListEpoch()) {
            HoldScroll(state, keys, search.isActive)
            if (sidebar == null) ViewLoading(model, mason.monitor.AwaitedView.Sidebar, modifier = Modifier.padding(theme.spacing))
            LazyColumn(state = state, modifier = Modifier.fillMaxWidth().weight(1f)) {
                if (model.searchMatchesNothing) item(key = NO_RESULTS_KEY) {
                    Column(Modifier.fillMaxWidth().padding(theme.spacing), horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                        MascotPicture("no_results", theme.mascotStatus)
                        Text(SEARCH_NO_MATCH_TEXT, style = theme.body(color = theme.muted), modifier = Modifier.testTag("search:no-results"))
                    }
                }
                items(entries, key = { it.key }) { e ->
                    val item = if (moves) {
                        Modifier.animateItem(fadeInSpec = motion.normalSpec(), placementSpec = motion.moveSpec(), fadeOutSpec = motion.normalSpec())
                    } else Modifier
                    Box(item.fillMaxWidth().testTag("sidebar-item:${e.key}")) {
                        when (e) {
                            is SidebarEntry.Header -> SectionHeader(model, e.section)
                            is SidebarEntry.Row -> RowView(model, e.row, width)
                            SidebarEntry.Rule -> HorizontalDivider(Modifier.padding(vertical = theme.spacing), color = theme.border)
                            is SidebarEntry.ReleasesRow -> ReleasesRowView(model, e.project, e.train, e.count)
                            is SidebarEntry.PageLink -> NavRow(e.title, "sidebar:${e.title.lowercase().replace(' ', '-')}", model.page == e.page) { model.go(e.page) }
                        }
                    }
                }
            }
        }
        ActiveSessionsPanel(model)
    }
}

private const val NO_RESULTS_KEY = "no-results"

/**
 * Keeps the view where it is when the row at its top moves away, instead of following the row. To be composed
 * before the list, so that it is in force when the new [keys] are first measured.
 */
@Composable
private fun HoldScroll(state: LazyListState, keys: List<String>, searching: Boolean) {
    val last = remember { arrayOf(keys) }
    remember(keys) {
        val before = last[0]
        last[0] = keys
        Snapshot.withoutReadObservation {
            val i = state.firstVisibleItemIndex
            if (!searching && rowMovedAway(before, keys, i)) state.requestScrollToItem(i, state.firstVisibleItemScrollOffset)
        }
    }
}

/**
 * Pinned at the bottom of the sidebar, under the list: every open owner session the owner is part
 * of (a task's, the pipeline's health), each with a marker while it is replying or waits for the
 * owner. Hidden when there are none. Clicking one opens its dialog.
 */
@Composable
fun ActiveSessionsPanel(model: MonitorModel) {
    val theme = LocalTheme.current
    val sessions = model.header?.active_sessions ?: emptyList()
    val title = ActiveSessions.title(sessions) ?: return
    Column(Modifier.fillMaxWidth().padding(bottom = theme.spacing)) {
        HorizontalDivider(color = theme.border)
        Text(title, style = theme.small(FontWeight.SemiBold, color = theme.muted),
            modifier = Modifier.padding(horizontal = theme.spacing).padding(top = theme.spacing).testTag("active-sessions-title"))
        sessions.forEach { s ->
            Row(
                Modifier.fillMaxWidth().clickable { if (s.kind == "newproject") model.resumeNewProject(s.id) else model.openOwnerSession(s.id) }
                    .padding(horizontal = theme.spacing, vertical = theme.spacing / 2).testTag("active-session:${s.id}"),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(s.label, style = theme.body(), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                val marker = ActiveSessions.marker(s)
                if (marker.isNotEmpty()) Text(marker, style = theme.small(color = if (s.working) theme.accent else theme.attention))
            }
        }
        Text(
            "History…", style = theme.small(color = theme.link),
            modifier = Modifier.clickable { model.showSessionHistory() }
                .padding(horizontal = theme.spacing, vertical = theme.spacing / 2).testTag("active-sessions-history"),
        )
    }
}

@Composable
private fun NavRow(text: String, tag: String, selected: Boolean, bold: Boolean = false, onClick: () -> Unit) {
    val theme = LocalTheme.current
    Text(
        text,
        style = theme.body(if (bold) FontWeight.SemiBold else FontWeight.Normal),
        modifier = Modifier.fillMaxWidth().background(if (selected) theme.accent.copy(alpha = 0.18f) else androidx.compose.ui.graphics.Color.Transparent)
            .clickable(onClick = onClick).padding(horizontal = theme.spacing, vertical = theme.spacingSmall + 2.dp).testTag(tag),
    )
}

@Composable
private fun SearchBox(model: MonitorModel) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    Column(Modifier.padding(theme.spacing), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        androidx.compose.foundation.text.BasicTextField(
            value = model.search.text,
            onValueChange = { model.search = model.search.copy(text = it) },
            textStyle = theme.body(),
            singleLine = true,
            decorationBox = { inner ->
                Box(Modifier.fillMaxWidth().background(theme.background, shape).border(1.dp, theme.border, shape).padding(theme.spacingSmall + 2.dp)) {
                    if (model.search.text.isEmpty()) Text("Search: name, title, body", style = theme.body(color = theme.muted))
                    inner()
                }
            },
            modifier = Modifier.testTag("search"),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
            Check("name", model.search.inName) { model.search = model.search.copy(inName = it) }
            Check("title", model.search.inTitle) { model.search = model.search.copy(inTitle = it) }
            Check("body", model.search.inBody) { model.search = model.search.copy(inBody = it) }
        }
    }
}

@Composable
private fun Check(label: String, on: Boolean, change: (Boolean) -> Unit) {
    val theme = LocalTheme.current
    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.clickable { change(!on) }.testTag("search:$label")) {
        Text(if (on) "☑" else "☐", style = theme.small(color = theme.text))
        Spacer(Modifier.width(theme.spacingSmall))
        Text(label, style = theme.small(color = theme.text))
    }
}

@Composable
private fun SectionHeader(model: MonitorModel, s: SidebarSection) {
    val theme = LocalTheme.current
    val open = model.isExpanded(s)
    val count = model.countText(s)
    Row(
        verticalAlignment = Alignment.CenterVertically,
        modifier = Modifier.fillMaxWidth().clickable { model.toggle(s) }
            .padding(horizontal = theme.spacing, vertical = theme.spacingSmall + 2.dp)
            .testTag("section:${s.state}")
            .semantics { contentDescription = "${s.title}, $count, ${if (open) "expanded" else "collapsed"}" },
    ) {
        Chevron(open)
        StateIcon(s.state)
        Spacer(Modifier.width(theme.spacingSmall))
        Text(s.title, style = theme.body(FontWeight.SemiBold), modifier = Modifier.weight(1f))
        Text(
            count,
            style = theme.body(FontWeight.SemiBold, if (s.state == "needs_attention" && s.count > 0) theme.attention else theme.muted),
        )
        val page = Page.sectionPage(s.state)
        if (page != null) {
            Text("›", style = theme.body(FontWeight.SemiBold, theme.muted),
                modifier = Modifier.clickable { model.go(page) }.padding(start = theme.spacing)
                    .testTag("section-open:${s.state}").semantics { contentDescription = "Open ${s.title}" })
        }
    }
}

/** One chevron, turned down when the section is open; to a reader it is the two characters it always was. */
@Composable
private fun Chevron(open: Boolean) {
    val theme = LocalTheme.current
    val motion = LocalMotion.current
    val target = chevronDegrees(open)
    val turning = if (motion.normal == 0) null else animateFloatAsState(target, motion.normalSpec(), label = "chevron")
    Box(Modifier.width(theme.cell + theme.spacingSmall)) {
        Text("›", style = theme.body(), modifier = Modifier
            // Read in the draw phase: a turn does not recompose the row.
            .graphicsLayer { rotationZ = turning?.value ?: target }
            .clearAndSetSemantics { text = AnnotatedString(if (open) "⌄" else "›") })
    }
}

/**
 * Task #2221 (mirror of the Swift sidebar cards, #2218): a sidebar row is the shared [TaskCard] in the fluid
 * layout at the panel's width, filled with the status colour. Its content is the row's: key and title,
 * run-on, proposal, project and activity (task numbers in it are links), the meta line (time in state, usual
 * time, model, account, state icon; [MetaFit] says what gives way), and the running step's line. The progress
 * cells are the card's bar; the health badge sits in the corner. The issue link, Approve and the blockers sit
 * under the card in its accessory slot. A fixed 6 dp gap between cards, a 2 dp accent ring when selected.
 */
@Composable
private fun RowView(model: MonitorModel, row: TaskRow, panelWidth: Dp) {
    val theme = LocalTheme.current
    val selected = model.page == Page.Task(row.id)
    val p = SidebarCard.pieces(row, model.accountCount, model.canAct)
    val ink = theme.background
    val description = "${row.key} ${row.title}, ${row.project}, ${row.state}" + (TaskBadgeStyle.of(row.badge)?.let { ", ${it.spoken}" } ?: "")
    val cardWidth = (panelWidth - theme.spacing * 2).coerceAtLeast(0.dp)
    Box(
        Modifier.fillMaxWidth()
            .padding(horizontal = theme.spacing, vertical = (SidebarCard.GAP / 2).dp)
            .testTag("row:${row.state}:${row.id}"),
    ) {
        TaskCard(
            TaskCardContent.of(row, model.canAct), width = cardWidth, model = model,
            open = { model.go(Page.Task(it)) }, selected = selected, tagPrefix = "row:${row.id}", description = description,
            accessory = { RowAccessory(model, row, p) },
        ) {
            Row(Modifier.pointingHand(), horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text(p.key, style = theme.body(FontWeight.SemiBold, ink).copy(textDecoration = TextDecoration.Underline), maxLines = 1, softWrap = false)
                Text(p.title, style = theme.body(color = ink).copy(textDecoration = TextDecoration.Underline), maxLines = 2,
                    overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
            }
            // A task this line names (#613) opens that task; the rest of the line opens this row's.
            LinkedText(
                model, p.waitLine, theme.small(color = ink.copy(alpha = 0.9f)),
                Modifier.fillMaxWidth().pointingHand().clickable { model.go(Page.Task(row.id)) }.testTag("row:${row.id}:wait"),
            )
            p.runOn?.let { Text(it, style = theme.small(color = ink.copy(alpha = 0.9f)), modifier = Modifier.testTag("row:${row.id}:run-on")) }
            p.proposal?.let { Text(it, style = theme.small(color = ink.copy(alpha = 0.9f)), modifier = Modifier.testTag("row:${row.id}:proposal")) }
            MetaLine(model, row, p)
            row.progress.running?.let { ProgressLine(model, it, tint = ink) }
        }
    }
}

/** Under the card: the issue link with Approve beside it, then the blockers, each a link. */
@Composable
private fun RowAccessory(model: MonitorModel, row: TaskRow, p: SidebarCard.Pieces) {
    val theme = LocalTheme.current
    val waiting = model.waitingOnOwner(row.id)
    if (p.issue == 0L && p.blockers.isEmpty() && waiting == null) return
    Column(Modifier.padding(start = TaskCardLayout.LEFT_PAD.dp, top = 3.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        if (waiting != null) {
            Text(OwnerStepsRules.waitingLine(waiting), style = theme.small(color = theme.attention), modifier = Modifier.testTag("row:${row.id}:waiting"))
        }
        if (p.issue != 0L) {
            val uri = androidx.compose.ui.platform.LocalUriHandler.current
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                if (p.issueUrl.isNotEmpty()) {
                    Link("issue #${p.issue}", theme.small(), Modifier.testTag("issue:${row.id}")) { runCatching { uri.openUri(p.issueUrl) } }
                } else {
                    Text("issue #${p.issue}", style = theme.small(color = theme.muted))
                }
                if (p.canApprove) {
                    PendingPill(model, row.id, "approve", "Approve", prominent = true, modifier = Modifier.testTag("row:${row.id}:approve")) { model.approve(row.id, MonitorModel.DEFAULT_APPROVAL_PRIORITY) }
                }
            }
        }
        if (p.blockers.isNotEmpty()) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("row:${row.id}:blocked-by")) {
                Text("blocked by", style = theme.small())
                p.blockers.forEach { b -> Link("#$b", theme.small()) { model.go(Page.Task(b)) } }
            }
        }
    }
}

private enum class MetaPiece { DURATION, TYPICAL, MODEL, ACCOUNT, ICON }

/**
 * The card's meta line: time in state, usual time, model, account and the state icon on one line. When they
 * do not fit, the model gives way first, then the usual time ([MetaFit.choose]); at the narrowest the
 * account moves to a second line. The icon sits at the right end.
 */
@Composable
private fun MetaLine(model: MonitorModel, row: TaskRow, p: SidebarCard.Pieces) {
    val theme = LocalTheme.current
    val ink = theme.background
    val dim = theme.small(color = ink.copy(alpha = 0.9f))
    val spacing = theme.spacing
    Layout(
        modifier = Modifier.fillMaxWidth().testTag("row:${row.id}:meta"),
        content = {
            Text(Format.duration(row.inState(rememberDaemonNow(model))),
                style = theme.small(if (row.slow) FontWeight.Bold else FontWeight.Normal, ink.copy(alpha = 0.9f)), maxLines = 1, softWrap = false,
                modifier = Modifier.layoutId(MetaPiece.DURATION))
            p.typical?.let { Text(it, style = dim, maxLines = 1, softWrap = false, modifier = Modifier.layoutId(MetaPiece.TYPICAL).testTag("row:${row.id}:typical")) }
            p.model?.let { Text(it, style = dim, maxLines = 1, softWrap = false, modifier = Modifier.layoutId(MetaPiece.MODEL).testTag("row:${row.id}:model")) }
            p.account?.let { Text(it, style = dim, maxLines = 1, softWrap = false, modifier = Modifier.layoutId(MetaPiece.ACCOUNT).testTag("row:${row.id}:account")) }
            Box(Modifier.layoutId(MetaPiece.ICON)) { StateIcon(row.state) }
        },
    ) { measurables, constraints ->
        val gap = spacing.roundToPx()
        val byPiece = measurables.associateBy { it.layoutId as MetaPiece }
        val ideal = byPiece.mapValues { (_, m) -> m.maxIntrinsicWidth(Constraints.Infinity) }
        val available = if (constraints.hasBoundedWidth) constraints.maxWidth else ideal.values.sum() + gap * (ideal.size - 1)
        fun w(k: MetaPiece) = ideal[k]?.toDouble()
        val fit = MetaFit.choose(available.toDouble(), gap.toDouble(), w(MetaPiece.DURATION) ?: 0.0, w(MetaPiece.TYPICAL),
            w(MetaPiece.MODEL), w(MetaPiece.ACCOUNT), w(MetaPiece.ICON) ?: 0.0)
        fun shown(k: MetaPiece) = when (k) {
            MetaPiece.MODEL -> fit.showsModel
            MetaPiece.TYPICAL -> fit.showsTypical
            else -> true
        }
        val placeables = byPiece.filterKeys { shown(it) }.mapValues { (_, m) -> m.measure(Constraints(maxWidth = available)) }
        val wrapAccount = fit == MetaFit.WRAPPED && MetaPiece.ACCOUNT in placeables
        val topKeys = MetaPiece.entries.filter { it in placeables && it != MetaPiece.ICON && !(wrapAccount && it == MetaPiece.ACCOUNT) }
        val icon = placeables[MetaPiece.ICON]
        val topH = (topKeys.mapNotNull { placeables[it]?.height } + listOfNotNull(icon?.height)).maxOrNull() ?: 0
        val account = if (wrapAccount) placeables[MetaPiece.ACCOUNT] else null
        val lineGap = 2.dp.roundToPx()
        val height = topH + (account?.let { lineGap + it.height } ?: 0)
        layout(available, height) {
            var x = 0
            for (k in topKeys) {
                val pl = placeables.getValue(k)
                pl.placeRelative(x, (topH - pl.height) / 2)
                x += pl.width + gap
            }
            icon?.placeRelative(available - icon.width, (topH - icon.height) / 2)
            account?.placeRelative(0, topH + lineGap)
        }
    }
}
