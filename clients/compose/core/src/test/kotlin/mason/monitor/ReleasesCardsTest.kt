// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.PlanProgress
import mason.v1.ReleasesView
import mason.v1.SetupState
import mason.v1.View
import java.io.File
import kotlin.test.*

/** s2082: the Releases block and page rules, against #1690's golden views (schemas/golden/releases). */
class ReleasesCardsTest {
    private fun view(name: String): ReleasesView {
        val text = File("../../../schemas/golden/releases/$name.json").readText()
        val parts = Codec.json(text) ?: error("$name: not JSON")
        @Suppress("UNCHECKED_CAST")
        val one = Codec.body(parts.getValue("releases") as Map<String, Any?>)
        return Codec.message(one, View::class.java)!!.releases!!
    }

    @Test
    fun theSidebarLineOnAnIdleTrain() {
        val v = view("idle-train")
        val t = Releases.trains(v).single()
        assertEquals(
            "app · public 1.0.0 (b1) · 2 drafts · 2 new since public · 1 since last build · 2 in flight · 1 waiting on you",
            Releases.sidebarLine(v.project, t),
        )
        assertEquals(Releases.Dot.Idle, Releases.statusDot(t))
        assertNull(Releases.buildingLine(t))
    }

    @Test
    fun theBuildingLineWhileABuildRuns() {
        val t = Releases.trains(view("running")).single()
        assertEquals("building 1.1.0 (b3)", Releases.buildingLine(t))
        val with = t.copy(plan = PlanProgress(done = 14, total = 22))
        assertEquals("building 1.1.0 (b3): build 14 of 22 steps", Releases.buildingLine(with))
        assertEquals("app · building 1.1.0 (b3): build 14 of 22 steps", Releases.sidebarLine("app", with))
        assertEquals(Releases.Dot.Running, Releases.statusDot(with))
    }

    @Test
    fun releaseNowFollowsTheView() {
        assertTrue(Releases.releaseNow(Releases.trains(view("idle-train")).single()).enabled)
        val r = Releases.releaseNow(Releases.trains(view("running")).single())
        assertFalse(r.enabled)
        assertEquals("A build of this train is already running.", r.reason)
    }

    @Test
    fun theGearPerSetupState() {
        assertTrue(Releases.gear(SetupState.SETUP_CONFIGURED).enabled)
        assertEquals(Releases.Gear(false, "Not set up"), Releases.gear(SetupState.SETUP_NONE))
        assertEquals(Releases.Gear(false, "Setting up"), Releases.gear(SetupState.SETUP_SETTING_UP))
        val u = view("unconfigured")
        val t = Releases.trains(u).single()
        assertEquals("Not set up", Releases.gear(t.setup).label)
        assertEquals("app · not set up", Releases.sidebarLine(u.project, t))
        assertEquals(Releases.Dot.Unconfigured, Releases.statusDot(t))
    }

    @Test
    fun theGearOpensTheReleaseSettingsSheetOnlyWhenConfigured() {
        val m = MonitorModel()
        assertFalse(m.openReleaseSetup(SetupState.SETUP_NONE))
        assertEquals(Page.Home, m.page)
        assertFalse(m.releaseSettingsOpen)
        assertTrue(m.openReleaseSetup(SetupState.SETUP_CONFIGURED))
        assertTrue(m.releaseSettingsOpen)
        assertEquals(Page.Home, m.page)
    }

    @Test
    fun theSheetLinksToTheReleaseTab() {
        val m = MonitorModel()
        m.openReleaseSetup(SetupState.SETUP_CONFIGURED)
        m.openReleaseTab()
        assertFalse(m.releaseSettingsOpen)
        assertEquals("Release", m.editorTabRequest)
        assertEquals(Page.Pipeline, m.page)
    }

    @Test
    fun theNightlyTriggerBodyIsARegistrationChange() {
        val t = ReleaseSettings.Triggers(train = "app", at = "02:30", whenDrained = true, settle = "15m")
        assertTrue(ReleaseSettings.canSave(t))
        assertFalse(ReleaseSettings.canSave(ReleaseSettings.Triggers()))
        val p = EditorJson.parse(ReleaseSettings.body(t, preview = true))
        assertTrue(p.getBoolean("preview"))
        assertFalse(p.has("confirm"))
        val set = p.getJSONObject("set")
        assertEquals("release", set.getString("schedule.release-app.kind"))
        assertEquals("02:30", set.getString("schedule.release-app.at"))
        assertTrue(set.getBoolean("schedule.release-app.when_drained"))
        assertTrue(set.isNull("schedule.release-app.min_gap"))
        assertTrue(EditorJson.parse(ReleaseSettings.body(t, preview = false)).getBoolean("confirm"))
        assertEquals("+at", ReleaseSettings.diff("{\"result\":\"preview\",\"diff\":\"+at\"}"))
    }

    @Test
    fun theSidebarCarriesTheBlockForTheCurrentProjectOnly() {
        val m = MonitorModel()
        assertTrue(m.sidebarEntries().any { it is SidebarEntry.ReleasesHint })
        m.project = "app"
        m.apply(View(releases = view("idle-train")))
        val rows = m.sidebarEntries().filterIsInstance<SidebarEntry.ReleasesRow>().map { Releases.sidebarId(it.project) }
        assertEquals(listOf("sidebar:releases:app"), rows)
        m.project = "other"
        m.apply(View(releases = view("idle-train")))
        assertNull(m.releases)
    }

    @Test
    fun theReleasesAddressRoundTrips() {
        assertEquals("mason://releases", Page.Releases.url)
        assertEquals(Page.Releases, Page.from(Page.Releases.url))
    }
}
