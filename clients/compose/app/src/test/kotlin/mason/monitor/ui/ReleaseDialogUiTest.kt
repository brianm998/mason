// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.monitor.openReleaseDialog
import mason.monitor.openReleasePlan
import mason.v1.NextBuild
import mason.v1.SetupState
import mason.v1.TrainReleases
import kotlin.test.Test
import kotlin.test.assertEquals

/** #1701: the dialog and the picker composed, with an owner and with a viewer. */
@OptIn(ExperimentalTestApi::class)
class ReleaseDialogUiTest {
    private fun model(owner: Boolean) = MonitorModel().also {
        it.isOwner = owner
        it.project = "app"
        it.openReleaseDialog(TrainReleases(name = "app", setup = SetupState.SETUP_CONFIGURED, next = NextBuild(default_version = "3.0.4", build = 9)))
    }

    private fun androidx.compose.ui.test.ComposeUiTest.show(m: MonitorModel) = setContent {
        CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) {
            ReleaseDialogUi(m)
            ReleasePlanPickerUi(m)
        }
    }

    @Test
    fun theFieldStartsAtTheDefaultAndTheBuildIsReadOnly() = runComposeUiTest {
        val m = model(owner = true)
        show(m)
        assertEquals("3.0.4", m.releaseDialog?.version)
        onNodeWithTag("release-dialog:build").assertTextContains("Build 9", substring = true)
        onNodeWithTag("release-dialog:build-button").assertIsEnabled()
    }

    @Test
    fun aViewerSeesTheControlsDisabled() = runComposeUiTest {
        val m = model(owner = false)
        show(m)
        onNodeWithTag("release-dialog:build-button").assertIsNotEnabled()
        onNodeWithTag("release-dialog:dry-run").assertIsNotEnabled()
        onNodeWithTag("release-dialog:why").assertTextContains("Only the owner", substring = true)
    }

    @Test
    fun theViewerPickerIsDisabled() = runComposeUiTest {
        val m = model(owner = false)
        m.closeAll()
        m.openReleasePlan("app", listOf(1L))
        show(m)
        onNodeWithTag("release-plan:create").assertIsNotEnabled()
        onNodeWithTag("release-plan:why").assertTextContains("Only the owner", substring = true)
    }

    private fun MonitorModel.closeAll() { releaseDialog = null }
}
