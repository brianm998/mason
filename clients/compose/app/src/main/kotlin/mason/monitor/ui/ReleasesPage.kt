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

/** The Releases page (#1691): one card per train of every project (or the selected one), then a Not set up card. */
@Composable
fun ReleasesPage(model: MonitorModel) {
    val theme = LocalTheme.current
    ReleaseSettingsSheet(model)
    Scrolling(model) {
        Text("Releases", style = theme.title())
        model.releaseSetupAsk?.let { p ->
            androidx.compose.material3.AlertDialog(
                onDismissRequest = { model.confirmReleaseSetup(false) },
                text = { Text(Releases.confirmSetupText(p)) },
                confirmButton = { TextButton(onClick = { model.confirmReleaseSetup(true) }, modifier = Modifier.testTag("releases-setup-yes")) { Text("Yes") } },
                dismissButton = { TextButton(onClick = { model.confirmReleaseSetup(false) }, modifier = Modifier.testTag("releases-setup-no")) { Text("No") } },
            )
        }
        val views = Releases.projectViews(model.releases, model.project)
        val cards = Releases.cards(views)
        val unconfigured = Releases.unconfigured(views)
        if (model.releases == null) ViewLoading(model, mason.monitor.AwaitedView.Releases)
        views.filter { it.problem.isNotEmpty() }.forEach { Text(it.problem, style = theme.body(color = theme.attention)) }
        // The night across every project, whichever one is selected.
        model.releases?.night?.let { TonightCard(model, it) }
        Row(
            Modifier.horizontalScroll(rememberScrollState()).testTag("releases:cards"),
            horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge),
            verticalAlignment = Alignment.Top,
        ) {
            cards.forEach { ReleasesCard(model, it.project, it.train) }
            if (unconfigured.isNotEmpty()) UnconfiguredCard(model, unconfigured)
        }
        ReleaseDialogUi(model)
        ReleasePlanPickerUi(model)
    }
}

/** Tonight (task 4299): the night's order, one row per train, then what became of last night. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun TonightCard(model: MonitorModel, night: mason.v1.ReleaseNight) {
    val theme = LocalTheme.current
    Column(
        Modifier.fillMaxWidth().testTag(Releases.TONIGHT_CARD_ID)
            .background(theme.surface, RoundedCornerShape(theme.radius)).padding(theme.spacingLarge),
        verticalArrangement = Arrangement.spacedBy(theme.spacing),
    ) {
        Text("Tonight", style = theme.title())
        Text(night.heading, style = theme.small(color = theme.muted))
        if (night.note.isNotEmpty()) Text(night.note, style = theme.small(color = theme.attention))
        if (night.rows.isEmpty()) Text("Nothing to build.", style = theme.body(color = theme.muted))
        night.rows.forEach { r ->
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text(Releases.nightRowText(r), style = theme.body(), modifier = Modifier.testTag(Releases.nightRowId(r)))
                Text(r.reason, style = theme.small(color = theme.muted))
                if (r.controls) {
                    // Below the reason, and wrapping, so that no reason or text size pushes them out.
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                        listOf(
                            Triple("First tonight", "first", true),
                            Triple("Skip tonight", "skip", true),
                            Triple("Undo", "clear", r.request.isNotEmpty()),
                        ).forEach { (title, what, on) ->
                            TextButton(
                                onClick = { model.askTonight(what, r.project) }, enabled = on && model.canAct,
                                modifier = Modifier.testTag(Releases.nightButtonId(what, r.project)),
                            ) { Text(title) }
                        }
                    }
                }
            }
        }
        model.releaseNightAnswer?.takeIf { it.isNotEmpty() }?.let {
            Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag(Releases.TONIGHT_ANSWER_ID))
        }
        if (night.last_night.isNotEmpty()) {
            Text("Last night", style = theme.body())
            night.last_night.forEach { Text(it, style = theme.small(color = theme.muted)) }
        }
    }
}

/** The final card: every project with no release train, each with its Set up release button (or, while a setup runs, its progress and Open chat). */
@Composable
internal fun UnconfiguredCard(model: MonitorModel, entries: List<Releases.Card>) {
    val theme = LocalTheme.current
    Column(
        Modifier.width(LandingCards.defaultWidth(model.sidebarBase).dp).testTag(Releases.UNCONFIGURED_CARD_ID)
            .background(theme.surface, RoundedCornerShape(theme.radius)).padding(theme.spacingLarge),
        verticalArrangement = Arrangement.spacedBy(theme.spacing),
    ) {
        Text(Releases.UNCONFIGURED_TITLE, style = theme.title())
        entries.forEach { e ->
            val setting = e.train.setup == mason.v1.SetupState.SETUP_SETTING_UP
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically) {
                Text(e.project, style = theme.body(), modifier = Modifier.weight(1f))
                if (setting) Text(Releases.statusText(e.train.setup), style = theme.small(color = theme.muted))
                else TextButton(
                    onClick = { model.openReleaseSetupFor(e.project) }, enabled = model.canAct,
                    modifier = Modifier.testTag(Releases.setupButtonId(e.project)),
                ) { Text("Set up release") }
            }
            if (setting) {
                Column(Modifier.testTag(Releases.setupProgressId(e.project))) {
                    Releases.setupProgress(e.train).forEach { (step, state) ->
                        val mark = when (state) { "done" -> "✓"; "doing" -> "…"; else -> "·" }
                        Text("$mark $step", style = theme.small(color = if (state == "pending") theme.muted else theme.accent))
                    }
                }
                TextButton(onClick = { model.openReleaseSetupChat(e.project) }, modifier = Modifier.testTag(Releases.setupOpenId(e.project))) { Text("Open chat") }
            }
            DownloadsLine(model, e.project, e.train, false)
        }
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
                    onClick = { model.openReleaseSetup(t.setup, project) }, enabled = g.enabled,
                    modifier = Modifier.testTag(Releases.gearId(project)).semantics { contentDescription = g.label },
                ) { Text("⚙") }
            }
        }
        if (t.setup != mason.v1.SetupState.SETUP_CONFIGURED) {
            Text(Releases.statusText(t.setup), style = theme.body(color = theme.muted), modifier = Modifier.testTag("releases:setup:$project"))
            if (t.setup == mason.v1.SetupState.SETUP_SETTING_UP) {
                Column(Modifier.testTag(Releases.setupProgressId(project))) {
                    Releases.setupProgress(t).forEach { (step, state) ->
                        val mark = when (state) { "done" -> "✓"; "doing" -> "…"; else -> "·" }
                        Text("$mark $step", style = theme.small(color = if (state == "pending") theme.muted else theme.accent))
                    }
                }
                if (!readOnly) {
                    TextButton(onClick = { model.openReleaseSetupChat(project) }, modifier = Modifier.testTag(Releases.setupOpenId(project))) { Text("Open chat") }
                }
            }
            DownloadsLine(model, project, t, readOnly)
            return@Column
        }
        t.failure?.let { f ->
            val color = if (Releases.isWarning(f)) theme.slow else theme.attention
            Column(Modifier.clickable { model.go(Page.Release(f.build?.id ?: 0L)) }.testTag(Releases.failureId(project))) {
                Text(f.line, style = theme.body(color = color))
                Text(Releases.shippedText(f), style = theme.small(color = color))
            }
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
        val pub = t.last_public
        Text(
            Releases.publicText(t), style = theme.body(),
            modifier = (if (pub != null && pub.id != 0L) Modifier.clickable { model.go(Page.Release(pub.id)) } else Modifier).testTag("releases:public:$project"),
        )
        DownloadsLine(model, project, t, readOnly)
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
        // With a failure line above, the daemon's outlook would only say it again.
        if (t.outlook.isNotEmpty() && t.failure == null) Text(t.outlook, style = theme.small(color = theme.muted))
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

/** The downloads line, tracking text and sparkline; nothing when the train has no downloads. A project with a GitHub repo and no release setup shows it too (#2483). */
@Composable
internal fun DownloadsLine(model: MonitorModel, project: String, t: TrainReleases, readOnly: Boolean) {
    val theme = LocalTheme.current
    ReleaseDownloads.line(t)?.let { text ->
        val d = t.downloads!!
        val asOf = ReleaseDownloads.asOfText(d)
        // No TooltipArea here: the as-of time rides on the line's accessibility description instead.
        TextButton(
            onClick = { model.go(Page.Downloads) }, enabled = ReleaseDownloads.DOWNLOADS_OPEN_ENABLED,
            modifier = Modifier.testTag(ReleaseDownloads.lineId(project)).semantics { contentDescription = "$text, $asOf" },
        ) { Text(text, style = theme.body()) }
        Text(asOf, style = theme.small(color = theme.muted), modifier = Modifier.testTag("releases:downloads-asof:$project"))
        ReleaseDownloads.trackingLine(d)?.let {
            Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag(ReleaseDownloads.trackingId(project)))
        }
        if (!readOnly && d.total > 0) DownloadsSparkline(d.daily_30, Modifier.testTag(ReleaseDownloads.sparkId(project)))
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
        Releases.Dot.Unconfirmed -> theme.slow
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
