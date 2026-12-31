// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.stateDescription
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.MasonTokens
import mason.monitor.*
import mason.v1.ProjectCard

/** The card's background: the health colour, or the plain surface for a quiet inactive card. */
internal fun Theme.projectBackground(t: ProjectCardTone): Color = when (t) {
    ProjectCardTone.INACTIVE -> surface
    ProjectCardTone.OK -> projectOk
    ProjectCardTone.WARN -> projectWarn
    ProjectCardTone.ERROR -> projectError
}

/** The controls band: grey when not active, else the card's own colour. */
internal fun Theme.projectBand(t: ProjectCardTone, active: Boolean): Color = if (active) projectBackground(t) else projectInactive

/** The Project view (decision 2889): one card per registered project in a wrapping grid, each as wide as a landing card. */
@Composable
fun ProjectsPage(model: MonitorModel) {
    val theme = LocalTheme.current
    Scrolling(model, ready = model.projectCards != null) {
        Text("Projects", style = theme.title())
        ProjectCardsGrid(model, model.projectCards?.cards.orEmpty())
        TestingPauseHost(model)
    }
}

/** The grid alone, so a test can draw it from fixture cards. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ProjectCardsGrid(model: MonitorModel, cards: List<ProjectCard>) {
    val theme = LocalTheme.current
    model.releaseSetupAsk?.let { p ->
        AlertDialog(
            onDismissRequest = { model.confirmReleaseSetup(false) },
            text = { Text(Releases.confirmSetupText(p)) },
            confirmButton = { TextButton(onClick = { model.confirmReleaseSetup(true) }, modifier = Modifier.testTag("releases-setup-yes")) { Text("Yes") } },
            dismissButton = { TextButton(onClick = { model.confirmReleaseSetup(false) }, modifier = Modifier.testTag("releases-setup-no")) { Text("No") } },
        )
    }
    model.ciSetupAsk?.let { ask ->
        AlertDialog(
            onDismissRequest = { model.confirmCiSetup(false) },
            text = { Text(CiCardContent.confirmSetupText(ask.project, ask.hasWorkflow)) },
            confirmButton = { TextButton(onClick = { model.confirmCiSetup(true) }, modifier = Modifier.testTag("ci-setup-yes")) { Text("Yes") } },
            dismissButton = { TextButton(onClick = { model.confirmCiSetup(false) }, modifier = Modifier.testTag("ci-setup-no")) { Text("No") } },
        )
    }
    ProblemSheetHost(model)
    ProblemSheetHost(model)
    val width = LandingCards.defaultWidth(MasonTokens.sizeSidebarWidth.toDouble()).dp
    FlowRow(
        Modifier.fillMaxWidth().testTag("projects:cards"),
        horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge),
        verticalArrangement = Arrangement.spacedBy(theme.spacingLarge),
    ) {
        cards.forEach { ProjectCardView(model, it, width) }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun ProjectCardView(model: MonitorModel, card: ProjectCard, width: androidx.compose.ui.unit.Dp) {
    val theme = LocalTheme.current
    val c = ProjectCardContent.of(card, model.canAct)
    var pausing by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(8.dp)
    Column(
        Modifier.width(width).clip(shape).border(BorderStroke(1.dp, theme.muted.copy(alpha = 0.3f)), shape)
            // A double-click anywhere on the card shows only this project; a single click on empty
            // space does nothing, and the inner controls take their own single click at once.
            .pointerInput(c.project) { detectTapGestures(onDoubleTap = { model.showProject(c.project) }) }
            .semantics { stateDescription = "Double-click to show only this project" }
            .testTag("project-card:${c.project}:${c.tone.name.lowercase()}"),
    ) {
        Column(
            Modifier.fillMaxWidth().background(theme.projectBackground(c.tone)).padding(theme.spacing),
            verticalArrangement = Arrangement.spacedBy(theme.spacing),
        ) {
            Row(
                Modifier.clickable { model.showProject(c.project) }.testTag("project-card:title:${c.project}"),
                horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall),
            ) {
                Text(c.project, style = theme.title())
                c.selfLabel?.let { Text(it, style = theme.small(color = theme.muted)) }
            }
            if (c.problems.isNotEmpty()) {
                ProblemRows(model, c)
            } else if (c.healthLine.isNotEmpty()) {
                Text(
                    c.healthLine,
                    style = theme.body(color = if (c.healthLevel == "error") theme.attention else theme.slow).copy(fontWeight = FontWeight.SemiBold),
                    modifier = Modifier.clickable { model.openHealth(c.healthOpen) }.testTag("project-card:health:${c.project}"),
                )
            }
            if (c.tiles.isNotEmpty()) {
                FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                    c.tiles.forEach { t ->
                        val tileShape = RoundedCornerShape(theme.radius)
                        Row(
                            Modifier.background(theme.surface, tileShape)
                                .border(BorderStroke(1.dp, if (t.wantsYou) theme.attention else theme.border), tileShape)
                                .clickable { model.openProjectState(c.project, t.state) }
                                .padding(horizontal = theme.spacingSmall, vertical = theme.spacingSmall)
                                .testTag("project-card:tile:${c.project}:${t.state}"),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall),
                        ) {
                            StateIcon(t.state)
                            Text("${t.count}", style = theme.body(color = if (t.wantsYou) theme.attention else theme.text).copy(fontWeight = FontWeight.SemiBold))
                        }
                    }
                }
            }
            CiCard(model, c)
            if (c.flaky != null || c.confirming != null) {
                Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                    c.mainGreen?.let { Text(it, style = theme.small(), modifier = Modifier.testTag("project-card:main-green:${c.project}")) }
                    c.flaky?.let { FlakyLine(model, it, "project-card:flaky:${c.project}") }
                    c.confirming?.let { Text(it, style = theme.small(color = theme.muted), modifier = Modifier.testTag("project-card:confirming:${c.project}")) }
                }
            }
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text(
                    "Releases ›", style = theme.body().copy(fontWeight = FontWeight.SemiBold),
                    modifier = Modifier.clickable { model.openProjectReleases(c.project) }.testTag("project-card:releases:${c.project}"),
                )
                if (c.releaseProgress.isNotEmpty()) {
                    Text("Building ${c.releaseProgress}", style = theme.small(color = theme.muted), modifier = Modifier.testTag("project-card:release-progress:${c.project}"))
                } else if (c.releaseLatest.isNotEmpty()) {
                    Text("Latest ${c.releaseLatest}", style = theme.small(color = theme.muted))
                }
                if (c.releasesLoading) {
                    Text("Loading…", style = theme.small(color = theme.muted), modifier = Modifier.testTag("project-card:release-loading:${c.project}"))
                }
                if (c.setUpReleases && model.canAct) {
                    OutlinedButton(onClick = { model.openReleaseSetupFor(c.project) }, modifier = Modifier.testTag("project-card:setup-releases:${c.project}")) { Text("Set up releases") }
                }
            }
        }
        if (c.showExpress || c.showPause || model.placement(PlacementScope.Project(c.project)) != null) {
            Column(
                Modifier.fillMaxWidth().background(theme.projectBand(c.tone, c.active)).padding(theme.spacing),
                verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
            ) {
                PlacementControl(model, PlacementScope.Project(c.project), stacked = true)
                if (c.showExpress || c.showPause) {
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                        if (c.showPause) {
                            OutlinedButton(onClick = { pausing = true }, modifier = Modifier.testTag("project-card:pause:${c.project}")) { Text(c.pauseLabel) }
                        } else {
                            Spacer(Modifier)
                        }
                        if (c.showExpress) {
                            OutlinedButton(onClick = { if (model.landingCard(c.project)?.let { activeTestingPause(it) } != null) model.askResumeTesting(c.project) else model.askExpress(card) }, modifier = Modifier.testTag("express:${c.project}")) { Text(c.expressLabel) }
                        }
                    }
                }
            }
        }
    }
    if (pausing) {
        AlertDialog(
            onDismissRequest = { pausing = false },
            text = { Text(c.pauseConfirm) },
            confirmButton = {
                TextButton(onClick = { pausing = false; model.togglePause(c.project, c.paused) }, modifier = Modifier.testTag("project-card:pause-confirm")) { Text(c.pauseLabel) }
            },
            dismissButton = { TextButton(onClick = { pausing = false }) { Text("Cancel") } },
        )
    }
}

/**
 * The CI card: a status dot, the word, the commit and its age, a link to the run, and the setup's button.
 * Red only for a red CI.
 */
@Composable
internal fun CiCard(model: MonitorModel, c: ProjectCardContent) {
    val theme = LocalTheme.current
    val uri = androidx.compose.ui.platform.LocalUriHandler.current
    val ci = c.ci
    val shape = RoundedCornerShape(theme.radius)
    val red = ci.tone.redBackground
    val warn = ci.tone == CiCardTone.WARN
    Column(
        Modifier.fillMaxWidth().background(if (red) theme.ciRedBackground else if (warn) theme.projectWarn else theme.surface, shape)
            .border(BorderStroke(1.dp, if (red) theme.ciRed else if (warn) theme.slow else theme.border), shape)
            .padding(theme.spacingSmall)
            .testTag("project-card:ci:${c.project}:${ci.tone.name.lowercase()}"),
    ) {
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall),
    ) {
        if (ci.muted) {
            Text(ci.word, style = theme.small(color = theme.ciMuted))
        } else {
            Box(Modifier.size(10.dp).background(theme.ciDot(ci.tone), androidx.compose.foundation.shape.CircleShape))
            Text(ci.word, style = theme.small().copy(fontWeight = FontWeight.SemiBold))
            if (ci.sha.isNotEmpty()) Text(ci.sha, style = theme.small(color = theme.ciMuted))
            if (ci.age.isNotEmpty()) Text(ci.age, style = theme.small(color = theme.ciMuted))
            ci.link?.let { url ->
                Link(CiCardContent.LINK_TITLE, modifier = Modifier.testTag("project-card:ci-link:${c.project}")) { runCatching { uri.openUri(url) } }
            }
        }
    }
    if (ci.note.isNotEmpty()) Text(ci.note, style = theme.small(color = theme.ciMuted))
    if (ci.fullLine.isNotEmpty()) {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            Text(
                ci.fullLine,
                style = theme.small(color = if (ci.fullTone.redBackground) theme.ciRed else if (ci.fullTone == CiCardTone.WARN) theme.slow else theme.ciMuted),
                modifier = Modifier.testTag("project-card:ci-full:${c.project}"),
            )
            ci.fullLink?.let { url ->
                Link(CiCardContent.LINK_TITLE) { runCatching { uri.openUri(url) } }
            }
        }
    }
    if (ci.setUp) {
        OutlinedButton(onClick = { model.askCiSetup(c.project, ci.hasWorkflow) }, modifier = Modifier.testTag("project-card:setup-ci:${c.project}")) { Text("Set up CI") }
    }
    if (ci.openChat) {
        OutlinedButton(onClick = { model.openCiSetupChat(c.project) }, modifier = Modifier.testTag("project-card:setup-ci-open:${c.project}")) { Text("Open chat") }
    }
    }
}
