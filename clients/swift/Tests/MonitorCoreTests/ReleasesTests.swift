// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// s2082: the Releases block and page rules, against #1690's golden views (schemas/golden/releases).
@MainActor
final class ReleasesTests: XCTestCase {
    /// The `releases` view of one golden file.
    static func golden(_ name: String) throws -> Mason_V1_View {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../schemas/golden/releases/\(name).json").standardized
        let all = try JSONSerialization.jsonObject(with: Data(contentsOf: root)) as! [String: Any]
        let data = try JSONSerialization.data(withJSONObject: all["releases"]!)
        return try Mason_V1_View(jsonUTF8Data: data)
    }

    static func view(_ name: String) throws -> Mason_V1_ReleasesView {
        guard case .releases(let r)? = try golden(name).body else { throw NSError(domain: "golden", code: 1) }
        return r
    }

    func testSidebarLineOnIdleTrain() throws {
        let v = try Self.view("idle-train")
        let t = Releases.trains(v)[0]
        XCTAssertEqual(Releases.sidebarLine(project: v.project, train: t),
                       "app · public 1.0.0 (b1) · 2 drafts · 2 new since public · 1 since last build · 2 in flight · 1 waiting on you")
        XCTAssertEqual(Releases.statusDot(t), .idle)
        XCTAssertNil(Releases.buildingLine(t))
    }

    func testBuildingLineOnRunning() throws {
        let v = try Self.view("running")
        var t = Releases.trains(v)[0]
        XCTAssertEqual(Releases.buildingLine(t), "building 1.1.0 (b3)")
        t.plan.done = 14; t.plan.total = 22
        XCTAssertEqual(Releases.buildingLine(t), "building 1.1.0 (b3): build 14 of 22 steps")
        XCTAssertEqual(Releases.sidebarLine(project: "app", train: t), "app · building 1.1.0 (b3): build 14 of 22 steps")
        XCTAssertEqual(Releases.statusDot(t), .running)
    }

    func testReleaseNowFollowsTheView() throws {
        let idle = Releases.trains(try Self.view("idle-train"))[0]
        XCTAssertTrue(Releases.releaseNow(idle).enabled)
        let running = Releases.trains(try Self.view("running"))[0]
        let r = Releases.releaseNow(running)
        XCTAssertFalse(r.enabled)
        XCTAssertEqual(r.reason, "A build of this train is already running.")
    }

    func testGearIsOffWhileStateUnknown() {
        XCTAssertFalse(Releases.gear(.setupUnspecified).enabled)
        XCTAssertEqual(Releases.gear(.setupUnspecified).label, "Loading")
        XCTAssertFalse(MonitorModel().openReleaseSetup(.setupUnspecified, project: "app"))
    }

    func testGearPerSetupState() throws {
        XCTAssertTrue(Releases.gear(.setupConfigured).enabled)
        XCTAssertEqual(Releases.gear(.setupNone).label, "Set up releases")
        XCTAssertTrue(Releases.gear(.setupNone).enabled)
        XCTAssertEqual(Releases.statusText(.setupNone), "Not set up")
        XCTAssertEqual(Releases.statusText(.setupSettingUp), "Setting up")
        XCTAssertEqual(Releases.gear(.setupSettingUp).label, "Setting up")
        XCTAssertFalse(Releases.gear(.setupSettingUp).enabled)
        let u = try Self.view("unconfigured")
        let t = Releases.trains(u)
        XCTAssertEqual(t.count, 1)
        XCTAssertEqual(Releases.statusText(t[0].setup), "Not set up")
        XCTAssertEqual(Releases.sidebarLine(project: u.project, train: t[0]), "app · not set up")
        XCTAssertEqual(Releases.statusDot(t[0]), .unconfigured)
    }

    func testGearOpensTheReleaseSettingsSheetOnlyWhenConfigured() {
        let m = MonitorModel()
        XCTAssertFalse(m.openReleaseSetup(.setupSettingUp, project: "app"))
        XCTAssertEqual(m.page, .home)
        XCTAssertFalse(m.releaseSettingsOpen)
        XCTAssertTrue(m.openReleaseSetup(.setupConfigured, project: "app"))
        XCTAssertTrue(m.releaseSettingsOpen)
        XCTAssertEqual(m.page, .home, "the sheet opens, not the Pipeline page")
    }

    func testTheSheetLinksToTheReleaseTab() {
        let m = MonitorModel()
        m.openReleaseSetup(.setupConfigured, project: "app")
        m.openReleaseTab()
        XCTAssertFalse(m.releaseSettingsOpen)
        XCTAssertEqual(m.editorTabRequest, "Release")
        XCTAssertEqual(m.page, .pipeline)
    }

    /// #1692: on a project with no releases the gear asks first; Yes sends one start, No sends nothing.
    func testTheGearOnAnUnconfiguredProjectAsksAndYesStartsTheSetup() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        XCTAssertFalse(m.openReleaseSetup(.setupNone, project: ""), "no project named")
        XCTAssertTrue(m.openReleaseSetup(project: "app"))
        XCTAssertEqual(m.releaseSetupAsk, "app")
        XCTAssertEqual(m.page, .home)
        XCTAssertEqual(Releases.confirmSetupText("app"),
                       "This will start an LLM session to help set up releases for app. Continue?")
        m.confirmReleaseSetup(false)
        XCTAssertNil(m.releaseSetupAsk)
        XCTAssertTrue(sent.isEmpty)
        XCTAssertTrue(m.openReleaseSetup(.setupNone, project: "app"))
        m.confirmReleaseSetup(true)
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(sent[0].release.action, "setup-start")
        XCTAssertEqual(sent[0].release.project, "app")
        m.confirmReleaseSetup(true)
        XCTAssertEqual(sent.count, 1, "the confirmation is spent")
    }

    func testTheSettingUpCardShowsItsProgressAndTheChatSession() {
        var t = Mason_V1_TrainReleases()
        t.setup = .setupSettingUp
        t.outlook = "inventory: done · decisions: doing · plan: pending"
        XCTAssertEqual(Releases.setupProgress(t).map { "\($0.step)=\($0.state)" },
                       ["inventory=done", "decisions=doing", "plan=pending"])
        t.setup = .setupNone
        XCTAssertTrue(Releases.setupProgress(t).isEmpty)
        var s = Mason_V1_ActiveSession()
        s.id = 9; s.kind = "release-setup"; s.label = "Release setup: app"
        XCTAssertEqual(Releases.setupSession([s], project: "app"), 9)
        XCTAssertNil(Releases.setupSession([s], project: "other"))
    }

    func testTheNightlyTriggerBodyIsARegistrationChange() throws {
        let t = ReleaseSettings.Triggers(train: "app", at: "02:30", whenDrained: true, settle: "15m", minGap: "")
        XCTAssertTrue(ReleaseSettings.canSave(t))
        XCTAssertFalse(ReleaseSettings.canSave(ReleaseSettings.Triggers()))
        let preview = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(ReleaseSettings.body(t, preview: true).utf8)) as? [String: Any])
        XCTAssertEqual(preview["preview"] as? Bool, true)
        XCTAssertNil(preview["confirm"])
        let set = try XCTUnwrap(preview["set"] as? [String: Any])
        XCTAssertEqual(set["schedule.release-app.kind"] as? String, "release")
        XCTAssertEqual(set["schedule.release-app.at"] as? String, "02:30")
        XCTAssertEqual(set["schedule.release-app.when_drained"] as? Bool, true)
        XCTAssertEqual(set["schedule.release-app.settle"] as? String, "15m")
        XCTAssertTrue(set["schedule.release-app.min_gap"] is NSNull)
        let save = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(ReleaseSettings.body(t, preview: false).utf8)) as? [String: Any])
        XCTAssertEqual(save["confirm"] as? Bool, true)
        XCTAssertEqual(ReleaseSettings.diff(json: "{\"result\":\"preview\",\"diff\":\"+at\"}"), "+at")
    }

    func testCountsAndPublishedLine() throws {
        let t = Releases.trains(try Self.view("idle-train"))[0]
        XCTAssertEqual(Releases.countKinds(t.counts).map(\.n), [2, 1, 2, 1])
        XCTAssertEqual(Releases.draftsText(t), "2 drafts")
        XCTAssertEqual(Releases.nextText(t), "next 1.0.2 (b4)")
        var none = t; none.clearLastPublic()
        XCTAssertTrue(Releases.sidebarLine(project: "app", train: none).contains("no public release"))
    }

    func testSidebarEntriesCarryTheBlock() throws {
        let m = MonitorModel()
        XCTAssertFalse(m.sidebarEntries.contains { if case .releasesRow = $0 { return true } else { return false } })
        m.project = "app"
        m.apply(try Self.golden("idle-train"))
        let rows = m.sidebarEntries.compactMap { e -> String? in if case .releasesRow(let p, _, _) = e { return Releases.sidebarId(p) } else { return nil } }
        XCTAssertEqual(rows, ["sidebar:releases:app"])
    }

    func testApplyKeepsOnlyTheCurrentProject() throws {
        let m = MonitorModel()
        m.project = "other"
        m.apply(try Self.golden("idle-train"))
        XCTAssertNil(m.releases)
        m.project = "app"
        m.apply(try Self.golden("idle-train"))
        XCTAssertNotNil(m.releases)
    }

    /// The sidebar's Releases row is the way onto the Releases page, so the monitor asks for the
    /// selected project's releases from every page, not only from the Releases page.
    func testReleasesAreAskedForFromEveryPage() {
        let m = MonitorModel()
        XCTAssertTrue(m.project.isEmpty)
        XCTAssertTrue(MonitorConnection.subscribe(for: m).views.contains(.releases), "all projects: no selection needed")
        for p in [Page.home, .landing, .pipeline, .releases] {
            m.go(p)
            let views = MonitorConnection.subscribe(for: m).views
            XCTAssertEqual(views.filter { $0 == .releases }.count, 1, "\(p)")
        }
    }

    func testReleasesAddressRoundTrips() {
        XCTAssertEqual(Page.releases.url.absoluteString, "mason://releases")
        XCTAssertEqual(Page.from(url: Page.releases.url), .releases)
    }

    func testNotSetUpProjectShowsDownloadsOnlyWithARepo() {
        var v = Mason_V1_ReleasesView()
        v.project = "app"; v.setup = .setupNone
        XCTAssertNil(ReleaseDownloads.line(Releases.trains(v)[0]))
        v.downloads = .with { $0.total = 7; $0.last7D = 2; $0.last30D = 5 }
        let t = Releases.trains(v)[0]
        XCTAssertEqual(ReleaseDownloads.line(t), "7 downloads · 2 last 7 days · 5 last 30 days")
        XCTAssertTrue(ReleaseDownloads.downloadsOpenEnabled)
    }

    private func pv(_ project: String, _ setup: Mason_V1_SetupState) -> Mason_V1_ReleasesView {
        .with {
            $0.project = project; $0.setup = setup
            if setup == .setupConfigured { $0.trains = [.with { $0.name = project; $0.setup = .setupConfigured }] }
        }
    }

    private func all(_ ps: [Mason_V1_ReleasesView]) -> Mason_V1_ReleasesView { .with { $0.projects = ps } }

    func testAllProjectsCardsAndTheNotSetUpCard() {
        let v = all([pv("a", .setupConfigured), pv("b", .setupNone), pv("c", .setupSettingUp), pv("d", .setupConfigured)])
        let views = Releases.projectViews(v, selected: "")
        XCTAssertEqual(Releases.cards(views).map(\.project), ["a", "d"])
        XCTAssertEqual(Releases.unconfigured(views).map(\.project), ["b", "c"])
        XCTAssertEqual(Releases.unconfigured(views).map(\.train.setup), [.setupNone, .setupSettingUp])
    }

    func testSelectedProjectNarrowsThePage() {
        let v = all([pv("a", .setupConfigured), pv("b", .setupNone)])
        XCTAssertEqual(Releases.cards(Releases.projectViews(v, selected: "a")).map(\.project), ["a"])
        XCTAssertTrue(Releases.unconfigured(Releases.projectViews(v, selected: "a")).isEmpty)
        XCTAssertEqual(Releases.unconfigured(Releases.projectViews(v, selected: "b")).map(\.project), ["b"])
        // A single-project view (no entries) is its own entry.
        XCTAssertEqual(Releases.cards(Releases.projectViews(pv("a", .setupConfigured), selected: "a")).map(\.project), ["a"])
    }

    func testNoneConfiguredAndAllConfigured() {
        let none = Releases.projectViews(all([pv("a", .setupNone), pv("b", .setupNone)]), selected: "")
        XCTAssertTrue(Releases.cards(none).isEmpty)
        XCTAssertEqual(Releases.unconfigured(none).count, 2)
        let done = Releases.projectViews(all([pv("a", .setupConfigured), pv("b", .setupConfigured)]), selected: "")
        XCTAssertEqual(Releases.cards(done).count, 2)
        XCTAssertTrue(Releases.unconfigured(done).isEmpty, "no final card")
        XCTAssertTrue(Releases.projectViews(nil, selected: "").isEmpty)
    }

    func testSidebarRowsListConfiguredProjectsWithNoSelection() {
        let m = MonitorModel()
        m.releases = all([pv("a", .setupConfigured), pv("b", .setupNone)])
        let ids = m.sidebarEntries.compactMap { e -> String? in if case .releasesRow(let p, _, _) = e { return p } else { return nil } }
        XCTAssertEqual(ids, ["a"])
    }

    func testSetupButtonAsksForItsOwnProject() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.project = "other"
        XCTAssertTrue(m.openReleaseSetup(project: "b"))
        XCTAssertEqual(m.releaseSetupAsk, "b")
        m.confirmReleaseSetup(true)
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(sent[0].release.action, "setup-start")
        XCTAssertEqual(sent[0].release.project, "b")
        XCTAssertEqual(Releases.setupButtonId("b"), "releases-setup-button:b")
        XCTAssertEqual(Releases.unconfiguredCardId, "releases-unconfigured")
    }
}
