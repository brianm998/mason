// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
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
    Column(Modifier.width(width).fillMaxHeight().background(theme.surface.copy(alpha = 0.6f))) {
        Column {
            NavRow("⌂  Home", "sidebar:home", model.page == Page.Home, bold = true) { model.goHome() }
            SearchBox(model)
        }
        HorizontalDivider(color = theme.border)
        LazyColumn(state = state, modifier = Modifier.fillMaxWidth().weight(1f)) {
            if (model.searchMatchesNothing) item {
                Column(Modifier.fillMaxWidth().padding(theme.spacing), horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                    MascotPicture("no_results", theme.mascotStatus)
                    Text(SEARCH_NO_MATCH_TEXT, style = theme.body(color = theme.muted), modifier = Modifier.testTag("search:no-results"))
                }
            }
            items(entries, key = { it.key }) { e ->
                when (e) {
                    is SidebarEntry.Header -> SectionHeader(model, e.section)
                    is SidebarEntry.Row -> RowView(model, e.row)
                    SidebarEntry.Rule -> HorizontalDivider(Modifier.padding(vertical = theme.spacing), color = theme.border)
                    SidebarEntry.ReleasesHint -> ReleasesHintView()
                    is SidebarEntry.ReleasesRow -> ReleasesRowView(model, e.project, e.train, e.count)
                    is SidebarEntry.PageLink -> NavRow(e.title, "sidebar:${e.title.lowercase().replace(' ', '-')}", model.page == e.page) { model.go(e.page) }
                }
            }
        }
        ActiveSessionsPanel(model)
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
        Text(if (open) "⌄" else "›", style = theme.body(), modifier = Modifier.width(theme.cell + theme.spacingSmall))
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

/**
 * A sidebar row: key and title, project, activity, time in state, progress cells, the model
 * when one is running, and a link for each blocker.
 */
@Composable
private fun RowView(model: MonitorModel, row: TaskRow) {
    val theme = LocalTheme.current
    val selected = model.page == Page.Task(row.id)
    Column(
        verticalArrangement = Arrangement.spacedBy(2.dp),
        modifier = Modifier.fillMaxWidth()
            .background(if (selected) theme.accent.copy(alpha = 0.18f) else androidx.compose.ui.graphics.Color.Transparent)
            .padding(horizontal = theme.spacing, vertical = theme.spacingSmall + 1.dp)
            .testTag("row:${row.state}:${row.id}")
            .semantics { contentDescription = "${row.key} ${row.title}, ${row.project}, ${row.state}" + (TaskBadgeStyle.of(row.badge)?.let { ", ${it.spoken}" } ?: "") },
    ) {
        Column(Modifier.pointingHand().clickable { model.go(Page.Task(row.id)) }, verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text(row.key, style = theme.linked(theme.body(FontWeight.SemiBold)), maxLines = 1, softWrap = false)
                Text(row.title, style = theme.linked(theme.body()), maxLines = 2, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                TaskBadgeStyle.of(row.badge)?.let { TaskBadgeView(it, 14.dp, tag = "row:${row.id}:badge") }
            }
            runOnMarker(row)?.let { Text(it, style = theme.small(), modifier = Modifier.testTag("row:${row.id}:run-on")) }
            if (row.proposal.isNotEmpty()) Text(row.proposal, style = theme.small(), modifier = Modifier.testTag("row:${row.id}:proposal"))
            Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                Text(Format.duration(row.inState(rememberDaemonNow(model))), style = theme.small(color = if (row.slow) theme.slow else theme.muted), maxLines = 1, softWrap = false)
                if (row.typical.isNotEmpty()) Text(row.typical, style = theme.small(), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                ProgressCells(model, row.progress, row.slow)
                // On a tight row the model text gives way first (it takes what is left); time and cells never do.
                if (row.display.isNotEmpty() || row.model.isNotEmpty()) {
                    Text(row.display.ifEmpty { row.model }, style = theme.small(), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                }
                // The account serving it, only when there is more than one to tell apart (task 2181).
                ProviderServing.rowLabel(row, model.accountCount)?.let {
                    Text(it, style = theme.small(), maxLines = 1, softWrap = false, modifier = Modifier.testTag("row:${row.id}:account"))
                }
                Spacer(Modifier.weight(1f))
                StateIcon(row.state)
            }
            row.progress.running?.let { ProgressLine(model, it) }
        }
        // Outside the row's click target: a task this line names (#613) opens that task; the rest of the line opens this row's.
        LinkedText(
            model, "${row.project}, ${QueueWait.line(row)}", theme.small(),
            Modifier.fillMaxWidth().pointingHand().clickable { model.go(Page.Task(row.id)) }.testTag("row:${row.id}:wait"),
        )
        if (row.issue != 0L) {
            val uri = androidx.compose.ui.platform.LocalUriHandler.current
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                if (row.issue_url.isNotEmpty()) {
                    Link(
                        "issue #${row.issue}", theme.small(),
                        Modifier.testTag("issue:${row.id}"),
                    ) { runCatching { uri.openUri(row.issue_url) } }
                } else {
                    Text("issue #${row.issue}", style = theme.small())
                }
                if (row.state == "proposed" && model.canAct && "approve" in row.allowed_actions) {
                    PendingPill(model, row.id, "approve", "Approve", prominent = true, modifier = Modifier.testTag("row:${row.id}:approve")) { model.approve(row.id, MonitorModel.DEFAULT_APPROVAL_PRIORITY) }
                }
            }
        }
        if (row.blockers.isNotEmpty()) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text("blocked by", style = theme.small())
                row.blockers.forEach { b ->
                    Link("#$b", theme.small()) { model.go(Page.Task(b)) }
                }
            }
        }
    }
}
