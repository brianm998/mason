// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

class SettingsModelTest {
    @Test fun theProjectSettingsParseAndATokenIsOnlyAReference() {
        val s = SettingsSnapshot.parse("""{"project":"web","proposals":{"agent_normal":"queued","agent_blocks":"queued","outside_normal":"proposed","outside_blocks":"proposed","per_task":3,"per_day":20,"introspection":{"low_small":"queued","low_large":"proposed","high_small":"proposed","high_large":"proposed"}},"schedules":[{"name":"nightly","kind":"task","every":"daily","title":"Sweep"}],"tracker":{"kind":"github","interval_s":60,"label":"mason","import_as":"proposed","require_label":true,"token":"set in file, not shown"}}""")
        assertEquals("web", s.project)
        assertEquals("queued", s.dispositions["agent_normal"])
        assertEquals("queued", s.introspection["low_small"])
        assertEquals(20, s.perDay)
        assertEquals(listOf(SettingsSnapshot.Schedule("nightly", "task", "daily", "Sweep")), s.schedules)
        assertEquals(60, s.tracker?.intervalS)
        assertEquals(true, s.tracker?.requireLabel)
        assertEquals("set in file, not shown", s.tracker?.token)
        assertNull(SettingsSnapshot.parse("""{"project":"web","tracker":null}""").tracker)
        assertEquals(SettingsSnapshot(), SettingsSnapshot.parse("not json"))
    }

    @Test fun theInFlightObjectParses() {
        val a = SettingsSnapshot.parse("""{"project":"web","in_flight":{"cap":5,"taking_slots":3,"held":2}}""").inFlight
        assertEquals(SettingsSnapshot.InFlight(5, 3, 2), a)
        assertEquals("3 in flight now (not counting tasks landing or waiting for you); 2 held by the cap", a?.line)
        assertNull(SettingsSnapshot.parse("""{"project":"web","in_flight":{"cap":null,"taking_slots":1,"held":0}}""").inFlight?.cap)
        assertNull(SettingsSnapshot.parse("""{"project":"web"}""").inFlight)
    }

    @Test fun theInFlightCapBodies() {
        assertEquals(mapOf("set" to mapOf("max_in_flight" to 7.0)), Codec.json(SettingsPayload.inFlightCap(7)))
        assertEquals("""{"set":{"max_in_flight":null}}""", SettingsPayload.inFlightCap(null))
        assertTrue(SettingsPayload.isInFlightHold("Held: at the in-flight cap (5)"))
        assertFalse(SettingsPayload.isInFlightHold("Waiting for compile slot"))
    }

    @Test fun theNotificationRoutesParse() {
        val n = NotifySettings.parse("""{"error":null,"routing":[{"condition":"failed","rules":[{"channel":"monitor","after_s":0},{"channel":"sound","after_s":0}]},{"condition":"paused","rules":[{"channel":"monitor","after_s":0}]}],"channels":["monitor","sound","email"],"quiet":{"sound":"22:00-07:00"},"reminder_after_s":1800,"reminder_repeat_s":7200,"configured":{"email":false,"webhook":true}}""")
        assertEquals(2, n.routes.size)
        assertTrue(n.sends("failed", "sound"))
        assertFalse(n.sends("paused", "sound"))
        assertFalse(n.sends("nonsense", "sound"))
        assertEquals("22:00-07:00", n.quiet["sound"])
        assertEquals(1800, n.reminderAfterS)
        assertEquals(true, n.configured["webhook"])
    }

    @Test fun eachPayloadIsOneSmallChange() {
        assertEquals(mapOf("proposals" to mapOf("agent_normal" to "queued")), Codec.json(SettingsPayload.disposition("agent_normal", "queued")))
        assertEquals(mapOf("proposals" to mapOf("introspection" to mapOf("high_large" to "queued"))), Codec.json(SettingsPayload.introspection("high_large", "queued")))
        assertEquals(mapOf("proposals" to mapOf("per_day" to 5.0)), Codec.json(SettingsPayload.cap("per_day", 5)))
        assertEquals(mapOf("schedules" to mapOf("nightly" to mapOf("every" to "6h"))), Codec.json(SettingsPayload.schedule("nightly", "6h")))
        assertEquals(mapOf("tracker" to mapOf("require_label" to true)), Codec.json(SettingsPayload.tracker("require_label", true)))
        assertEquals(mapOf("routing" to mapOf("failed" to mapOf("email" to "5m"))), Codec.json(SettingsPayload.route("failed", "email", "5m")))
        // Turning a channel off sends null, which removes it from the file.
        val off = SettingsPayload.route("failed", "email", null)
        assertTrue(off.contains("\"email\":null"), off)
        assertEquals(mapOf("name" to "web/nightly"), Codec.json(SettingsPayload.runSchedule("web", "nightly")))
        assertEquals("/projects/web/settings", SettingsPayload.path("web"))
    }

    private val remoteBody = """{"mode":"favor-remote","default":"local","problem":"unknown mode `x`, treated as local","changed_by":"owner","changed_at":"2026-11-21T10:00:00Z","projects":[{"project":"web","remote":true,"runs_on":"macos-latest","mode":"remote","source":"project"},{"project":"api","remote":true,"runs_on":"ubuntu-latest","mode":"favor-remote","source":"global"},{"project":"local-only","remote":false,"runs_on":"","mode":"local","source":"no [remote_runs]"}]}"""

    @Test fun theRemoteStatusParsesInThreeSourceStates() {
        val r = RemoteSettings.parse(remoteBody)
        assertEquals("favor-remote", r.mode)
        assertEquals("unknown mode `x`, treated as local", r.problem)
        assertEquals("Changed by owner at 2026-11-21T10:00:00Z", r.changedText)
        assertEquals(3, r.projects.size)
        assertEquals(RemoteSettings.Project("web", true, "macos-latest", "remote", "project"), r.project("web"))
        assertEquals("set for this project", r.project("web")?.sourceText)
        assertEquals("follows the global mode", r.project("api")?.sourceText)
        val none = r.project("local-only")!!
        assertFalse(none.remote)
        assertEquals("always runs here: the project file has no [remote_runs]; a mode chosen here sends its runs to nodes", none.sourceText)
        assertFalse(none.nodesOnly)
        val only = RemoteSettings.parse("""{"projects":[{"project":"app","remote":false,"nodes_only":true,"runs_on":null,"mode":"remote","source":"project"}]}""").project("app")!!
        assertEquals("remote (nodes only: no GitHub setup)", only.sourceText)
        assertEquals(RemoteSettings(), RemoteSettings.parse("not json"))
    }

    @Test fun theModeChangesBuildTheirBodiesAndARefusalIsTheNotice() {
        val m = MonitorModel(MemoryPreferences())
        m.project = "web"
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        m.loadSettings()
        assertTrue(sent.any { it.id == "remote" && it.raw?.method == "GET" && it.raw?.path == "/remote" })
        sent.clear()
        m.changeGlobalMode("remote")
        m.changeProjectMode("favor-local")
        assertEquals(listOf("remote-save", "remote-save"), sent.map { it.id })
        assertEquals(mapOf("mode" to "remote"), Codec.json(sent[0].raw!!.json))
        assertEquals(mapOf("mode" to "favor-local", "project" to "web"), Codec.json(sent[1].raw!!.json))
        m.apply(ServerMessage(result = CommandResult(id = "remote-save", ok = false, error = "project `web` has no [remote_runs]")))
        assertEquals("project `web` has no [remote_runs]", m.settingsNotice)
        sent.clear()
        m.apply(ServerMessage(result = CommandResult(id = "remote-save", ok = true)))
        assertEquals(listOf("/remote"), sent.map { it.raw?.path })
    }

    @Test fun thePageIsAnAddress() {
        assertEquals("mason://settings", Page.Settings.url)
        assertEquals(Page.Settings, Page.from("mason://settings"))
        assertNull(Page.from("mason://settings/x"))
    }

    // ---- test groups (docs/test-groups.md) ----

    /** The settings answer of a project with the document's three groups. */
    private fun groupsAnswer(owner: Boolean = true) =
        """{"project":"web","test_groups":{"groups":[{"name":"fast","up_to_s":1.0,"steps":["develop","testing","nightly"],"on_red":"red"},{"name":"medium","up_to_s":20.0,"steps":["testing","nightly"],"on_red":"red"},{"name":"slow","up_to_s":null,"steps":["nightly"],"on_red":"warn"}],"summary":{"times":[{"group":"fast","suite":"cargo","tests":900,"total_ms":90000,"wall_ms":12000},{"group":"fast","suite":"swift","tests":1,"total_ms":500,"wall_ms":500}],"unmeasured":4}},"catalogue":{"caller":{"owner":$owner,"paired":false},"sections":[{"entries":[{"key":"test_groups.fast.steps","written":["develop","testing","nightly"]},{"key":"test_groups.fast.up_to_s","written":1},{"key":"test_groups.medium.steps","written":["testing","nightly"]},{"key":"test_groups.medium.up_to_s","written":20},{"key":"test_groups.slow.on_red","written":"warn"},{"key":"test_groups.slow.steps","written":["nightly"]},{"key":"max_in_flight","written":3}]}]}}"""

    private val saved get() = SettingsSnapshot.parse(groupsAnswer()).testGroups!!
    private val base get() = TestGroupsDraft.of(saved)

    @Test fun theTestGroupsParseWithCountsTimesAndWrittenKeys() {
        val t = saved
        assertEquals(listOf("fast", "medium", "slow"), t.groups.map { it.name })
        assertEquals(listOf(1000L, 20000L, null), t.groups.map { it.upToMs })
        assertEquals(listOf(false, false, true), t.groups.map { it.warnOnly })
        assertEquals("901 tests, about 12 s to run", t.summaryText("fast"))
        assertEquals("No tests", t.summaryText("medium"))
        assertEquals("4 tests with no time yet. They run in Testing, Landing and Nightly.", t.unmeasuredText)
        assertEquals(6, t.written.size)
        assertEquals(emptyList(), SettingsSnapshot.parse("""{"project":"web","test_groups":null}""").testGroups?.groups)
        assertNull(SettingsSnapshot.parse("""{"project":"web"}""").testGroups)
    }

    /** [groupsAnswer] with Landing on the fast and medium groups. */
    private val withLanding get() =
        SettingsSnapshot.parse(groupsAnswer().replace(""""testing","nightly"""", """"testing","landing","nightly"""")).testGroups!!

    @Test fun landingIsReadWrittenInOrderAndCanBeCancelled() {
        // Settings saved before the step: no box is ticked, and the line says what landing runs.
        assertEquals(listOf(false, false, false), saved.groups.map { it.landing })
        assertEquals(TestGroups.NO_LANDING, base.landingText)
        assertEquals(listOf(true, true, false), withLanding.groups.map { it.landing })
        assertEquals(TestGroups.CHANGED_AT_LANDING, TestGroupsDraft.of(withLanding).landingText)
        assertFalse(TestGroupsDraft.of(withLanding).isDirty(withLanding))

        val ticked = base.update(0) { it.copy(landing = true) }
        assertEquals(TestGroups.CHANGED_AT_LANDING, ticked.landingText)
        assertEquals(mapOf<String, Any?>("test_groups.fast.steps" to listOf("develop", "testing", "landing", "nightly")), ticked.changes(saved))
        assertFalse(ticked.update(0) { it.copy(landing = false) }.isDirty(saved))
        assertEquals(
            mapOf<String, Any?>("test_groups.medium.steps" to listOf("testing", "nightly")),
            TestGroupsDraft.of(withLanding).update(1) { it.copy(landing = false) }.changes(withLanding),
        )

        // A new group takes Landing when any group has it, so adding one neither drops its tests
        // from landing nor turns landing's filter on.
        assertEquals(listOf("testing", "landing", "nightly"), TestGroupsDraft.of(withLanding).add().changes(withLanding)["test_groups.group.steps"])
        assertEquals(listOf("testing", "nightly"), base.add().changes(saved)["test_groups.group.steps"])
        assertEquals(listOf(false), TestGroupsDraft().add().rows.map { it.landing })

        val sent = mutableListOf<Command>()
        val m = groupsModel(groupsAnswer(), sent)
        m.editTestGroups { d -> d.update(2) { it.copy(landing = true) } }
        assertTrue(m.activeTestGroupsDraft != null)
        // A daemon without the step refuses the name: its words are shown like any refusal.
        m.saveTestGroups()
        assertEquals("""{"set":{"test_groups.slow.steps":["landing","nightly"]}}""", sent[0].raw?.json)
        m.groupsSaved(false, 400, "unknown step `landing`")
        assertEquals("unknown step `landing`", m.testGroupsError)
        m.cancelTestGroups()
        assertNull(m.activeTestGroupsDraft)
    }

    @Test fun rangesArePlainAndOneBorderMovesBothNeighbours() {
        assertEquals(listOf("under 1 s", "1 to 20 s", "over 20 s"), base.rows.map { base.rangeText(it.id) })
        val d = base.update(1) { it.copy(upTo = "30") }
        assertEquals(listOf("under 1 s", "1 to 30 s", "over 30 s"), d.rows.map { d.rangeText(it.id) })
        assertEquals(mapOf<String, Any?>("test_groups.medium.up_to_s" to 30L), d.changes(saved))
    }

    @Test fun eachTestGroupRuleIsShownBesideItsField() {
        fun name(n: String) = base.update(0) { it.copy(name = n) }.error(0, TestGroupsDraft.Field.NAME)
        fun border(v: String, id: Int = 0) = base.update(0) { it.copy(upTo = v) }.error(id, TestGroupsDraft.Field.BORDER)
        assertEquals("Use lowercase letters, digits, - and _.", name("Fast!"))
        assertEquals("Give the group a name.", name(""))
        assertEquals("Another group has this name.", name("slow"))
        assertEquals("Enter a number of seconds.", border("soon"))
        assertEquals("Must be above 0.", border("0"))
        assertEquals("Must be more than 20 s, where the group before ends.", border("20", id = 1))
        assertNull(border("20", id = 2))
        assertEquals("range not set", base.update(0) { it.copy(upTo = "20") }.rangeText(1))
        assertTrue(base.isValid)
        assertFalse(base.update(0) { it.copy(upTo = "") }.isValid)
    }

    @Test fun addRemoveRenameAndTurnOffMakeOneSetEach() {
        val added = base.add()
        assertEquals(listOf("fast", "medium", "group", "slow"), added.rows.map { it.name })
        assertEquals(mapOf<String, Any?>("test_groups.group.up_to_s" to 40L, "test_groups.group.steps" to listOf("testing", "nightly")), added.changes(saved))
        assertEquals(mapOf<String, Any?>("test_groups.medium.steps" to null, "test_groups.medium.up_to_s" to null), base.remove(1).changes(saved))
        assertEquals(
            mapOf<String, Any?>("test_groups.slow.steps" to null, "test_groups.slow.on_red" to null, "test_groups.medium.up_to_s" to null),
            base.remove(2).changes(saved),
        )
        assertEquals(
            mapOf<String, Any?>("test_groups.slow.steps" to null, "test_groups.slow.on_red" to null, "test_groups.long.steps" to listOf("nightly"), "test_groups.long.on_red" to "warn"),
            base.update(2) { it.copy(name = "long") }.changes(saved),
        )
        val off = TestGroupsDraft().changes(saved)
        assertEquals(6, off.size)
        assertTrue(off.values.all { it == null })
        assertFalse(base.isDirty(saved))
        val preset = TestGroupsDraft.preset().changes(TestGroups())
        assertEquals(1L, preset["test_groups.fast.up_to_s"])
        assertEquals(20L, preset["test_groups.medium.up_to_s"])
        assertEquals("warn", preset["test_groups.slow.on_red"])
        assertEquals(listOf("develop", "testing", "landing", "nightly"), preset["test_groups.fast.steps"])
        assertEquals(listOf("testing", "landing", "nightly"), preset["test_groups.medium.steps"])
        assertEquals(listOf("nightly"), preset["test_groups.slow.steps"])
        assertEquals(6, preset.size)
    }

    @Test fun warningMoreTestsOrChangingOnRedAsksFirst() {
        assertEquals(TestGroupsDraft.WARN_MORE, base.update(1) { it.copy(warnOnly = true) }.confirmation(saved))
        assertEquals(TestGroupsDraft.WARN_MORE, base.update(1) { it.copy(upTo = "10") }.confirmation(saved))
        assertEquals(TestGroupsDraft.ON_RED, base.update(2) { it.copy(warnOnly = false) }.confirmation(saved))
        assertNull(base.update(1) { it.copy(upTo = "30") }.confirmation(saved))
    }

    private fun groupsModel(json: String, sent: MutableList<Command>) = MonitorModel(MemoryPreferences()).also { m ->
        m.project = "web"
        m.isOwner = true
        m.sender = { sent += it }
        m.settings = SettingsSnapshot.parse(json)
    }

    private fun MonitorModel.groupsSaved(ok: Boolean, status: Int = 200, error: String = "") =
        apply(ServerMessage(result = CommandResult(id = "test-groups-save", ok = ok, status = status, error = error)))

    @Test fun saveSendsOneAtomicChangeAndKeepsTheDraftOnARefusal() {
        val sent = mutableListOf<Command>()
        val m = groupsModel(groupsAnswer(), sent)
        m.editTestGroups { d -> d.update(0) { it.copy(upTo = "2") }.update(1) { it.copy(develop = true) } }
        assertTrue(sent.isEmpty())
        m.saveTestGroups()
        assertEquals(listOf("/projects/web/settings"), sent.map { it.raw?.path })
        assertEquals("""{"set":{"test_groups.fast.up_to_s":2,"test_groups.medium.steps":["develop","testing","nightly"]}}""", sent[0].raw?.json)
        m.groupsSaved(false, 400, "test group `fast`: no")
        assertEquals("test group `fast`: no", m.testGroupsError)
        assertTrue(m.activeTestGroupsDraft != null)
        sent.clear()
        m.saveTestGroups()
        m.groupsSaved(true)
        assertNull(m.testGroupsDraft)
        assertTrue(sent.any { it.id == "settings" })
    }

    @Test fun aConfirmationIsAskedByTheClientOrTheDaemon() {
        val sent = mutableListOf<Command>()
        val m = groupsModel(groupsAnswer(), sent)
        m.editTestGroups { d -> d.update(1) { it.copy(warnOnly = true) } }
        m.saveTestGroups()
        assertTrue(sent.isEmpty())
        assertEquals(TestGroupsDraft.WARN_MORE, m.testGroupsAsk)
        m.saveTestGroups(confirmed = true)
        assertEquals("""{"confirm":true,"set":{"test_groups.medium.on_red":"warn"}}""", sent[0].raw?.json)
        m.cancelTestGroups()
        m.testGroupsSaving = false
        m.editTestGroups { d -> d.update(0) { it.copy(upTo = "2") } }
        m.saveTestGroups()
        m.groupsSaved(false, 409, "send it again with confirm: true after reading the diff")
        assertEquals(TestGroupsDraft.ON_RED, m.testGroupsAsk)
        assertNull(m.testGroupsError)
    }

    @Test fun cancelDropsTheDraftAndANonOwnerCannotEdit() {
        val sent = mutableListOf<Command>()
        val m = groupsModel(groupsAnswer(), sent)
        m.editTestGroups { TestGroupsDraft() }
        m.cancelTestGroups()
        assertNull(m.activeTestGroupsDraft)
        for (viewer in listOf(groupsModel(groupsAnswer(owner = false), sent), groupsModel(groupsAnswer(), sent).also { it.isOwner = false })) {
            assertFalse(viewer.canEditTestGroups)
            viewer.editTestGroups { TestGroupsDraft() }
            assertNull(viewer.testGroupsDraft)
            viewer.saveTestGroups()
        }
        assertTrue(sent.isEmpty())
    }
}
