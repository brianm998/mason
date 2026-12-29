// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import mason.monitor.FailedItems
import mason.monitor.FailedPage
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.monitor.*
import mason.v1.AttentionItem

/** One block per failed task: its link line, the failure, then what the task page shows first (card, "Diagnosing…" or the buttons). */
@Composable
fun FailedQuestions(model: MonitorModel, items: List<AttentionItem>) {
    val theme = LocalTheme.current
    items.forEach { a ->
        val t = a.task ?: return@forEach
        val page = FailedItems.choose(a)
        Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("failed:${t.id}")) {
            Link("${t.project} ${t.key}: ${t.title}, ${FailedItems.ago(a, model.daemonNow())}", theme.body(FontWeight.SemiBold)) { model.go(Page.Task(t.id)) }
            if (a.failure.isNotEmpty()) LinkedText(model, "Failed: ${a.failure}", theme.body(color = theme.attention), Modifier.testTag("failed:failure:${t.id}"))
            if (page == FailedPage.Card) a.card?.let { DecisionCardView(model, t.id, it) }
            if (page == FailedPage.Diagnosing) androidx.compose.material3.Text("Diagnosing…", style = theme.body(color = theme.attention), modifier = Modifier.testTag("failed:diagnosing:${t.id}"))
            ActionButtons(model, t, failedPage = page, skipAllTesting = false)
        }
    }
}

/** The Failed page: the failed tasks as a plain vertical list with their choices inline. */
@Composable
fun FailedList(model: MonitorModel) {
    val theme = LocalTheme.current
    val items = FailedItems.of(model)
    Section(SectionPages.title("failed"), "failed") {
        model.sectionCountText("failed")?.let {
            androidx.compose.material3.Text(it, style = theme.body(color = theme.muted), modifier = Modifier.testTag("section-count:failed"))
        }
        if (model.home == null) ViewLoading(model, mason.monitor.AwaitedView.Home, SectionPages.title("failed"))
        else if (items.isEmpty()) androidx.compose.material3.Text("Nothing here.", style = theme.body(color = theme.muted))
        Column(verticalArrangement = Arrangement.spacedBy(theme.spacingLarge)) { FailedQuestions(model, items) }
    }
}
