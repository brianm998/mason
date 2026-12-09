// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.performTextReplacement
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.v1.CommandResult
import mason.v1.ServerMessage
import kotlin.test.Test
import kotlin.test.assertEquals

/** #2083, offscreen: the wand's popup against a fake daemon (the model's sender). */
@OptIn(ExperimentalTestApi::class)
class ReviewPopupUiTest {
    @Test fun pressStartSendsOnePostWithTheEditedValuesAndOpensTheChat() = runComposeUiTest {
        val posts = mutableListOf<String>()
        val model = MonitorModel()
        model.sender = { c -> c.raw?.takeIf { it.method == "POST" }?.let { posts += it.path + " " + it.json } }
        var closed = false
        setContent {
            CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) {
                ImprovePopup(model) { closed = true }
            }
        }
        waitForIdle()
        model.apply(ServerMessage(result = CommandResult(id = "osession-choices", ok = true, json = """{"accounts":[{"account":"work","provider":"claude","default_model":"opus","models":["opus"],"effort_levels":["low","medium"]}]}""")))
        model.apply(ServerMessage(result = CommandResult(id = "review-draft", ok = true, json = """{"prompt":"Review.","default":{"account":"work","model":"opus","effort":"medium"}}""")))
        waitForIdle()
        onNodeWithTag("review:start").assertIsEnabled()
        onNodeWithTag("review:prompt").performTextReplacement("Edited prompt")
        waitForIdle()
        onNodeWithTag("review:start").performClick()
        waitForIdle()
        assertEquals(listOf("""/sessions/review {"account":"work","effort":"medium","model":"opus","prompt":"Edited prompt"}"""), posts)
        model.apply(ServerMessage(result = CommandResult(id = "review-start", ok = true, json = """{"session":{"id":5,"created":true}}""")))
        waitForIdle()
        assertEquals(5L, model.ownerSessionDialog)
        assertEquals(true, closed)
    }

    @Test fun startIsOffWithAnEmptyPrompt() = runComposeUiTest {
        val model = MonitorModel()
        model.sender = {}
        setContent {
            CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { ImprovePopup(model) {} }
        }
        waitForIdle()
        onNodeWithTag("review:start").assertIsNotEnabled()
    }
}
