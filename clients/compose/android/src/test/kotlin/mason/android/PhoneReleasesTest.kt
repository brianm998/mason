// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.phoneReleases
import mason.monitor.MonitorModel
import mason.v1.ReleasesView
import mason.v1.SetupState
import mason.v1.TrainReleases
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull

/** Task #2591: with all projects selected the phone page shows every card and a Not set up list. */
class PhoneReleasesTest {
    @Test fun allProjectsDrawTheCardAndTheNotSetUpList() {
        val m = MonitorModel()
        m.releases = ReleasesView(projects = listOf(
            ReleasesView(project = "a", setup = SetupState.SETUP_CONFIGURED, trains = listOf(TrainReleases(name = "a", setup = SetupState.SETUP_CONFIGURED))),
            ReleasesView(project = "b", setup = SetupState.SETUP_NONE, trains = listOf(TrainReleases(name = "b", setup = SetupState.SETUP_NONE))),
        ))
        val pr = assertNotNull(phoneReleases(m))
        assertEquals(listOf("a"), pr.cards.map { it.project })
        assertEquals(listOf("b"), pr.notSetUp.map { it.project })
    }

    @Test fun noViewYetIsLoading() {
        assertNull(phoneReleases(MonitorModel()))
    }
}
