// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.PlanProgress
import mason.v1.ReleasesView
import mason.v1.SetupState
import mason.v1.View
import mason.v1.ViewKind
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
    fun gearIsOffWhileStateUnknown() {
        assertEquals(Releases.Gear(false, "Loading"), Releases.gear(SetupState.SETUP_UNSPECIFIED))
        assertFalse(MonitorModel().openReleaseSetup(SetupState.SETUP_UNSPECIFIED, "app"))
    }

    @Test
    fun theGearPerSetupState() {
        assertTrue(Releases.gear(SetupState.SETUP_CONFIGURED).enabled)
        assertEquals(Releases.Gear(true, "Set up releases"), Releases.gear(SetupState.SETUP_NONE))
        assertEquals("Not set up", Releases.statusText(SetupState.SETUP_NONE))
        assertEquals(Releases.Gear(false, "Setting up"), Releases.gear(SetupState.SETUP_SETTING_UP))
        val u = view("unconfigured")
        val t = Releases.trains(u).single()
        assertEquals("Not set up", Releases.statusText(t.setup))
        assertEquals("app · not set up", Releases.sidebarLine(u.project, t))
        assertEquals(Releases.Dot.Unconfigured, Releases.statusDot(t))
    }

    @Test
    fun theGearOpensTheReleaseSettingsSheetOnlyWhenConfigured() {
        val m = MonitorModel()
        assertFalse(m.openReleaseSetup(SetupState.SETUP_SETTING_UP))
        assertEquals(Page.Home, m.page)
        assertFalse(m.releaseSettingsOpen)
        assertTrue(m.openReleaseSetup(SetupState.SETUP_CONFIGURED))
        assertTrue(m.releaseSettingsOpen)
        assertEquals(Page.Home, m.page)
    }

    @Test
    fun theGearAsksForTheViewsOfTheProjectItSelects() {
        val m = MonitorModel()
        val asked = mutableListOf<String>()
        m.subscribe = { asked += m.project }
        assertTrue(m.openReleaseSetup(SetupState.SETUP_CONFIGURED, "b"))
        assertEquals(listOf("b"), asked)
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

    /** #1692: on a project with no releases the gear asks first; Yes sends one start, No sends nothing. */
    @Test
    fun theGearOnAnUnconfiguredProjectAsksAndYesStartsTheSetup() {
        val m = MonitorModel()
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent.add(it) }
        assertFalse(m.openReleaseSetup(SetupState.SETUP_NONE, ""), "no project named")
        assertTrue(m.openReleaseSetupFor("app"))
        assertEquals("app", m.releaseSetupAsk)
        assertEquals(Page.Home, m.page)
        assertEquals(
            "This will start an LLM session to help set up releases for app. Continue?",
            Releases.confirmSetupText("app"),
        )
        m.confirmReleaseSetup(false)
        assertNull(m.releaseSetupAsk)
        assertTrue(sent.isEmpty())
        assertTrue(m.openReleaseSetup(SetupState.SETUP_NONE, "app"))
        m.confirmReleaseSetup(true)
        assertEquals(1, sent.size)
        assertEquals("setup-start", sent[0].release?.action)
        assertEquals("app", sent[0].release?.project)
        m.confirmReleaseSetup(true)
        assertEquals(1, sent.size, "the confirmation is spent")
    }

    @Test
    fun theSettingUpCardShowsItsProgressAndTheChatSession() {
        val t = mason.v1.TrainReleases(setup = SetupState.SETUP_SETTING_UP, outlook = "inventory: done · decisions: doing · plan: pending")
        assertEquals(listOf("inventory" to "done", "decisions" to "doing", "plan" to "pending"), Releases.setupProgress(t))
        assertTrue(Releases.setupProgress(t.copy(setup = SetupState.SETUP_NONE)).isEmpty())
        val s = mason.v1.ActiveSession(id = 9, kind = "release-setup", label = "Release setup: app")
        assertEquals(9L, Releases.setupSession(listOf(s), "app"))
        assertNull(Releases.setupSession(listOf(s), "other"))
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

    /** The sidebar's Releases row is the way onto the Releases page, so the monitor asks for the
     *  selected project's releases from every page, not only from the Releases page. */
    @Test
    fun releasesAreAskedForFromEveryPage() {
        val m = MonitorModel()
        assertTrue(ViewKind.RELEASES in MonitorConnection.subscribeMessage(m).subscribe!!.views, "asked for with no project picked")
        for (p in listOf(Page.Home, Page.Landing, Page.Pipeline, Page.Releases)) {
            m.go(p)
            assertEquals(1, MonitorConnection.subscribeMessage(m).subscribe!!.views.count { it == ViewKind.RELEASES }, "$p")
        }
    }

    @Test
    fun theSidebarCarriesTheBlockForTheCurrentProjectOnly() {
        val m = MonitorModel()
        assertTrue(m.sidebarEntries().none { it is SidebarEntry.ReleasesRow })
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

    private fun pv(project: String, setup: SetupState) = ReleasesView(
        project = project, setup = setup,
        trains = if (setup == SetupState.SETUP_CONFIGURED) listOf(mason.v1.TrainReleases(name = project, setup = setup)) else emptyList(),
    )

    private fun all(vararg ps: ReleasesView) = ReleasesView(projects = ps.toList())

    @Test
    fun allProjectsCardsAndTheNotSetUpCard() {
        val v = all(pv("a", SetupState.SETUP_CONFIGURED), pv("b", SetupState.SETUP_NONE), pv("c", SetupState.SETUP_SETTING_UP), pv("d", SetupState.SETUP_CONFIGURED))
        val views = Releases.projectViews(v, "")
        assertEquals(listOf("a", "d"), Releases.cards(views).map { it.project })
        assertEquals(listOf("b", "c"), Releases.unconfigured(views).map { it.project })
        assertEquals(listOf(SetupState.SETUP_NONE, SetupState.SETUP_SETTING_UP), Releases.unconfigured(views).map { it.train.setup })
    }

    @Test
    fun aSelectedProjectNarrowsThePage() {
        val v = all(pv("a", SetupState.SETUP_CONFIGURED), pv("b", SetupState.SETUP_NONE))
        assertEquals(listOf("a"), Releases.cards(Releases.projectViews(v, "a")).map { it.project })
        assertTrue(Releases.unconfigured(Releases.projectViews(v, "a")).isEmpty())
        assertEquals(listOf("b"), Releases.unconfigured(Releases.projectViews(v, "b")).map { it.project })
        assertEquals(listOf("a"), Releases.cards(Releases.projectViews(pv("a", SetupState.SETUP_CONFIGURED), "a")).map { it.project })
    }

    @Test
    fun noneConfiguredAndAllConfigured() {
        val none = Releases.projectViews(all(pv("a", SetupState.SETUP_NONE), pv("b", SetupState.SETUP_NONE)), "")
        assertTrue(Releases.cards(none).isEmpty())
        assertEquals(2, Releases.unconfigured(none).size)
        val done = Releases.projectViews(all(pv("a", SetupState.SETUP_CONFIGURED), pv("b", SetupState.SETUP_CONFIGURED)), "")
        assertEquals(2, Releases.cards(done).size)
        assertTrue(Releases.unconfigured(done).isEmpty(), "no final card")
        assertTrue(Releases.projectViews(null, "").isEmpty())
    }

    @Test
    fun theSidebarListsConfiguredProjectsWithNoSelection() {
        val m = MonitorModel()
        m.releases = all(pv("a", SetupState.SETUP_CONFIGURED), pv("b", SetupState.SETUP_NONE))
        val rows = m.sidebarEntries().filterIsInstance<SidebarEntry.ReleasesRow>().map { it.project }
        assertEquals(listOf("a"), rows)
    }

    @Test
    fun theSetUpReleaseButtonAsksForThatProject() {
        val m = MonitorModel()
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent.add(it) }
        assertTrue(m.openReleaseSetupFor("b"))
        assertEquals("b", m.releaseSetupAsk)
        m.confirmReleaseSetup(true)
        assertEquals("b", sent.single().release?.project)
    }
}
