// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.Codec
import mason.monitor.DownloadsRules
import mason.monitor.MonitorConnection
import mason.monitor.MonitorModel
import mason.v1.View
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** s2162: the Downloads page drawn from D4's goldens (schemas/golden/downloads). The rules are in core's DownloadsPageTest. */
@OptIn(ExperimentalTestApi::class)
class DownloadsPageTest {
    private fun model(name: String): MonitorModel {
        val text = File("../../../schemas/golden/downloads/$name.json").readText()
        val one = Codec.body(Codec.json(text) ?: error("$name: not JSON"))
        val m = MonitorModel()
        m.project = "scratch"
        m.downloads = Codec.message(one, View::class.java)!!.downloads!!
        return m
    }

    private fun androidx.compose.ui.test.ComposeUiTest.show(m: MonitorModel, readOnly: Boolean = false) = setContent {
        CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { DownloadsPage(m, readOnly) }
    }

    @Test
    fun theGoldenShowsHeaderChartPlatformsAndTable() = runComposeUiTest {
        show(model("tracked-hidden-other"))
        onNodeWithTag(DownloadsRules.HEADER_ID).assertTextContains("151 downloads · 11 last 7 days · 11 last 30 days", substring = true)
        onNodeWithTag(DownloadsRules.CHART_ID).assertExists()
        onNodeWithTag(DownloadsRules.platformId("macos")).assertTextContains("macos 106 (70%)")
        onNodeWithTag(DownloadsRules.releaseId("v1.0.0-1")).assertExists()
        onNodeWithTag(DownloadsRules.releaseId("v1.1.0-1")).assertExists()
    }

    @Test
    fun theDaemonsNotesShow() = runComposeUiTest {
        val m = model("tracked-hidden-other")
        m.downloads = m.downloads!!.copy(notes = listOf("24 downloads looked like a scan"))
        show(m)
        onNodeWithText("24 downloads looked like a scan").assertExists()
    }

    @Test
    fun theBeforeTrackingNoteShowsItsFigureAndDate() = runComposeUiTest {
        show(model("tracked-hidden-other"))
        onNodeWithTag(DownloadsRules.BEFORE_ID)
            .assertTextContains("140 downloads before tracking began on 2026-11-30 (GitHub keeps no history)")
    }

    @Test
    fun otherReleasesAreHiddenAndTheToggleSaysHowMany() = runComposeUiTest {
        val m = model("tracked-hidden-other")
        val sent = mutableListOf<mason.v1.ClientMessage>()
        show(m)
        assertFalse(m.downloadsOther)
        onNodeWithTag(DownloadsRules.OTHER_TOGGLE_ID).assertTextContains("Show 1 other release")
        m.subscribe = { sent += MonitorConnection.subscribeMessage(m) }
        onNodeWithTag(DownloadsRules.OTHER_TOGGLE_ID).performClick()
        assertTrue(sent.single().subscribe!!.downloads_other)
    }

    @Test
    fun switchingTheUnitSendsTheMatchingBy() = runComposeUiTest {
        val m = model("tracked-hidden-other")
        val sent = mutableListOf<mason.v1.ClientMessage>()
        m.subscribe = { sent += MonitorConnection.subscribeMessage(m) }
        show(m)
        onNodeWithTag(DownloadsRules.byId("week")).performClick()
        assertEquals("week", sent.last().subscribe!!.downloads_by)
    }

    @Test
    fun aRowExpandsToItsAssetsOnTheDesktopButNotOnThePhone() = runComposeUiTest {
        show(model("tracked-hidden-other"))
        onNodeWithTag(DownloadsRules.assetId(1)).assertDoesNotExist()
        onNodeWithTag(DownloadsRules.releaseId("v1.0.0-1")).performClick()
        onNodeWithTag(DownloadsRules.assetId(1)).assertTextContains("app.pkg · macos · 106")
    }

    @Test
    fun theReadOnlyPhoneTableHasNoExpansion() = runComposeUiTest {
        show(model("tracked-hidden-other"), readOnly = true)
        onNodeWithTag(DownloadsRules.releaseId("v1.0.0-1")).performClick()
        onNodeWithTag(DownloadsRules.assetId(1)).assertDoesNotExist()
    }

    @Test
    fun aProjectWithNoRepoSaysSo() = runComposeUiTest {
        show(model("no-repo"))
        onNodeWithTag("downloads:empty").assertTextContains("no GitHub repo", substring = true)
    }
}
