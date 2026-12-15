// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #2489: the Needs you page drawn as a list of questions, offscreen (as the Swift NeedsYouListSnapshotTests). */
@OptIn(ExperimentalTestApi::class)
class NeedsYouListUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun row(id: Long) = TaskRow(id = id, key = "#$id", project = "mason", title = "Task $id", state = "needs_attention")

    private fun model(): MonitorModel {
        val m = MonitorModel(MemoryPreferences())
        m.connected = true
        m.isOwner = true
        val card = DecisionCard(ask = "Which way?", options = listOf(CardOption(label = "Option A", recommended = true), CardOption(label = "Option B")), hash = "h1")
        val approval = Approval(kind = "protected", waiting_for = "approval", lines = listOf("a.toml"))
        m.home = HomeView(attention = listOf(AttentionItem(task = row(1), card = card), AttentionItem(task = row(2), approval = approval)))
        return m
    }

    @Test fun listDrawsTheQuestionsInlineWithoutTiles() = runComposeUiTest {
        val m = model()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { Box(Modifier.width(700.dp)) { SectionPage(m, "needs_attention") } } }
        onNodeWithTag("needs-you:1").assertIsDisplayed()
        onNodeWithTag("card:1").assertIsDisplayed()
        onNodeWithTag("card:1:option:1").assertIsDisplayed()
        onNodeWithTag("card:1:option:2").assertIsDisplayed()
        onNodeWithTag("approval:2").assertIsDisplayed()
        assertTrue(m.sectionRows("needs_attention").isEmpty())
        assertEquals(0, onAllNodesWithTag("cards:needs_attention:bigger").fetchSemanticsNodes().size)
    }

    @Test fun ownerActionTaskShowsItsOpenStepsAndChecklistButton() = runComposeUiTest {
        val m = model()
        m.home = HomeView(attention = listOf(
            AttentionItem(task = row(1), owner_action = OwnerActionNeed(summary = "Ship", done = 2, total = 5, name = "TEAM", kind = "var", how = "Set it")),
            AttentionItem(task = row(2)),
        ))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { Box(Modifier.width(700.dp)) { SectionPage(m, "needs_attention") } } }
        onNodeWithTag("needs-you:progress:1").assertTextEquals("Steps only you can do: 2 of 5 done")
        onNodeWithTag("needs-you:next:1").assertTextEquals("Next: TEAM (var): Set it")
        onNodeWithTag("needs-you:open-checklist:1").assertIsDisplayed()
        assertEquals(0, onAllNodesWithTag("needs-you:open-checklist:2").fetchSemanticsNodes().size)
        assertEquals(0, onAllNodesWithTag("needs-you:progress:2").fetchSemanticsNodes().size)
    }
}
