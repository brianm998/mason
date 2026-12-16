// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// #2815: the testing pause dialog model, its request, and the banner text.
@MainActor
final class TestingPauseTests: XCTestCase {
    private func options() -> Mason_V1_TestingPauseOptionsView {
        var v = Mason_V1_TestingPauseOptionsView()
        v.project = "mason"
        v.maxHours = 24
        func opt(_ k: String, _ n: UInt32, _ imp: [(UInt64, String)]) -> Mason_V1_TestingPauseOption {
            var o = Mason_V1_TestingPauseOption()
            o.setKind = k; o.taskCount = n
            o.important = imp.map { t in
                var i = Mason_V1_ImportantTask()
                i.task = t.0; i.key = "#\(t.0)"; i.title = "Fix \(t.0)"; i.why = t.1
                return i
            }
            return o
        }
        v.options = [
            opt("waiting", 31, [(7, "urgent"), (9, "fixes a red at the base")]),
            opt("waiting_and_testing", 84, [(7, "urgent")]),
            opt("until_empty", 31, []),
        ]
        return v
    }

    private var utc: Calendar { var c = Calendar(identifier: .gregorian); c.timeZone = TimeZone(identifier: "UTC")!; return c }

    func testDialogDefaultsAndCounts() {
        var d = TestingPauseDialog(project: "mason")
        XCTAssertEqual(d.title, "Pause testing for mason while its queue lands?")
        XCTAssertEqual(d.scope, "landing")
        XCTAssertEqual(d.setKind, "waiting")
        XCTAssertEqual(d.batchSize, 32)
        XCTAssertEqual(d.hours, 24)
        XCTAssertEqual(d.summary("waiting"), "loading…")
        XCTAssertNotNil(d.blocker)
        d.options = options()
        XCTAssertEqual(d.summary("waiting"), "31 tasks, 2 important")
        XCTAssertEqual(d.summary("until_empty"), "31 tasks")
        XCTAssertEqual(d.count("waiting_and_testing"), 84)
        XCTAssertEqual(d.importantLines("waiting"), ["#7 Fix 7 (urgent)", "#9 Fix 9 (fixes a red at the base)"])
        XCTAssertNil(d.blocker)
        XCTAssertTrue(d.cost.contains("lint and build"))
    }

    func testRequestBodyForEachOptionSet() throws {
        var d = TestingPauseDialog(project: "mason")
        for scope in ["landing", "all"] {
            for set in ["waiting", "waiting_and_testing", "until_empty"] {
                d.scope = scope; d.setKind = set; d.batchSize = 16; d.hours = 8
                let obj = try JSONSerialization.jsonObject(with: Data(d.requestJSON.utf8)) as! [String: Any]
                XCTAssertEqual(obj["scope"] as? String, scope)
                XCTAssertEqual(obj["set"] as? String, set)
                XCTAssertEqual(obj["batch_size"] as? Int, 16)
                XCTAssertEqual(obj["hours"] as? Int, 8)
            }
        }
    }

    func testHourChoicesStayUnderTheDaemonsLimit() {
        var d = TestingPauseDialog(project: "mason")
        var o = options(); o.maxHours = 4
        d.options = o
        XCTAssertEqual(d.hourChoices, [1, 2, 4])
    }

    func testBannerTextFromState() {
        var s = Mason_V1_TestingPauseState()
        s.active = true; s.scope = "landing"; s.setSize = 84; s.landed = 31
        s.startedAt = 1_800_000_000_000 // 2027-01-15 08:00 UTC
        s.expiresAt = s.startedAt + 24 * 3_600_000
        let now = Date(timeIntervalSince1970: 1_800_000_000 + 3600)
        XCTAssertEqual(
            TestingPauseText.banner(s, now: now, calendar: utc),
            "Testing paused: 31 of 84 landed, lint and build only, since 08:00, ends by 08:00 tomorrow")
        s.scope = "all"
        XCTAssertTrue(TestingPauseText.banner(s, now: now, calendar: utc).contains("no tests"))
    }

    func testConfirmSendsTheRawRequestAndCancelSendsNothing() {
        let m = MonitorModel()
        m.connected = true; m.isOwner = true
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.askTestingPause(project: "mason")
        m.noteTestingPauseOptions(options())
        m.cancelTestingPause()
        XCTAssertTrue(sent.isEmpty)
        XCTAssertNil(m.testingPauseAsk)
        m.askTestingPause(project: "mason")
        m.noteTestingPauseOptions(options())
        m.confirmTestingPause()
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(sent[0].raw.method, "POST")
        XCTAssertEqual(sent[0].raw.path, "/projects/mason/testing-pause")
        m.askEndTestingPause(project: "mason")
        XCTAssertEqual(sent.count, 1)
        m.confirmEndTestingPause()
        XCTAssertEqual(sent[1].raw.method, "DELETE")
    }

    func testSubscriptionAsksForOptionsOnlyWhileTheDialogIsOpen() {
        let m = MonitorModel()
        XCTAssertFalse(MonitorConnection.subscribe(for: m).views.contains(.testingPauseOptions))
        m.askTestingPause(project: "mason")
        let s = MonitorConnection.subscribe(for: m)
        XCTAssertTrue(s.views.contains(.testingPauseOptions))
        XCTAssertEqual(s.projects, ["mason"])
    }
}
