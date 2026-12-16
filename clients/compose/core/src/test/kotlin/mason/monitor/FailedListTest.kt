// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.AttentionItem
import mason.v1.CardOption
import mason.v1.DecisionCard
import mason.v1.HomeView
import mason.v1.TaskRow
import kotlin.test.Test
import kotlin.test.assertEquals

/** Task #2986: the Failed page shows, for each failed task, what the task page shows first. */
class FailedListTest {
    private fun item(id: Long, card: Boolean = false, diagnosing: Boolean = false, actions: List<String> = listOf("retry", "cancel")) = AttentionItem(
        task = TaskRow(id = id, key = "#$id", project = "mason", title = "Task $id", state = "failed", allowed_actions = actions),
        card = if (card) DecisionCard(ask = "Retry?", options = listOf(CardOption(label = "Yes"))) else null,
        failure = "tests red",
        diagnosing = diagnosing,
    )

    @Test fun failedItemWithCardShowsCard() {
        assertEquals(FailedPage.Card, FailedItems.choose(item(1, card = true, actions = listOf("answer", "retry"))))
    }

    @Test fun failedItemDiagnosingShowsDiagnosing() {
        assertEquals(FailedPage.Diagnosing, FailedItems.choose(item(2, diagnosing = true)))
    }

    @Test fun failedItemWithoutCardShowsAllowedActions() {
        assertEquals(FailedPage.Buttons(true), FailedItems.choose(item(3, actions = listOf("retry", "diagnose"))))
        assertEquals(FailedPage.Buttons(false), FailedItems.choose(item(4)))
    }

    @Test fun itemsFollowHomeFailedNotAttention() {
        val m = MonitorModel(MemoryPreferences())
        m.home = HomeView(failed = listOf(item(5), item(6)))
        assertEquals(listOf(5L, 6L), FailedItems.of(m).map { it.task!!.id })
        assertEquals(0, m.home!!.attention.size)
    }
}
