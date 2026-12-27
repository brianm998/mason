// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

@MainActor
final class SettingsModelTests: XCTestCase {
    func testTheProjectSettingsParseAndANonSecretTokenIsOnlyAReference() {
        let s = SettingsSnapshot(json: ##"{"project":"web","proposals":{"agent_normal":"queued","agent_blocks":"queued","outside_normal":"proposed","outside_blocks":"proposed","per_task":3,"per_day":20,"introspection":{"low_small":"queued","low_large":"proposed","high_small":"proposed","high_large":"proposed"}},"schedules":[{"name":"nightly","kind":"task","every":"daily","title":"Sweep"}],"tracker":{"kind":"github","interval_s":60,"label":"mason","import_as":"proposed","require_label":true,"token":"set in file, not shown"}}"##)
        XCTAssertEqual(s.project, "web")
        XCTAssertEqual(s.dispositions["agent_normal"], "queued")
        XCTAssertEqual(s.introspection["low_small"], "queued")
        XCTAssertEqual(s.perDay, 20)
        XCTAssertEqual(s.schedules, [.init(name: "nightly", kind: "task", every: "daily", title: "Sweep")])
        XCTAssertEqual(s.tracker?.intervalS, 60)
        XCTAssertEqual(s.tracker?.requireLabel, true)
        XCTAssertEqual(s.tracker?.token, "set in file, not shown")
        XCTAssertNil(SettingsSnapshot(json: ##"{"project":"web","tracker":null}"##).tracker)
        XCTAssertEqual(SettingsSnapshot(json: "not json"), SettingsSnapshot())
    }

    func testTheInFlightCapParsesWhetherSetUnsetOrAbsent() {
        let set = SettingsSnapshot(json: ##"{"project":"web","in_flight":{"cap":30,"taking_slots":21,"held":4}}"##)
        XCTAssertEqual(set.inFlight, SettingsSnapshot.InFlight(cap: 30, takingSlots: 21, held: 4))
        XCTAssertEqual(set.inFlight?.line, "21 in flight now (not counting tasks landing or waiting for you); 4 held by the cap")
        let none = SettingsSnapshot(json: ##"{"project":"web","in_flight":{"cap":null,"taking_slots":2,"held":0}}"##)
        XCTAssertNotNil(none.inFlight)
        XCTAssertNil(none.inFlight?.cap)
        XCTAssertNil(SettingsSnapshot(json: ##"{"project":"web"}"##).inFlight)
    }

    func testTheInFlightCapPayloadsAndTheHeldActivity() {
        XCTAssertEqual(SettingsPayload.inFlightCap(30), ##"{"set":{"max_in_flight":30}}"##)
        XCTAssertEqual(SettingsPayload.inFlightCap(nil), ##"{"set":{"max_in_flight":null}}"##)
        XCTAssertTrue(SettingsPayload.isInFlightHold("Held: at the in-flight cap (20)"))
        XCTAssertFalse(SettingsPayload.isInFlightHold("waiting for a session"))
    }

    func testTheNotificationRoutesParse() {
        let n = NotifySettings(json: ##"{"error":null,"routing":[{"condition":"failed","rules":[{"channel":"monitor","after_s":0},{"channel":"sound","after_s":0}]},{"condition":"paused","rules":[{"channel":"monitor","after_s":0}]}],"channels":["monitor","sound","email"],"quiet":{"sound":"22:00-07:00"},"reminder_after_s":1800,"reminder_repeat_s":7200,"configured":{"email":false,"webhook":true}}"##)
        XCTAssertEqual(n.routes.count, 2)
        XCTAssertTrue(n.sends("failed", to: "sound"))
        XCTAssertFalse(n.sends("paused", to: "sound"))
        XCTAssertFalse(n.sends("nonsense", to: "sound"))
        XCTAssertEqual(n.quiet["sound"], "22:00-07:00")
        XCTAssertEqual(n.reminderAfterS, 1800)
        XCTAssertEqual(n.configured["webhook"], true)
    }

    private func object(_ s: String) -> [String: Any] {
        (try? JSONSerialization.jsonObject(with: Data(s.utf8))) as? [String: Any] ?? [:]
    }

    func testEachPayloadIsOneSmallChange() {
        XCTAssertEqual(object(SettingsPayload.disposition(key: "agent_normal", value: "queued")) as NSDictionary,
                       ["proposals": ["agent_normal": "queued"]] as NSDictionary)
        XCTAssertEqual(object(SettingsPayload.introspection(key: "high_large", value: "queued")) as NSDictionary,
                       ["proposals": ["introspection": ["high_large": "queued"]]] as NSDictionary)
        XCTAssertEqual(object(SettingsPayload.cap(key: "per_day", value: 5)) as NSDictionary,
                       ["proposals": ["per_day": 5]] as NSDictionary)
        XCTAssertEqual(object(SettingsPayload.schedule(name: "nightly", every: "6h")) as NSDictionary,
                       ["schedules": ["nightly": ["every": "6h"]]] as NSDictionary)
        XCTAssertEqual(object(SettingsPayload.tracker(key: "require_label", value: true)) as NSDictionary,
                       ["tracker": ["require_label": true]] as NSDictionary)
        XCTAssertEqual(object(SettingsPayload.route(condition: "failed", channel: "email", delay: "5m")) as NSDictionary,
                       ["routing": ["failed": ["email": "5m"]]] as NSDictionary)
        // Turning a channel off sends null, which removes it from the file.
        XCTAssertEqual(object(SettingsPayload.route(condition: "failed", channel: "email", delay: nil)) as NSDictionary,
                       ["routing": ["failed": ["email": NSNull()]]] as NSDictionary)
        XCTAssertEqual(object(SettingsPayload.runSchedule(project: "web", name: "nightly")) as NSDictionary,
                       ["name": "web/nightly"] as NSDictionary)
        XCTAssertEqual(SettingsPayload.settingsPath(project: "web"), "/projects/web/settings")
    }

    private static let remoteBody = ##"{"mode":"favor-remote","default":"local","problem":"unknown mode `x`, treated as local","changed_by":"owner","changed_at":"2026-11-21T10:00:00Z","projects":[{"project":"web","remote":true,"runs_on":"macos-latest","mode":"remote","source":"project"},{"project":"api","remote":true,"runs_on":"ubuntu-latest","mode":"favor-remote","source":"global"},{"project":"local-only","remote":false,"runs_on":"","mode":"local","source":"no [remote_runs]"}]}"##

    func testTheRemoteStatusParsesInThreeSourceStates() {
        let r = RemoteSettings(json: Self.remoteBody)
        XCTAssertEqual(r.mode, "favor-remote")
        XCTAssertEqual(r.problem, "unknown mode `x`, treated as local")
        XCTAssertEqual(r.changedBy, "owner")
        XCTAssertEqual(r.changedText, "Changed by owner at 2026-11-21T10:00:00Z")
        XCTAssertEqual(r.projects.count, 3)
        let web = r.project("web")!
        XCTAssertEqual([web.remote, web.runsOn, web.mode, web.source], [true, "macos-latest", "remote", "project"] as [AnyHashable])
        XCTAssertEqual(web.sourceText, "set for this project")
        XCTAssertEqual(r.project("api")?.sourceText, "follows the global mode")
        let none = r.project("local-only")!
        XCTAssertFalse(none.remote)
        XCTAssertEqual(none.sourceText, "always runs here: the project file has no [remote_runs]; a mode chosen here sends its runs to nodes")
        XCTAssertFalse(none.nodesOnly)
        let only = RemoteSettings(json: ##"{"projects":[{"project":"app","remote":false,"nodes_only":true,"runs_on":null,"mode":"remote","source":"project"}]}"##).project("app")!
        XCTAssertEqual(only.sourceText, "remote (nodes only: no GitHub setup)")
        XCTAssertEqual(RemoteSettings(json: "not json"), RemoteSettings())
    }

    func testTheModeChangesBuildTheirBodiesAndARefusalIsTheNotice() {
        let m = MonitorModel()
        m.project = "web"
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.loadSettings()
        XCTAssertTrue(sent.contains { $0.id == "remote" && $0.raw.method == "GET" && $0.raw.path == "/remote" })
        sent = []
        m.changeGlobalMode("remote")
        m.changeProjectMode("favor-local")
        XCTAssertEqual(sent.map(\.id), ["remote-save", "remote-save"])
        XCTAssertEqual(sent.map(\.raw.path), ["/remote", "/remote"])
        XCTAssertEqual(object(sent[0].raw.json) as NSDictionary, ["mode": "remote"] as NSDictionary)
        XCTAssertEqual(object(sent[1].raw.json) as NSDictionary, ["mode": "favor-local", "project": "web"] as NSDictionary)
        var r = Mason_V1_CommandResult()
        r.id = "remote-save"; r.ok = false; r.error = "project `web` has no [remote_runs]"
        var sm = Mason_V1_ServerMessage()
        sm.result = r
        m.apply(sm)
        XCTAssertEqual(m.settingsNotice, "project `web` has no [remote_runs]")
        // An answer that worked reloads /remote.
        sent = []
        r.ok = true; r.error = ""
        sm.result = r
        m.apply(sm)
        XCTAssertEqual(sent.map(\.raw.path), ["/remote"])
    }

    func testThePageIsAnAddressAndThePageHasAPlaceInTheSidebar() {
        XCTAssertEqual(Page.settings.url.absoluteString, "mason://settings")
        XCTAssertEqual(Page.from(url: URL(string: "mason://settings")!), .settings)
        XCTAssertNil(Page.from(url: URL(string: "mason://settings/x")!))
    }

    // MARK: test groups (docs/test-groups.md)

    /// The settings answer of a project with the document's three groups.
    static func groupsAnswer(owner: Bool = true, paired: Bool = false) -> String {
        ##"{"project":"web","test_groups":{"groups":[{"name":"fast","up_to_s":1.0,"steps":["develop","testing","nightly"],"on_red":"red"},{"name":"medium","up_to_s":20.0,"steps":["testing","nightly"],"on_red":"red"},{"name":"slow","up_to_s":null,"steps":["nightly"],"on_red":"warn"}],"summary":{"times":[{"group":"fast","suite":"cargo","tests":900,"total_ms":90000,"wall_ms":12000},{"group":"fast","suite":"swift","tests":1,"total_ms":500,"wall_ms":500},{"group":"slow","suite":"cargo","tests":3,"total_ms":200000,"wall_ms":200000}],"unmeasured":4}},"catalogue":{"caller":{"owner":OWNER,"paired":PAIRED},"sections":[{"entries":[{"key":"test_groups.fast.steps","written":["develop","testing","nightly"]},{"key":"test_groups.fast.up_to_s","written":1},{"key":"test_groups.medium.steps","written":["testing","nightly"]},{"key":"test_groups.medium.up_to_s","written":20},{"key":"test_groups.slow.on_red","written":"warn"},{"key":"test_groups.slow.steps","written":["nightly"]},{"key":"max_in_flight","written":3}]}]}}"##
            .replacingOccurrences(of: "OWNER", with: String(owner)).replacingOccurrences(of: "PAIRED", with: String(paired))
    }

    private var saved: TestGroups { SettingsSnapshot(json: Self.groupsAnswer()).testGroups! }

    private func groupSet(_ d: TestGroupsDraft) -> NSDictionary { d.changes(from: saved) as NSDictionary }

    func testTheAnswerParsesWithCountsTimesAndWrittenKeys() {
        let t = saved
        XCTAssertEqual(t.groups.map(\.name), ["fast", "medium", "slow"])
        XCTAssertEqual(t.groups.map(\.upToMs), [1000, 20000, nil])
        XCTAssertEqual(t.groups.map(\.warnOnly), [false, false, true])
        XCTAssertEqual(t.tests("fast"), 901)
        XCTAssertEqual(t.wallMs("fast"), 12500)
        XCTAssertEqual(t.summaryText("fast"), "901 tests, about 12 s to run")
        XCTAssertEqual(t.summaryText("medium"), "No tests")
        XCTAssertEqual(t.unmeasuredText, "4 tests with no time yet. They run in Testing, Landing and Nightly.")
        XCTAssertEqual(t.written.count, 6)
        XCTAssertTrue(t.owner)
        // No groups is not the same as a daemon that says nothing of them.
        XCTAssertEqual(SettingsSnapshot(json: ##"{"project":"web","test_groups":null}"##).testGroups?.groups, [])
        XCTAssertNil(SettingsSnapshot(json: ##"{"project":"web"}"##).testGroups)
    }

    /// `groupsAnswer` with Landing on the fast and medium groups.
    private var withLanding: TestGroups {
        SettingsSnapshot(json: Self.groupsAnswer()
            .replacingOccurrences(of: ##""testing","nightly""##, with: ##""testing","landing","nightly""##)).testGroups!
    }

    func testLandingIsReadWrittenInOrderAndCanBeCancelled() {
        // Settings saved before the step: no box is ticked, and the line says what landing runs.
        XCTAssertEqual(saved.groups.map(\.landing), [false, false, false])
        XCTAssertEqual(TestGroupsDraft(saved).landingText, TestGroups.noLandingText)
        XCTAssertEqual(withLanding.groups.map(\.landing), [true, true, false])
        XCTAssertEqual(TestGroupsDraft(withLanding).landingText, TestGroups.changedAtLandingText)
        XCTAssertFalse(TestGroupsDraft(withLanding).isDirty(from: withLanding))

        var d = TestGroupsDraft(saved)
        d.rows[0].landing = true
        XCTAssertEqual(d.landingText, TestGroups.changedAtLandingText)
        XCTAssertEqual(groupSet(d), ["test_groups.fast.steps": ["develop", "testing", "landing", "nightly"]])
        d.rows[0].landing = false
        XCTAssertFalse(d.isDirty(from: saved))

        d = TestGroupsDraft(withLanding)
        d.rows[1].landing = false
        XCTAssertEqual(d.changes(from: withLanding) as NSDictionary, ["test_groups.medium.steps": ["testing", "nightly"]])

        // A new group takes Landing when any group has it, so adding one neither drops its tests
        // from landing nor turns landing's filter on.
        d = TestGroupsDraft(withLanding)
        d.add()
        XCTAssertEqual(d.changes(from: withLanding)["test_groups.group.steps"] as? [String], ["testing", "landing", "nightly"])
        d = TestGroupsDraft(saved)
        d.add()
        XCTAssertEqual(d.changes(from: saved)["test_groups.group.steps"] as? [String], ["testing", "nightly"])
        d = TestGroupsDraft()
        d.add()
        XCTAssertEqual(d.rows.map(\.landing), [false])

        var sent: [Mason_V1_Command] = []
        let m = groupsModel(Self.groupsAnswer()) { sent.append($0) }
        m.editTestGroups { $0.rows[2].landing = true }
        XCTAssertNotNil(m.activeTestGroupsDraft)
        // A daemon without the step refuses the name: its words are shown like any refusal.
        m.saveTestGroups()
        XCTAssertEqual(sent.first?.raw.json, ##"{"set":{"test_groups.slow.steps":["landing","nightly"]}}"##)
        groupsSaved(m, ok: false, status: 400, error: "unknown step `landing`")
        XCTAssertEqual(m.testGroupsError, "unknown step `landing`")
        m.cancelTestGroups()
        XCTAssertNil(m.activeTestGroupsDraft)
    }

    func testRangesAreWrittenPlainlyAndOneBorderMovesBothNeighbours() {
        var d = TestGroupsDraft(saved)
        XCTAssertEqual(d.rows.map { d.rangeText($0.id) }, ["under 1 s", "1 to 20 s", "over 20 s"])
        d.rows[1].upTo = "30"
        XCTAssertEqual(d.rows.map { d.rangeText($0.id) }, ["under 1 s", "1 to 30 s", "over 30 s"])
        XCTAssertEqual(groupSet(d), ["test_groups.medium.up_to_s": 30])
    }

    func testEachRuleIsShownBesideItsField() {
        var d = TestGroupsDraft(saved)
        XCTAssertTrue(d.isValid)
        d.rows[0].name = "Fast!"
        XCTAssertEqual(d.error(0, .name), "Use lowercase letters, digits, - and _.")
        d.rows[0].name = ""
        XCTAssertEqual(d.error(0, .name), "Give the group a name.")
        d.rows[0].name = "slow"
        XCTAssertEqual(d.error(0, .name), "Another group has this name.")
        d.rows[0].name = "fast"
        for (text, why) in [("", "Enter a number of seconds."), ("soon", "Enter a number of seconds."), ("0", "Must be above 0.")] {
            d.rows[0].upTo = text
            XCTAssertEqual(d.error(0, .border), why, text)
        }
        d.rows[0].upTo = "20"
        XCTAssertEqual(d.error(1, .border), "Must be more than 20 s, where the group before ends.")
        XCTAssertEqual(d.rangeText(1), "range not set")
        XCTAssertNil(d.error(2, .border))
        XCTAssertFalse(d.isValid)
    }

    func testAddRemoveRenameAndTurnOffMakeOneSetEach() {
        var d = TestGroupsDraft(saved)
        d.add()
        XCTAssertEqual(d.rows.map(\.name), ["fast", "medium", "group", "slow"])
        XCTAssertEqual(groupSet(d), ["test_groups.group.up_to_s": 40, "test_groups.group.steps": ["testing", "nightly"]])

        d = TestGroupsDraft(saved)
        d.remove(1)
        XCTAssertEqual(groupSet(d), ["test_groups.medium.steps": NSNull(), "test_groups.medium.up_to_s": NSNull()])

        // The longest group goes: the one before takes everything longer.
        d = TestGroupsDraft(saved)
        d.remove(2)
        XCTAssertEqual(d.rangeText(1), "over 1 s")
        XCTAssertEqual(groupSet(d), ["test_groups.slow.steps": NSNull(), "test_groups.slow.on_red": NSNull(),
                                "test_groups.medium.up_to_s": NSNull()])

        d = TestGroupsDraft(saved)
        d.rows[2].name = "long"
        XCTAssertEqual(groupSet(d), ["test_groups.slow.steps": NSNull(), "test_groups.slow.on_red": NSNull(),
                                "test_groups.long.steps": ["nightly"], "test_groups.long.on_red": "warn"])

        d = TestGroupsDraft(saved)
        d.rows = []
        XCTAssertEqual(groupSet(d).count, 6)
        XCTAssertTrue(groupSet(d).allValues.allSatisfy { $0 is NSNull })

        XCTAssertFalse(TestGroupsDraft(saved).isDirty(from: saved))
    }

    func testThePresetIsTheDocumentsThreeGroups() {
        let none = TestGroups()
        let p = TestGroupsDraft.preset()
        XCTAssertEqual(p.rows.map { p.rangeText($0.id) }, ["under 1 s", "1 to 20 s", "over 20 s"])
        XCTAssertEqual(p.changes(from: none) as NSDictionary, [
            "test_groups.fast.up_to_s": 1, "test_groups.fast.steps": ["develop", "testing", "landing", "nightly"],
            "test_groups.medium.up_to_s": 20, "test_groups.medium.steps": ["testing", "landing", "nightly"],
            "test_groups.slow.steps": ["nightly"], "test_groups.slow.on_red": "warn",
        ])
        XCTAssertFalse(TestGroupsDraft.preset(warnSlow: false).rows[2].warnOnly)
    }

    func testWarningMoreTestsOrChangingOnRedAsksFirst() {
        var d = TestGroupsDraft(saved)
        d.rows[1].warnOnly = true
        XCTAssertEqual(d.confirmation(from: saved), TestGroupsDraft.warnMoreText)
        // A lower border of the warning group covers more run times, though no switch moved.
        d = TestGroupsDraft(saved)
        d.rows[1].upTo = "10"
        XCTAssertEqual(d.confirmation(from: saved), TestGroupsDraft.warnMoreText)
        d = TestGroupsDraft(saved)
        d.rows[2].warnOnly = false
        XCTAssertEqual(d.confirmation(from: saved), TestGroupsDraft.onRedText)
        d = TestGroupsDraft(saved)
        d.rows[1].upTo = "30"
        XCTAssertNil(d.confirmation(from: saved))
    }

    private func groupsModel(_ json: String, sent: @escaping (Mason_V1_Command) -> Void) -> MonitorModel {
        let m = MonitorModel()
        m.project = "web"
        m.isOwner = true
        m.sender = sent
        m.settings = SettingsSnapshot(json: json)
        return m
    }

    private func groupsSaved(_ m: MonitorModel, ok: Bool, status: UInt32 = 200, error: String = "") {
        var r = Mason_V1_CommandResult()
        r.id = "test-groups-save"; r.ok = ok; r.status = status; r.error = error
        m.apply(.with { $0.result = r })
    }

    func testSaveSendsOneAtomicChangeAndKeepsTheDraftOnARefusal() {
        var sent: [Mason_V1_Command] = []
        let m = groupsModel(Self.groupsAnswer()) { sent.append($0) }
        m.editTestGroups { $0.rows[0].upTo = "2"; $0.rows[1].develop = true }
        XCTAssertTrue(sent.isEmpty, "a draft sends nothing")
        m.saveTestGroups()
        XCTAssertEqual(sent.map(\.raw.path), ["/projects/web/settings"])
        XCTAssertEqual(sent.first?.raw.json,
                       ##"{"set":{"test_groups.fast.up_to_s":2,"test_groups.medium.steps":["develop","testing","nightly"]}}"##)
        groupsSaved(m, ok: false, status: 400, error: "test group `fast`: no")
        XCTAssertEqual(m.testGroupsError, "test group `fast`: no")
        XCTAssertNotNil(m.activeTestGroupsDraft)
        sent = []
        m.saveTestGroups()
        groupsSaved(m, ok: true)
        XCTAssertNil(m.testGroupsDraft)
        XCTAssertTrue(sent.contains { $0.id == "settings" })
    }

    func testAConfirmationIsAskedByTheClientOrTheDaemon() {
        var sent: [Mason_V1_Command] = []
        let m = groupsModel(Self.groupsAnswer()) { sent.append($0) }
        m.editTestGroups { $0.rows[1].warnOnly = true }
        m.saveTestGroups()
        XCTAssertTrue(sent.isEmpty)
        XCTAssertEqual(m.testGroupsAsk, TestGroupsDraft.warnMoreText)
        m.saveTestGroups(confirmed: true)
        XCTAssertEqual(sent.first?.raw.json, ##"{"confirm":true,"set":{"test_groups.medium.on_red":"warn"}}"##)
        m.cancelTestGroups()

        sent = []
        m.editTestGroups { $0.rows[0].upTo = "2" }
        m.saveTestGroups()
        groupsSaved(m, ok: false, status: 409, error: "this change weakens a guard; send it again with confirm: true after reading the diff")
        XCTAssertNotNil(m.testGroupsAsk)
        XCTAssertNil(m.testGroupsError)
    }

    func testCancelDropsTheDraftAndANonOwnerCannotEdit() {
        var sent: [Mason_V1_Command] = []
        let m = groupsModel(Self.groupsAnswer()) { sent.append($0) }
        m.editTestGroups { $0.rows = [] }
        m.cancelTestGroups()
        XCTAssertNil(m.activeTestGroupsDraft)
        for json in [Self.groupsAnswer(owner: false), Self.groupsAnswer()] {
            let v = groupsModel(json) { sent.append($0) }
            v.isOwner = json == Self.groupsAnswer(owner: false)
            XCTAssertFalse(v.canEditTestGroups)
            v.editTestGroups { $0.rows = [] }
            XCTAssertNil(v.testGroupsDraft)
            v.saveTestGroups()
        }
        XCTAssertTrue(sent.isEmpty)
    }
}
