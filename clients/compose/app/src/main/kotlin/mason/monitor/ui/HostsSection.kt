// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.HostRun
import mason.v1.HostView

/** The width of a host card on a wide screen, in dp; its task cards take the inner width. */
private const val HOST_CARD_WIDTH = 340.0

/**
 * Home's Hosts section (#1156): one card per host (this Mac, each node, GitHub) in the Landing page's project-card
 * style, with a task card for each task running on it now. Hidden on a single-machine install with nothing running.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun HostsSection(model: MonitorModel) {
    val theme = LocalTheme.current
    val hosts = Hosts.visible(model.home) ?: return
    Section("Hosts", modifier = Modifier.testTag("hosts")) {
        FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
            hosts.forEach { HostCard(model, it) }
        }
    }
}

@Composable
private fun HostCard(model: MonitorModel, h: HostView) {
    val theme = LocalTheme.current
    val cards = Hosts.cards(h)
    val inner = LandingCards.innerWidth(HOST_CARD_WIDTH, theme.spacingLarge.value.toDouble())
    val size = LandingCards.taskCardSize(inner)
    Column(
        Modifier.width(HOST_CARD_WIDTH.dp).background(theme.surface, RoundedCornerShape(theme.radius))
            .padding(theme.spacingLarge).testTag("hosts:${h.kind}:${h.name}"),
        verticalArrangement = Arrangement.spacedBy(theme.spacing),
    ) {
        Text(Hosts.title(h), style = theme.title())
        if (h.status.isNotEmpty()) Text(h.status, style = theme.small(color = theme.muted))
        if (h.runs.isEmpty()) Text("idle", style = theme.small(color = theme.muted), modifier = Modifier.testTag("hosts:idle:${h.name}"))
        cards.tasks.forEach { t ->
            TaskCard(
                TaskCardContent.of(t.row), size, width = inner.dp, model = model,
                open = { model.go(Page.Task(it)) },
                tagPrefix = "hosts:card:${h.name}:${t.row.id}",
                accessory = {
                    Column(Modifier.padding(top = theme.spacingSmall), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                        t.runs.forEach { HostRunLine(model, it) }
                    }
                },
            )
        }
        cards.other.forEachIndexed { i, r ->
            Column(
                Modifier.fillMaxWidth().background(theme.background, RoundedCornerShape(6.dp)).padding(theme.spacingSmall)
                    .testTag("hosts:run:${h.name}:$i"),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(Hosts.label(r), style = theme.body(FontWeight.SemiBold))
                HostRunLine(model, r)
            }
        }
    }
}

/** One run: what runs, its state and how long, and the GitHub run's link. */
@Composable
private fun HostRunLine(model: MonitorModel, r: HostRun) {
    val theme = LocalTheme.current
    val uri = LocalUriHandler.current
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(Hosts.runLine(r, model.daemonNow()), style = theme.small(color = theme.muted))
        if (Linkify.isWebUrl(r.url)) {
            Link("open on GitHub", theme.small(), Modifier.testTag("hosts:link:${r.url}")) { uri.openUri(r.url) }
        }
    }
}

/** What Home and the Hosts page both show: the machines, then the CPU and Disk row. One view, so the two never drift apart (#3056). */
@Composable
internal fun HostsContent(model: MonitorModel) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        HostsSection(model)
        CpuDiskRow(model)
    }
}

/** `mason://hosts`. */
@Composable
internal fun HostsPage(model: MonitorModel) {
    val theme = LocalTheme.current
    Scrolling(model, ready = true) {
        Text("Hosts", style = theme.title(), modifier = Modifier.testTag("hosts-title"))
        HostsContent(model)
    }
}
