// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Row
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.monitor.TopBarShortcut
import kotlin.test.Test
import kotlin.test.assertEquals

/** #3056: each page shortcut, clicked, opens its page; the Hosts page draws. Offscreen (Compose's test rule). */
@OptIn(ExperimentalTestApi::class)
class TopBarShortcutsTest {
    @Test fun eachShortcutOpensItsPage() = runComposeUiTest {
        val m = MonitorModel()
        setContent {
            CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) {
                Row { TopBarShortcut.all.forEach { PageShortcutButton(m, it) } }
            }
        }
        for (sc in TopBarShortcut.all) {
            m.goHome()
            onNodeWithTag(sc.tag).assertIsDisplayed().performClick()
            assertEquals(sc.page, m.page, sc.tag)
        }
    }

    @Test fun hostsPageDraws() = runComposeUiTest {
        val m = MonitorModel().also { it.go(Page.Hosts) }
        setContent { CompositionLocalProvider(LocalTheme provides Theme(false, 1.0)) { HostsPage(m) } }
        onNodeWithTag("hosts-title").assertIsDisplayed()
    }
}
