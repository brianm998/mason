// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.*
import mason.v1.Command
import kotlin.test.Test
import kotlin.test.assertEquals

/** Task priority on the task page and on cards, rendered offscreen. */
@OptIn(ExperimentalTestApi::class)
class TaskPriorityUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun model(sent: MutableList<Command>) = MonitorModel().also { it.isOwner = true; it.sender = { c -> sent += c }; it.identity = "brian" }

    @Test fun menuWhileTheDaemonAccepts() = runComposeUiTest {
        val sent = mutableListOf<Command>()
        val m = model(sent)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { PriorityRow(m, 5, "normal", true) } }
        onNodeWithTag("detail:priority:menu").performClick()
        onNodeWithTag("detail:priority:high").performClick()
        assertEquals("high", sent.single().set_task_priority!!.priority)
        assertEquals(5L, sent.single().set_task_priority!!.task)
    }

    @Test fun plainTextWhenCannotSet() = runComposeUiTest {
        val m = model(mutableListOf())
        setContent { CompositionLocalProvider(LocalTheme provides theme) { PriorityRow(m, 5, "low", false) } }
        onNodeWithTag("detail:priority:text").assertExists()
        onNodeWithTag("detail:priority:menu").assertDoesNotExist()
    }

    @Test fun noRowWithoutAPriority() = runComposeUiTest {
        val m = model(mutableListOf())
        setContent { CompositionLocalProvider(LocalTheme provides theme) { PriorityRow(m, 5, "", true) } }
        onNodeWithTag("detail:priority").assertDoesNotExist()
    }

    @Test fun cardShowsThePriorityWord() = runComposeUiTest {
        val m = MonitorModel()
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                TaskCard(TaskCardContent(id = 9, key = "#9", project = "p", title = "t", priority = "urgent"), TaskCardSize.S, model = m)
            }
        }
        onNodeWithTag("card:9:priority", useUnmergedTree = true).assertExists()
    }
}
