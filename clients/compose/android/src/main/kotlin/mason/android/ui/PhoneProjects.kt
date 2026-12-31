// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.CiSetup

/** What the phone's read-only project card shows. It has no control entries by construction. */
data class PhoneProjectCard(
    val content: ProjectCardContent,
    /** Always empty: the phone has no Express, Pause or Change placement controls. */
    val controls: List<String>,
    /** "Not set up" (muted) when the project has no releases; null otherwise. */
    val releasesNote: String?,
    /** "Not set up" (muted) beside "No CI configured" when CI could be set up; null otherwise. */
    val ciNote: String?,
    /** "Runs on" text for the bottom band; null hides the band. */
    val runsOn: String?,
    val bandLabel: String?,
) {
    /** The row title: the name, with the self label after it when there is one. */
    val title: String get() = content.selfLabel?.let { "${content.project} · $it" } ?: content.project
    val tag: String get() = "project-card:${content.project}:${content.tone}"
}

/** The cards in the order the daemon sent them (self first), worked out without a device. */
fun phoneProjects(model: MonitorModel): List<PhoneProjectCard> = model.projectCardContents.map { c ->
    PhoneProjectCard(
        content = c,
        controls = emptyList(),
        releasesNote = if (c.setUpReleases) "Not set up" else null,
        ciNote = if (c.ci.setup == CiSetup.CI_SETUP_NONE) "Not set up" else null,
        runsOn = model.placementText(PlacementScope.Project(c.project)),
        bandLabel = if (c.paused) "Paused" else null,
    )
}

private fun projectBackground(t: ProjectCardTone): Color = when (t) {
    ProjectCardTone.INACTIVE -> Color.Unspecified
    ProjectCardTone.OK -> Color(0xFFDDF3DF)
    ProjectCardTone.WARN -> Color(0xFFFFF3C4)
    ProjectCardTone.ERROR -> Color(0xFFFFDAD6)
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ProjectsPage(model: MonitorModel, onOpen: (Page) -> Unit) {
    val cards = phoneProjects(model)
    if (model.projectCards == null) {
        Text("Loading projects…", Modifier.padding(16.dp))
        return
    }
    PhoneProblemSheet(model)
    // The project whose flaky list is open.
    var flakyOf by remember { mutableStateOf<String?>(null) }
    cards.firstOrNull { it.content.project == flakyOf }?.content?.flaky?.let { PhoneFlakySheet(it, { flakyOf = null }, onOpen) }
    Column(Modifier.fillMaxWidth().padding(12.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        for (p in cards) {
            val c = p.content
            val bg = projectBackground(c.tone).let { if (it == Color.Unspecified) MaterialTheme.colorScheme.surface else it }
            val band = if (c.active) bg else MaterialTheme.colorScheme.surfaceVariant
            Surface(color = bg, shape = MaterialTheme.shapes.medium, tonalElevation = 1.dp, modifier = Modifier.fillMaxWidth()) {
                Column(Modifier.fillMaxWidth().testTag(p.tag)) {
                    Column(Modifier.fillMaxWidth().padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text(
                            p.title,
                            Modifier.clickable { model.showProject(c.project); onOpen(Page.Home) },
                            style = MaterialTheme.typography.titleMedium, fontWeight = FontWeight.Bold,
                        )
                        if (c.problems.isNotEmpty()) PhoneProblemRows(model, c, onOpen)
                        else if (c.healthLine.isNotEmpty()) Text(
                            c.healthLine,
                            Modifier.clickable { Page.from(c.healthOpen)?.let(onOpen) }.testTag("project-card:health:${c.project}"),
                            style = MaterialTheme.typography.bodyMedium,
                        )
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            for (t in c.tiles) {
                                Surface(
                                    color = if (t.wantsYou) MaterialTheme.colorScheme.errorContainer else MaterialTheme.colorScheme.surfaceVariant,
                                    shape = MaterialTheme.shapes.small,
                                    modifier = Modifier.clickable { model.openProjectState(c.project, t.state); onOpen(Page.sectionPage(t.state) ?: Page.Home) },
                                ) {
                                    Column(Modifier.padding(horizontal = 12.dp, vertical = 6.dp)) {
                                        Text("${t.count}", style = MaterialTheme.typography.titleMedium)
                                        Text(t.label, style = MaterialTheme.typography.bodySmall)
                                    }
                                }
                            }
                        }
                        val ci = c.ci
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text(
                                listOf("CI ${ci.word}", ci.sha, ci.age, ci.line.takeIf { it != ci.word }.orEmpty()).filter { it.isNotEmpty() }.joinToString(" · "),
                                style = MaterialTheme.typography.bodySmall,
                            )
                            p.ciNote?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                        }
                        c.mainGreen?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
                        c.flaky?.let { f -> PhoneFlakyLine(f.line, "project-card:flaky:${c.project}") { flakyOf = c.project } }
                        c.confirming?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant) }
                        // A warning is yellow and says so; a red or warned full run is on the desktop monitor's card.
                        if (ci.tone == CiCardTone.WARN || ci.fullTone == CiCardTone.WARN) Text(
                            (if (ci.tone == CiCardTone.WARN) "CI" else "Full CI") + " warning: only tests of a warning-only group failed",
                            Modifier.background(projectBackground(ProjectCardTone.WARN)).padding(4.dp).testTag("project-card:ci-warn:${c.project}"),
                            style = MaterialTheme.typography.bodySmall, color = Color(0xFF14171A),
                        )
                        if (p.releasesNote != null) {
                            Text("Releases: ${p.releasesNote}", style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                        } else {
                            Text("Releases ›", Modifier.clickable { model.openProjectReleases(c.project); onOpen(Page.Releases) }, style = MaterialTheme.typography.bodyMedium)
                            if (c.releaseProgress.isNotEmpty()) Text("Building ${c.releaseProgress}", style = MaterialTheme.typography.bodySmall)
                            else if (c.releaseLatest.isNotEmpty()) Text("Latest ${c.releaseLatest}", style = MaterialTheme.typography.bodySmall)
                        }
                    }
                    if (p.runsOn != null || p.bandLabel != null) {
                        FlowRow(
                            Modifier.fillMaxWidth().background(band).padding(horizontal = 12.dp, vertical = 8.dp),
                            horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            p.bandLabel?.let { Text(it, style = MaterialTheme.typography.labelMedium) }
                            if (p.runsOn != null) {
                                Text("Runs on", style = MaterialTheme.typography.labelMedium)
                                Text(p.runsOn, style = MaterialTheme.typography.bodySmall)
                            }
                        }
                    }
                }
            }
        }
    }
}
