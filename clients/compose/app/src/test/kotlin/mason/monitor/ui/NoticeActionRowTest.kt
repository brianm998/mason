// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.v1.Banner
import mason.v1.Command
import mason.v1.HeaderView
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** s1789: the notice row's button, drawn offscreen by Compose's test rule. */
@OptIn(ExperimentalTestApi::class)
class NoticeActionRowTest {
    private fun model(owner: Boolean, sent: MutableList<Command>) = MonitorModel().also {
        it.connected = true
        it.isOwner = owner
        it.sender = { c -> sent += c }
        it.header = HeaderView(banners = listOf(Banner(
            kind = "extension", level = "action", text = "2 horizon submissions to review",
            action = "notice:star/horizon-review", action_label = "Review",
        )))
    }

    @Test fun ownerSeesTheButtonAndPressingSendsTheRawPost() = runComposeUiTest {
        val sent = mutableListOf<Command>()
        val m = model(true, sent)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { BannersView(m) } }
        onNodeWithTag("notice:star/horizon-review").assertIsDisplayed().performClick()
        assertEquals("POST", sent.single().raw!!.method)
        assertEquals("/notices/star/horizon-review/act", sent.single().raw!!.path)
        assertTrue(m.noticeWorking)
    }

    @Test fun readOnlyViewerSeesNoButton() = runComposeUiTest {
        val m = model(false, mutableListOf())
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { BannersView(m) } }
        onNodeWithTag("notice:star/horizon-review-banner").assertIsDisplayed()
        onNodeWithTag("notice:star/horizon-review").assertDoesNotExist()
    }
}
