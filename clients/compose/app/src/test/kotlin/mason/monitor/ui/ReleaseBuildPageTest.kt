// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsDisplayed
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.Codec
import mason.monitor.MonitorModel
import mason.monitor.ReleaseBuild
import mason.v1.View
import java.io.File
import kotlin.test.Test

/** s2105: the release build page for the five builds of the task; only the safe buttons are drawn. */
@OptIn(ExperimentalTestApi::class)
class ReleaseBuildPageTest {
    private fun model(name: String, owner: Boolean = false): Pair<MonitorModel, Long> {
        val text = File("../../../schemas/golden/releases/$name.json").readText()
        val parts = Codec.json(text) ?: error("$name: not JSON")
        @Suppress("UNCHECKED_CAST")
        val one = Codec.body(parts.getValue("release") as Map<String, Any?>)
        val v = Codec.message(one, View::class.java)!!.release!!
        val m = MonitorModel()
        m.project = "app"
        m.isOwner = owner
        m.releaseBuild = v
        return m to v.id
    }

    private fun androidx.compose.ui.test.ComposeUiTest.show(name: String, owner: Boolean = false, readOnly: Boolean = false) {
        val (m, id) = model(name, owner)
        setContent { CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { ReleaseBuildPage(m, id, readOnly) } }
    }

    private fun androidx.compose.ui.test.ComposeUiTest.buttons(vararg shown: ReleaseBuild.Action) {
        ReleaseBuild.Action.entries.forEach {
            val n = onNodeWithTag(ReleaseBuild.id(it.id))
            if (it in shown) n.assertIsDisplayed() else n.assertDoesNotExist()
        }
    }

    @Test
    fun aRunningBuildShowsNoButtons() = runComposeUiTest {
        show("running")
        buttons()
        onNodeWithTag(ReleaseBuild.id("outcome")).assertTextContains("running")
        onNodeWithTag(ReleaseBuild.id("failure")).assertDoesNotExist()
    }

    @Test
    fun aReadyDraftLinksToGitHubAndHasNoButtons() = runComposeUiTest {
        show("ready-draft")
        buttons()
        onNodeWithTag(ReleaseBuild.id("draft-link")).assertTextContains("Open on GitHub to publish")
    }

    @Test
    fun aPublicBuildListsItsHistoryAndCleanupIsOwnerOnly() = runComposeUiTest {
        show("public-superseded")
        buttons()
        onNodeWithTag(ReleaseBuild.id("history:1.1.0")).assertExists()
        onNodeWithText("b4 (public)").assertExists()
        onNodeWithTag(ReleaseBuild.id("cleanup")).assertDoesNotExist()
    }

    @Test
    fun theOwnerSeesCleanupButNotWhenReadOnly() = runComposeUiTest {
        show("public-superseded", owner = true)
        onNodeWithTag(ReleaseBuild.id("cleanup")).assertExists()
    }

    @Test
    fun aReadOnlyViewHasNoCleanupButton() = runComposeUiTest {
        show("public-superseded", owner = true, readOnly = true)
        onNodeWithTag(ReleaseBuild.id("cleanup")).assertDoesNotExist()
    }

    @Test
    fun aBuildThatFailedBeforeTheUploadOffersRetryOnly() = runComposeUiTest {
        show("failed-before-upload")
        buttons(ReleaseBuild.Action.Retry)
    }

    @Test
    fun aBuildThatFailedAfterTheUploadOffersRerunWatchAndClear() = runComposeUiTest {
        show("failed-after-upload")
        buttons(ReleaseBuild.Action.RerunFailedJobs, ReleaseBuild.Action.Watch, ReleaseBuild.Action.ClearFailed)
        onNodeWithTag(ReleaseBuild.id("next-action")).assertTextContains("re-run the failed jobs", substring = true)
    }

    private fun androidx.compose.ui.test.ComposeUiTest.showDownloads(visibility: String) {
        val text = File("../../../schemas/golden/downloads/build-assets.json").readText()
        val parts = Codec.json(text) ?: error("not JSON")
        @Suppress("UNCHECKED_CAST")
        val one = Codec.body(parts.getValue("release") as Map<String, Any?>)
        val v = Codec.message(one, View::class.java)!!.release!!.copy(visibility = visibility)
        val m = MonitorModel()
        m.project = "scratch"
        m.releaseBuild = v
        setContent { CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { ReleaseBuildPage(m, v.id) } }
    }

    @Test
    fun aPublicBuildShowsEachAssetsCountAndTheTotal() = runComposeUiTest {
        showDownloads("public")
        onNodeWithTag(ReleaseBuild.id("downloads-total")).assertTextContains("146 downloads")
        onNodeWithTag(ReleaseBuild.id("downloads-asset:1")).assertTextContains("106", substring = true)
        onNodeWithTag(ReleaseBuild.id("downloads-asset:2")).assertTextContains("40", substring = true)
        onNodeWithTag(ReleaseBuild.id("downloads-chart")).assertExists()
        onNodeWithTag(ReleaseBuild.id("downloads-link")).assertExists()
        onNodeWithTag(ReleaseBuild.id("downloads-not-public")).assertDoesNotExist()
    }

    @Test
    fun aDraftShowsNotPublicYetAndNoCounts() = runComposeUiTest {
        showDownloads("draft")
        onNodeWithTag(ReleaseBuild.id("downloads-not-public")).assertTextContains("Not public yet")
        onNodeWithTag(ReleaseBuild.id("downloads-total")).assertDoesNotExist()
        onNodeWithTag(ReleaseBuild.id("downloads-asset:1")).assertDoesNotExist()
        onNodeWithTag(ReleaseBuild.id("downloads-asset:2")).assertDoesNotExist()
        onNodeWithTag(ReleaseBuild.id("downloads-chart")).assertDoesNotExist()
    }

    @Test
    fun aFailedBuildHasNoDownloadsBlock() = runComposeUiTest {
        showDownloads("failed")
        onNodeWithTag(ReleaseBuild.id("downloads-total")).assertDoesNotExist()
        onNodeWithTag(ReleaseBuild.id("downloads-not-public")).assertDoesNotExist()
    }
}
