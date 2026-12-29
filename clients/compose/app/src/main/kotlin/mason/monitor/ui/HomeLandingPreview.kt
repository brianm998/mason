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
import mason.monitor.LandingCards
import mason.monitor.LandingPreview
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.monitor.TaskCardSize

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
    preview.waitingLine?.let { Text(it, style = theme.body(color = theme.muted)) }
}

@Composable
private fun HomeLandingProject(model: MonitorModel, project: LandingPreview.Project, modifier: Modifier) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    Column(
        modifier.background(theme.accent.copy(alpha = 0.06f), shape)
            .pointingHand().clickable(role = Role.Button) { model.openLanding(project.name) }
            .testTag("home:landing-project:${project.name}").padding(theme.spacing),
        verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            Text(project.name, style = theme.body(FontWeight.SemiBold), modifier = Modifier.weight(1f))
            ExpressButton(model, project.name)
            Text("›", style = theme.small(color = theme.muted))
        }
        // A click on a batch line opens that batch's page (#2988).
        project.batchSummaries.forEachIndexed { i, line ->
            val id = project.batchIds[i]
            Text(line, style = theme.small(), modifier = Modifier.clickable(role = Role.Button) { model.go(LandingCards.batchRoute(id)) }
                .testTag("home:landing-batch:$id"))
        }
        project.batchesWithSteps.forEach { key(model.project, model.homeFrom) { LandingStepStrip(it, model.daemonNow()) } }
        TestingPausedPill(model, project.name)
        Text("${project.queuedCount} queued", style = theme.small(color = theme.muted))
        project.attentionLines.forEach { Text(it, style = theme.small(color = theme.attention)) }
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val width = maxWidth
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                project.tasks.forEach { item ->
                    TaskCard(LandingCards.taskContent(item), TaskCardSize.S, width = width, model = model,
                        open = { model.go(Page.Task(it)) })
                }
            }
        }
        if (project.moreTasks > 0) Text("+${project.moreTasks}", style = theme.small(color = theme.muted))
    }
}
