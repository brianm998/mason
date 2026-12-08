// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.TrainReleases

/** The Releases page (#1691): one card per train of the selected project, laid out like the Landing page. */
@Composable
fun ReleasesPage(model: MonitorModel) {
    val theme = LocalTheme.current
    Scrolling(model) {
        Text("Releases", style = theme.title())
        val r = model.releases
        if (model.project.isEmpty()) {
            Text("Pick a project to see its releases", style = theme.body(color = theme.muted), modifier = Modifier.testTag("releases:pick"))
        } else if (r != null) {
            if (r.problem.isNotEmpty()) Text(r.problem, style = theme.body(color = theme.attention))
            Row(
                Modifier.horizontalScroll(rememberScrollState()).testTag("releases:cards"),
                horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge),
                verticalAlignment = Alignment.Top,
            ) {
                Releases.trains(r).forEach { ReleasesCard(model, r.project, it) }
            }
        }
        ReleaseDialogUi(model)
        ReleasePlanPickerUi(model)
    }
}

/** One train: counts, last public build, drafts, next build, triggers, Release now and the gear. */
@Composable
internal fun ReleasesCard(model: MonitorModel, project: String, t: TrainReleases, readOnly: Boolean = false) {
    val theme = LocalTheme.current
    var open by remember { mutableStateOf<String?>(null) }
    Column(
        Modifier.width(LandingCards.defaultWidth(model.sidebarBase).dp).testTag(Releases.cardId(project))
            .background(theme.surface, RoundedCornerShape(theme.radius)).padding(theme.spacingLarge),
        verticalArrangement = Arrangement.spacedBy(theme.spacing),
    ) {
        Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
            Text(project, style = theme.title(), modifier = Modifier.weight(1f))
            if (!readOnly) {
                val g = Releases.gear(t.setup)
                TextButton(
                    onClick = { model.openReleaseSetup(t.setup) }, enabled = g.enabled,
                    modifier = Modifier.testTag(Releases.gearId(project)).semantics { contentDescription = g.label },
                ) { Text("⚙") }
            }
        }
        if (t.setup != mason.v1.SetupState.SETUP_CONFIGURED) {
            Text(Releases.gear(t.setup).label, style = theme.body(color = theme.muted), modifier = Modifier.testTag("releases:setup:$project"))
            return@Column
        }
        Releases.buildingLine(t)?.let { Text(it, style = theme.body(), modifier = Modifier.testTag("releases:building:$project")) }
        if (t.problem.isNotEmpty()) Text(t.problem, style = theme.body(color = theme.attention))
        t.counts?.let { c ->
            Releases.countKinds(c).forEach { k ->
                Text(
                    "${k.n} ${k.title}", style = theme.body(),
                    modifier = Modifier.clickable { open = if (open == k.kind) null else k.kind }.testTag(Releases.countsId(k.kind, project)),
                )
                if (open == k.kind) NotInView()
            }
        }
        Text(
            "${t.superseded} not counted", style = theme.small(color = theme.muted),
            modifier = Modifier.clickable { open = if (open == "not-counted") null else "not-counted" }.testTag(Releases.countsId("not-counted", project)),
        )
        if (open == "not-counted") NotInView()
        Text(Releases.publicText(t), style = theme.body(), modifier = Modifier.testTag("releases:public:$project"))
        ReleaseDownloads.line(t)?.let { text ->
            val d = t.downloads!!
            val asOf = ReleaseDownloads.asOfText(d)
            // No TooltipArea here: the as-of time rides on the line's accessibility description instead.
            TextButton(
                onClick = {}, enabled = ReleaseDownloads.DOWNLOADS_OPEN_ENABLED,
                modifier = Modifier.testTag(ReleaseDownloads.lineId(project)).semantics { contentDescription = "$text, $asOf" },
            ) { Text(text, style = theme.body()) }
            Text(asOf, style = theme.small(color = theme.muted), modifier = Modifier.testTag("releases:downloads-asof:$project"))
            ReleaseDownloads.trackingLine(d)?.let {
                Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag(ReleaseDownloads.trackingId(project)))
            }
            if (!readOnly && d.total > 0) DownloadsSparkline(d.daily_30, Modifier.testTag(ReleaseDownloads.sparkId(project)))
        }
        val drafts = t.drafts
        if (drafts != null && drafts.count > 0) {
            Text(
                "${Releases.draftsText(t)}, newest ${drafts.newest_version} (b${drafts.newest_build}): publish on GitHub",
                style = theme.body(), modifier = Modifier.testTag("releases:drafts:$project"),
            )
        } else Text("No drafts", style = theme.small(color = theme.muted))
        Releases.nextText(t).takeIf { it.isNotEmpty() }?.let { Text(it, style = theme.body(), modifier = Modifier.testTag("releases:next:$project")) }
        if (t.triggers.isNotEmpty()) {
            Text("Triggers: ${t.triggers.joinToString(", ")}", style = theme.small(color = theme.muted), modifier = Modifier.testTag("releases:triggers:$project"))
        }
        if (t.outlook.isNotEmpty()) Text(t.outlook, style = theme.small(color = theme.muted))
        if (!readOnly) {
            val r = Releases.releaseNow(t)
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                TextButton(onClick = { model.openReleaseDialog(t) }, enabled = r.enabled && model.canAct, modifier = Modifier.testTag("releases-now:$project")) { Text("Release now") }
                TextButton(onClick = { model.openReleasePlan(t.name) }, enabled = model.canAct, modifier = Modifier.testTag("releases-plan:$project")) { Text("Build when these land…") }
            }
            if (!r.enabled && r.reason.isNotEmpty()) Text(r.reason, style = theme.small(color = theme.muted))
            else ReleaseDialog.disabledReason(model.canAct)?.let { Text(it, style = theme.small(color = theme.muted)) }
        }
    }
}

/** A small line of the last 30 days' downloads, drawn on a Canvas like the CPU graph. */
@Composable
internal fun DownloadsSparkline(values: List<Int>, modifier: Modifier = Modifier) {
    val theme = LocalTheme.current
    val color = theme.accent
    Canvas(modifier.fillMaxWidth().height(theme.cell * 2)) {
        val pts = GraphLayout.sparkline(values, size.width.toDouble(), size.height.toDouble() - 2.0)
        if (pts.isEmpty()) return@Canvas
        val path = Path()
        pts.forEachIndexed { i, p ->
            if (i == 0) path.moveTo(p.x.toFloat(), p.y.toFloat() + 1f) else path.lineTo(p.x.toFloat(), p.y.toFloat() + 1f)
        }
        drawPath(path, color, style = Stroke(width = 1.5f))
    }
}

@Composable
private fun NotInView() {
    val theme = LocalTheme.current
    Text("The list is not in the view yet.", style = theme.small(color = theme.muted), modifier = Modifier.padding(start = theme.spacingLarge))
}

/** The sidebar's Releases row: a status dot and one line. */
@Composable
internal fun ReleasesRowView(model: MonitorModel, project: String, t: TrainReleases, count: Int) {
    val theme = LocalTheme.current
    val dot = when (Releases.statusDot(t)) {
        Releases.Dot.Idle -> theme.muted
        Releases.Dot.Running -> theme.accent
        Releases.Dot.Failed -> theme.attention
        Releases.Dot.Unconfigured -> theme.muted.copy(alpha = 0.4f)
    }
    Row(
        Modifier.fillMaxWidth().background(if (model.page == Page.Releases) theme.accent.copy(alpha = 0.18f) else Color.Transparent)
            .clickable { model.openReleases(project) }
            .padding(horizontal = theme.spacing, vertical = theme.spacingSmall + 2.dp).testTag(Releases.sidebarId(project)),
        horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall),
    ) {
        Box(Modifier.padding(top = 5.dp).size(8.dp).background(dot, CircleShape))
        Text(Releases.sidebarLine(project, t, count), style = theme.body())
    }
}

@Composable
internal fun ReleasesHintView() {
    val theme = LocalTheme.current
    Text(
        "Pick a project to see its releases", style = theme.body(color = theme.muted),
        modifier = Modifier.padding(horizontal = theme.spacing, vertical = theme.spacingSmall + 2.dp).testTag("sidebar:releases"),
    )
}
