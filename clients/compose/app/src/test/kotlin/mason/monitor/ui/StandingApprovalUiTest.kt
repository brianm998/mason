// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.monitor.StandingApproval
import mason.v1.Approval
import mason.v1.Command
import mason.v1.ServerMessage
import mason.v1.Welcome
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** #2498: the approval card's Always allow, its dialog and Settings > Approvals, rendered offscreen. */
@OptIn(ExperimentalTestApi::class)
class StandingApprovalUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun owner(): Pair<MonitorModel, MutableList<Command>> {
        val m = MonitorModel()
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        m.apply(ServerMessage(welcome = Welcome(protocol = 2, owner = true)))
        return m to sent
    }

    private fun approval(weakening: Boolean) = Approval(
        kind = "hold", waiting_for = "Your approval of a change to MASON's own rules", diff_hash = "abc123",
        lines = listOf("touches crates/daemon/src/protect.rs (a gate file)") +
            if (weakening) listOf("removed assertion at crates/x/tests/m.rs:3 (assert_eq)") else emptyList(),
    )

    @Test fun aCoverableWaitOffersAlwaysAllowAndTheDialogPointsToSettings() = runComposeUiTest {
        val (m, sent) = owner()
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                Column {
                    ApprovalView(m, 7, approval(weakening = false), "mason")
                }
            }
        }
        onNodeWithTag("detail:7:always-allow").assertIsDisplayed()
        onNodeWithTag("detail:7:always-allow").performClick()
        onNodeWithTag("standing:confirm:text").assertIsDisplayed()
        val text = m.standingAsk!!.confirmText(m.daemonNow())
        assertTrue("Settings > Approvals" in text && "mason" in text && "4 hours" in text, text)
        assertTrue(sent.isEmpty(), "nothing is granted before the confirmation")
        onNodeWithTag("standing:confirm").performClick()
        assertEquals("/projects/mason/standing-approval", sent.last().raw!!.path)
        assertEquals("{\"hours\":4}", sent.last().raw!!.json)
    }

    @Test fun aWeakeningWaitHidesTheButtonAndSaysWhy() = runComposeUiTest {
        val (m, _) = owner()
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                ApprovalView(m, 7, approval(weakening = true), "mason")
            }
        }
        onNodeWithTag("detail:7:always-allow").assertDoesNotExist()
        onNodeWithTag("detail:7:always-allow-why").assertIsDisplayed()
    }

    @Test fun theSettingsRowAndTheHomeNoticeTurnItOff() = runComposeUiTest {
        val (m, sent) = owner()
        m.standingApprovals = listOf(StandingApproval("mason", "brian", 0, null))
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                Column {
                    StandingRow(m, m.standingApprovals[0], 0)
                    StandingNotice(m, 0)
                }
            }
        }
        onNodeWithTag("settings:approvals:mason:text").assertIsDisplayed()
        onNodeWithTag("home:standing:mason").assertIsDisplayed()
        onNodeWithTag("settings:approvals:mason:off").performClick()
        assertEquals("DELETE", sent.last().raw!!.method)
    }
}
