// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.CliResult
import mason.monitor.MonitorModel
import mason.monitor.SessionTarget
import mason.v1.ActiveSession
import mason.v1.HeaderView
import kotlin.test.Test
import kotlin.test.assertEquals

/** Task 4276, offscreen: the Settings choice and a handed-off row. The CLI is a stub. */
@OptIn(ExperimentalTestApi::class)
class SessionHandoffUiTest {
    @Test fun theSettingsSectionSwitchesThePreference() = runComposeUiTest {
        val model = MonitorModel()
        model.sender = {}
        model.cliRunner = { CliResult(0) }
        setContent {
            CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { Column { AgentSessionsBody(model) } }
        }
        onNodeWithTag("settings:agent-sessions:MASON").performClick()
        waitForIdle()
        assertEquals(SessionTarget.MASON, model.sessionTarget)
        onNodeWithTag("settings:agent-sessions:Native app").performClick()
        waitForIdle()
        assertEquals(SessionTarget.NATIVE_APP, model.sessionTarget)
    }

    @Test fun aHandedOffRowShowsItsThreeButtons() = runComposeUiTest {
        val model = MonitorModel()
        model.sender = {}
        model.cliRunner = { CliResult(0) }
        model.header = HeaderView(active_sessions = listOf(ActiveSession(id = 7, kind = "task", label = "#4 Fix it", handoff_app = "Claude")))
        setContent {
            CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { ActiveSessionsPanel(model) }
        }
        onNodeWithTag("handoff-open-again:7").assertExists()
        onNodeWithTag("handoff-done:7").assertExists()
        onNodeWithTag("handoff-continue:7").assertExists()
    }
}
