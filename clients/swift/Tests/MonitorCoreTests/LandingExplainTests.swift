// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// #2772: the words for red tests and suite runs on the batch page.
final class LandingExplainTests: XCTestCase {
    private func test(rerun: String = "", base: String = "") -> Mason_V1_RedTest {
        .with { $0.suite = "cargo"; $0.name = "t::a"; $0.rerun = rerun; $0.base = base }
    }

    func testChipsForEachVerdict() {
        XCTAssertEqual(LandingExplain.chips(test(rerun: "reproduced", base: "green")).map(\.text), ["real", "green at base"])
        XCTAssertEqual(LandingExplain.chips(test(rerun: "passed", base: "red")).map(\.text), ["flaky", "red at base: excused"])
        XCTAssertEqual(LandingExplain.chips(test(rerun: "not_rerun", base: "not_run")), [])
        XCTAssertEqual(LandingExplain.chips(test(base: "red_different")).map(\.text), ["red differently at base"])
        XCTAssertEqual(LandingExplain.chips(test(rerun: "reproduced")).first?.tone, "bad")
    }

    func testOutcomeSuspectsAndTitle() {
        var t = test()
        t.outcome = "parked"; t.parkedTasks = [2729]
        t.suspects = [.with { $0.task = 12; $0.reason = "same file" }, .with { $0.task = 13 }]
        XCTAssertEqual(LandingExplain.outcome(t), "parked #2729")
        XCTAssertEqual(LandingExplain.suspects(t), "#12 (same file), #13")
        XCTAssertEqual(LandingExplain.title(t), "cargo: t::a")
        t.outcome = "flaky"
        XCTAssertEqual(LandingExplain.outcome(t), "flaky")
    }

    func testAWarnedTestIsYellowAndSaysSo() {
        var t = test(rerun: "reproduced", base: "red_different")
        t.outcome = "warned"
        XCTAssertEqual(LandingExplain.chips(t).map(\.tone), ["warn", "warn"])
        XCTAssertEqual(LandingExplain.outcome(t), "warning only")
        var r = Mason_V1_BatchSuiteRun()
        r.suite = "cargo"; r.result = "warned"
        XCTAssertTrue(LandingExplain.isWarning(r))
        XCTAssertEqual(LandingExplain.suiteHead(r), "cargo (warning)")
    }

    func testReproducersAndOrder() {
        var t = test(rerun: "reproduced")
        t.reproducedBy = [.with { $0.split = 2; $0.reproduced = true }, .with { $0.split = 3; $0.reproduced = false }]
        XCTAssertEqual(LandingExplain.reproducers(t).map(\.text), ["split run 3"])
        var f = test(rerun: "passed"); f.name = "a"
        var r = test(rerun: "reproduced"); r.name = "z"
        XCTAssertEqual(LandingExplain.ordered([f, r]).map(\.name), ["z", "a"])
    }

    func testSuiteWordsAndBar() {
        let r: Mason_V1_BatchSuiteRun = .with {
            $0.suite = "cargo"; $0.round = "2"; $0.result = "red"
            $0.scope = "whole: .mason/mason.toml changed (#2729)"
            $0.placed = "on marmot: GitHub full (~13 min there, took 35)"
            $0.segments = [
                .with { $0.phase = "wait runner"; $0.durationMs = 60_000 },
                .with { $0.phase = "run"; $0.durationMs = 180_000 },
            ]
        }
        XCTAssertEqual(LandingExplain.suiteHead(r), "cargo (round 2, red)")
        XCTAssertEqual(LandingExplain.scope(r), "whole: .mason/mason.toml changed (#2729)")
        let s = LandingExplain.barShares(r)
        XCTAssertEqual(s.wait, 0.25, accuracy: 1e-9)
        XCTAssertEqual(s.run, 0.75, accuracy: 1e-9)
        XCTAssertEqual(LandingExplain.barText(r), "waited 1 min, ran 3 min")
        XCTAssertEqual(LandingExplain.barShares(Mason_V1_BatchSuiteRun()).run, 0)
        XCTAssertEqual(LandingExplain.barText(Mason_V1_BatchSuiteRun()), "")
    }
}
