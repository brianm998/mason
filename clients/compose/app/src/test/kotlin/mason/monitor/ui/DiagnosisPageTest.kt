// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.v1.Command
import mason.v1.DiagnosisView
import mason.v1.OwnerMessage
import mason.v1.View
import kotlin.test.Test
import kotlin.test.assertEquals

/** Task 3294: the diagnosis page, drawn offscreen by Compose's test rule (nothing appears on the screen). */
@OptIn(ExperimentalTestApi::class)
class DiagnosisPageTest {
    private fun view(vararg rows: Pair<Long, String>) = View(diagnosis = DiagnosisView(
        id = "12", subject = "failed_task:mason:7", state = "running", ran_on = "Opus high",
        transcript = rows.map { OwnerMessage(id = it.first, kind = "agent", role = "agent", text = it.second) },
    ))

    @Test fun transcriptAppendsFromViewUpdates() = runComposeUiTest {
        val m = MonitorModel().also { it.connected = true; it.isOwner = true; it.go(Page.Diagnosis("12")) }
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { DiagnosisPage(m, "12") } }
        onNodeWithTag("diagnosis:waiting").assertIsDisplayed()
        m.apply(view(1L to "first"))
        m.apply(view(2L to "second"))
        // A push of only the newest lines keeps the older ones; a re-sent line replaces itself.
        m.apply(view(2L to "second, edited", 3L to "third"))
        waitForIdle()
        assertEquals(listOf(1L, 2L, 3L), m.diagnosisMessages.map { it.id })
        assertEquals(listOf("first", "second, edited", "third"), m.diagnosisMessages.map { it.text })
        onNodeWithTag("diagnosis:facts").assertIsDisplayed()
        onNodeWithTag("diagnosis:transcript").assertIsDisplayed()
        onNodeWithTag("diagnosis:talk").performClick()
        assertEquals("/diagnoses/12/chat", sent.last().raw!!.path)
        // Another diagnosis starts over.
        m.go(Page.Diagnosis("13"))
        m.apply(View(diagnosis = DiagnosisView(id = "13", transcript = listOf(OwnerMessage(id = 1, kind = "agent", text = "other")))))
        assertEquals(listOf("other"), m.diagnosisMessages.map { it.text })
    }
}
