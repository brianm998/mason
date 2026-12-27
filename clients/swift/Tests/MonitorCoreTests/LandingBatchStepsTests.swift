// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// #2988: the batch page's step rows. Times come from fixtures; the clock is a parameter.
final class LandingBatchStepsTests: XCTestCase {
    private let utc = TimeZone(identifier: "UTC")!
    // 2026-12-16 10:00:00 UTC
    private let t0: UInt64 = 1_797_415_200_000

    private func step(_ id: String, _ name: String, at: UInt64, took: UInt64, state: String = "done",
                      round: UInt32 = 1, outcome: String = "") -> Mason_V1_BatchStep {
        .with {
            $0.id = id; $0.name = name; $0.state = state; $0.enteredMs = t0 + at
            $0.leftMs = state == "current" ? 0 : t0 + at + took; $0.round = round; $0.outcome = outcome
        }
    }

    func testStepsAreEarliestFirstWithStartAndDuration() {
        let steps = [
            step("suites", "suites", at: 120_000, took: 540_000),
            step("forming", "forming", at: 0, took: 30_000),
            step("merging", "merging", at: 30_000, took: 90_000),
        ]
        let rows = LandingBatchSteps.rows(steps, nowMs: t0 + 900_000, timeZone: utc)
        XCTAssertEqual(rows.map(\.label), ["forming", "merging", "suites"])
        XCTAssertEqual(rows.map(\.start), ["10:00:00", "10:00:30", "10:02:00"])
        XCTAssertEqual(rows.map(\.duration), ["30 s", "1 min", "9 min"])
        XCTAssertEqual(rows.map(\.outcome), ["done", "done", "passed"])
        XCTAssertEqual(rows.map(\.tone), ["good", "good", "good"])
    }

    func testOpenStepShowsRunningFor() {
        let steps = [
            step("suites", "suites", at: 0, took: 60_000, state: "failed"),
            step("fixing", "fixing (fix-forward)", at: 60_000, took: 0, state: "current"),
        ]
        let rows = LandingBatchSteps.rows(steps, nowMs: t0 + 160_000, timeZone: utc)
        XCTAssertEqual(rows[0].outcome, "red")
        XCTAssertEqual(rows[0].tone, "bad")
        XCTAssertEqual(rows[1].duration, "running for 1 min")
        XCTAssertEqual(rows[1].outcome, "running")
        XCTAssertTrue(rows[1].open)
        XCTAssertFalse(rows[0].open)
    }

    func testAWarnedStepIsYellowWithWords() {
        let rows = LandingBatchSteps.rows([step("suites", "done", at: 0, took: 5, outcome: "warned")], nowMs: t0 + 10)
        XCTAssertEqual(rows.map(\.outcome), ["passed with warnings"])
        XCTAssertEqual(rows.map(\.tone), ["warn"])
    }

    func testRoundsAreLabelledOnlyWhenMoreThanOne() {
        let one = [step("forming", "forming", at: 0, took: 1000), step("merging", "merging", at: 1000, took: 1000)]
        XCTAssertEqual(LandingBatchSteps.rows(one, nowMs: t0, timeZone: utc).map(\.round), [nil, nil])
        let two = one + [step("merging", "merging", at: 5000, took: 1000, round: 2)]
        XCTAssertEqual(LandingBatchSteps.rows(two, nowMs: t0, timeZone: utc).map(\.round), ["round 1", "round 1", "round 2"])
    }

    func testSkippedStepsAndEndingsAreHandled() {
        let steps = [
            step("lint", "lint", at: 0, took: 0, state: "skipped"),
            step("ended", "ended", at: 10_000, took: 0, outcome: "landed"),
        ]
        let rows = LandingBatchSteps.rows(steps, nowMs: t0, timeZone: utc)
        XCTAssertEqual(rows.map(\.label), ["ended"])
        XCTAssertEqual(rows[0].outcome, "landed")
        XCTAssertEqual(rows[0].tone, "good")
    }
}
