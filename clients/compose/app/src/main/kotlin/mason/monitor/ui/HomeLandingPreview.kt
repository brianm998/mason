// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.LandingPreview
import mason.monitor.MonitorModel

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun HomeLandingPreview(model: MonitorModel) {
    val theme = LocalTheme.current
    val landing = model.landing
    if (landing == null) {
        ViewLoading(model, mason.monitor.AwaitedView.Landing)
        return
    }
    val cards = landing.cards
    val preview = remember(cards) { LandingPreview(cards) }
    if (preview.isEmpty) {
        Text("Nothing is landing.", style = theme.body(color = theme.muted))
        return
    }
    if (preview.projects.isNotEmpty()) {
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val minimum = LandingPreview.cardMinimumWidth(theme.scale, theme.spacing.value.toDouble()).dp
            val columns = ((maxWidth + theme.spacing) / (minimum + theme.spacing)).toInt()
                .coerceIn(1, preview.projects.size)
            val width = (maxWidth - theme.spacing * (columns - 1)) / columns
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(theme.spacing),
                verticalArrangement = Arrangement.spacedBy(theme.spacing),
                maxItemsInEachRow = columns,
            ) {
                preview.projects.forEach { project -> HomeLandingProject(model, project, Modifier.width(width)) }
            }
        }
    }
    if (preview.moreProjects > 0) Text("+${preview.moreProjects} more projects", style = theme.small(color = theme.muted))
    preview.idleLine?.let { Text(it, style = theme.body(color = theme.muted)) }
}

/**
 * One project (#4288): its problems a line each, its first running batches as the Landing page's compact
 * cards, and the counts. A click opens the project on Landing; a batch card opens its page as it does there.
 */
@Composable
private fun HomeLandingProject(model: MonitorModel, project: LandingPreview.Project, modifier: Modifier) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    fun open() = model.openLanding(project.name)
    Column(
        modifier.background(theme.accent.copy(alpha = 0.06f), shape)
            .pointingHand().clickable(role = Role.Button) { open() }
            .testTag("home:landing-project:${project.name}").padding(theme.spacing),
        verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            Text(project.name, style = theme.body(FontWeight.SemiBold), modifier = Modifier.weight(1f))
            ExpressButton(model, project.name)
            Text("›", style = theme.small(color = theme.muted))
        }
        TestingPausedPill(model, project.name)
        project.problems.forEach { ProblemText(model, project.name, it, oneLine = true) }
        // The Landing page's own card, so a batch looks and opens the same in both places.
        project.batches.forEach { card ->
            key(card.id) { LandingBatchCard(model, card, "home:landing-batch:${card.id}") }
        }
        @Composable fun link(text: String, tag: String) {
            Text(text, style = theme.small(color = theme.muted),
                modifier = Modifier.pointingHand().clickable(role = Role.Button) { open() }.testTag(tag))
        }
        if (project.moreBatches > 0) {
            link("+${project.moreBatches} more batches", "home:landing-more-batches:${project.name}")
        }
        link("${project.queuedCount} queued", "home:landing-queued:${project.name}")
    }
}
