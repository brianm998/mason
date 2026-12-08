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

    func testGearPerSetupState() throws {
        XCTAssertTrue(Releases.gear(.setupConfigured).enabled)
        XCTAssertEqual(Releases.gear(.setupNone).label, "Not set up")
        XCTAssertFalse(Releases.gear(.setupNone).enabled)
        XCTAssertEqual(Releases.gear(.setupSettingUp).label, "Setting up")
        XCTAssertFalse(Releases.gear(.setupSettingUp).enabled)
        let u = try Self.view("unconfigured")
        let t = Releases.trains(u)
        XCTAssertEqual(t.count, 1)
        XCTAssertEqual(Releases.gear(t[0].setup).label, "Not set up")
        XCTAssertEqual(Releases.sidebarLine(project: u.project, train: t[0]), "app · not set up")
        XCTAssertEqual(Releases.statusDot(t[0]), .unconfigured)
    }

    func testGearOpensTheReleaseSettingsSheetOnlyWhenConfigured() {
        let m = MonitorModel()
        XCTAssertFalse(m.openReleaseSetup(.setupNone))
        XCTAssertEqual(m.page, .home)
        XCTAssertFalse(m.releaseSettingsOpen)
        XCTAssertTrue(m.openReleaseSetup(.setupConfigured))
        XCTAssertTrue(m.releaseSettingsOpen)
        XCTAssertEqual(m.page, .home, "the sheet opens, not the Pipeline page")
    }

    func testTheSheetLinksToTheReleaseTab() {
        let m = MonitorModel()
        m.openReleaseSetup(.setupConfigured)
        m.openReleaseTab()
        XCTAssertFalse(m.releaseSettingsOpen)
        XCTAssertEqual(m.editorTabRequest, "Release")
        XCTAssertEqual(m.page, .pipeline)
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
        XCTAssertTrue(m.sidebarEntries.contains { if case .releasesHint = $0 { return true } else { return false } })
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

    func testReleasesAddressRoundTrips() {
        XCTAssertEqual(Page.releases.url.absoluteString, "mason://releases")
        XCTAssertEqual(Page.from(url: Page.releases.url), .releases)
    }
}
