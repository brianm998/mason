// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertDoesNotExist
import androidx.compose.ui.test.assertExists
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.Codec
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.monitor.ReleaseDownloads
import mason.monitor.Releases
import mason.monitor.SidebarEntry
import mason.monitor.sidebarEntries
import mason.v1.View
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals

/** s2082: the Releases page and its sidebar row, against #1690's golden views. */
@OptIn(ExperimentalTestApi::class)
class ReleasesPageTest {
    private fun model(name: String, dir: String = "releases"): MonitorModel {
        val text = File("../../../schemas/golden/$dir/$name.json").readText()
        val parts = Codec.json(text) ?: error("$name: not JSON")
        @Suppress("UNCHECKED_CAST")
        val one = Codec.body(parts.getValue("releases") as Map<String, Any?>)
        val m = MonitorModel()
        m.isOwner = true
        m.project = "app"
        m.releases = Codec.message(one, View::class.java)!!.releases!!
        return m
    }

    private fun androidx.compose.ui.test.ComposeUiTest.show(m: MonitorModel) = setContent {
        CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { ReleasesPage(m) }
    }

    @Test
    fun anIdleConfiguredTrainShowsEverythingAndBothButtonsAreOn() = runComposeUiTest {
        show(model("idle-train"))
        onNodeWithTag(Releases.countsId("since-public", "app")).assertTextContains("2 landed since public")
        onNodeWithTag(Releases.countsId("waiting", "app")).assertTextContains("1 waiting on you")
        onNodeWithTag("releases:drafts:app").assertTextContains("publish on GitHub", substring = true)
        onNodeWithTag("releases:next:app").assertTextContains("next 1.0.2 (b4)")
        onNodeWithTag("releases:public:app").assertTextContains("public 1.0.0 (b1)")
        onNodeWithTag(Releases.gearId("app")).assertIsEnabled()
        onNodeWithTag("releases-now:app").assertIsEnabled()
    }

    @Test
    fun aRunningBuildTurnsReleaseNowOff() = runComposeUiTest {
        show(model("running"))
        onNodeWithTag("releases-now:app").assertIsNotEnabled()
        onNodeWithTag("releases:building:app").assertTextContains("building 1.1.0 (b3)")
    }

    @Test
    fun anUnconfiguredProjectSaysNotSetUpAndTheGearIsOff() = runComposeUiTest {
        show(model("unconfigured"))
        onNodeWithTag("releases:setup:app").assertTextContains("Not set up")
        onNodeWithTag(Releases.gearId("app")).assertIsNotEnabled()
    }

    @Test
    fun aTrackedTrainShowsTheDownloadLineSparklineAndTrackingSince() = runComposeUiTest {
        show(model("build-assets", dir = "downloads"))
        onNodeWithTag(ReleaseDownloads.lineId("scratch"))
            .assertTextContains("151 downloads · 11 last 7 days · 11 last 30 days")
        onNodeWithTag(ReleaseDownloads.lineId("scratch")).assertIsNotEnabled()
        onNodeWithTag(ReleaseDownloads.trackingId("scratch")).assertTextContains("tracking since 2026-11-30")
        onNodeWithTag(ReleaseDownloads.sparkId("scratch")).assertExists()
    }

    @Test
    fun aTrainWithoutDownloadsDrawsNoLine() = runComposeUiTest {
        show(model("idle-train"))
        onNodeWithTag(ReleaseDownloads.lineId("app")).assertDoesNotExist()
        onNodeWithTag(ReleaseDownloads.sparkId("app")).assertDoesNotExist()
        onNodeWithTag(ReleaseDownloads.trackingId("app")).assertDoesNotExist()
    }

    @Test
    fun theSidebarRowIsTaggedPerProject() {
        val rows = model("idle-train").sidebarEntries().filterIsInstance<SidebarEntry.ReleasesRow>()
        assertEquals(listOf("sidebar:releases:app"), rows.map { Releases.sidebarId(it.project) })
        assertEquals(Page.Releases.url, "mason://releases")
    }
}
