// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test

/** Task #2986: the Failed page draws a failed task's decision card inline, offscreen. */
@OptIn(ExperimentalTestApi::class)
class FailedPageTest {
    private val theme = Theme(dark = false, scale = 1.0)

    @Test fun failedPageRendersDecisionCardInline() = runComposeUiTest {
        val m = MonitorModel(MemoryPreferences())
        m.connected = true
        m.isOwner = true
        val card = DecisionCard(ask = "Retry it?", options = listOf(CardOption(label = "Retry", recommended = true), CardOption(label = "Cancel it")), hash = "h1")
        val row = TaskRow(id = 1, key = "#1", project = "mason", title = "Task 1", state = "failed", allowed_actions = listOf("answer", "retry", "cancel"))
        m.home = HomeView(failed = listOf(AttentionItem(task = row, card = card, failure = "tests red")))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { Box(Modifier.width(700.dp)) { SectionPage(m, "failed") } } }
        onNodeWithTag("failed:1").assertIsDisplayed()
        onNodeWithTag("card:1").assertIsDisplayed()
        onNodeWithTag("card:1:option:1").assertIsDisplayed()
        onNodeWithTag("card:1:option:2").assertIsDisplayed()
    }
}
