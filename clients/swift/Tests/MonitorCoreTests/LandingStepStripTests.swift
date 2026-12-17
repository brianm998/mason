// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import XCTest

/// #2660: the step strip's model. Pure; nothing is drawn.
final class LandingStepStripTests: XCTestCase {
    private let t0: UInt64 = 1_797_415_200_000

    private func batch(severity: String = "ok", stuck: String = "") -> Mason_V1_BatchLine {
        .with {
            $0.id = 9; $0.running = true; $0.phase = "running suites"
            $0.phaseMs = 120_000; $0.typicalMs = 360_000
            $0.severity = severity; $0.stuckStep = stuck
            if severity != "ok" { $0.severityReason = "no progress in suites for 40 min" }
            $0.steps = [
                .with { $0.id = "forming"; $0.name = "forming"; $0.state = "done"; $0.enteredMs = t0; $0.leftMs = t0 + 1000; $0.round = 1 },
                .with { $0.id = "merging"; $0.name = "merging"; $0.state = "skipped" },
                .with { $0.id = "lint"; $0.name = "lint"; $0.state = "done"; $0.enteredMs = t0 + 1000; $0.leftMs = t0 + 2000; $0.round = 1 },
                .with { $0.id = "suites"; $0.name = "suites"; $0.state = "done"; $0.enteredMs = t0 + 2000; $0.leftMs = t0 + 3000; $0.round = 1 },
                .with { $0.id = "lint"; $0.name = "lint"; $0.state = "done"; $0.enteredMs = t0 + 3000; $0.leftMs = t0 + 4000; $0.round = 2 },
                .with { $0.id = "suites"; $0.name = "suites"; $0.state = "current"; $0.enteredMs = t0 + 4000; $0.round = 2 },
                .with { $0.id = "ci"; $0.name = "CI"; $0.state = "pending" },
            ]
            $0.currentStep = .with {
                $0.id = "suites"; $0.name = "suites"; $0.index = 4; $0.total = 5; $0.round = 2; $0.enteredMs = t0 + 4000
                $0.typicalMs = 360_000
                $0.progress = .with { $0.done = 2; $0.total = 5; $0.unit = "suite" }
                $0.detail = "cargo-workspace on GitHub"
            }
        }
    }

    func testChipsDoneCurrentPendingSkippedAndRound() throws {
        let m = try XCTUnwrap(LandingStepStrip.model(batch(), nowMs: t0 + 4000 + 14 * 60_000))
        XCTAssertEqual(m.chips.map(\.id), ["forming", "lint", "suites", "ci"])
        XCTAssertEqual(m.chips.map(\.state), [.done, .done, .current, .pending])
        XCTAssertEqual(m.chips.map(\.round), [nil, "round 2", "round 2", nil])
        XCTAssertEqual(m.narrowText, "step 4 of 5")
        XCTAssertEqual(m.progressText, "suite 2 of 5")
        XCTAssertEqual(try XCTUnwrap(m.progressFraction), 0.4, accuracy: 0.001)
        XCTAssertEqual(m.timeText, "In suites for 14 min (usually ~6 min)")
        XCTAssertTrue(m.lines.map(\.text).contains("cargo-workspace on GitHub"))
    }

    func testApproximateCountHasTilde() throws {
        var b = batch()
        b.currentStep.progress = .with { $0.done = 3; $0.total = 5; $0.unit = "split run"; $0.approximate = true }
        XCTAssertEqual(LandingStepStrip.model(b, nowMs: t0)?.progressText, "split run 3 of ~5")
    }

    func testWaitingIsNeutral() throws {
        var b = batch()
        b.currentStep.waiting = "a node"
        let m = try XCTUnwrap(LandingStepStrip.model(b, nowMs: t0 + 5000))
        let w = try XCTUnwrap(m.lines.first { $0.text == "waiting: a node" })
        XCTAssertEqual(w.style, .normal)
        XCTAssertEqual(m.style, .normal)
        XCTAssertFalse(m.chips.contains { $0.stuck })
    }

    func testStuckPaintsTheStepAndComesFirst() throws {
        var b = batch(severity: "stuck", stuck: "suites")
        b.currentStep.waiting = "a node"
        let m = try XCTUnwrap(LandingStepStrip.model(b, nowMs: t0 + 5000))
        XCTAssertEqual(m.style, .stuck)
        XCTAssertEqual(m.chips.filter(\.stuck).map(\.id), ["suites"])
        XCTAssertEqual(m.lines.first, StepStripLine(text: "no progress in suites for 40 min", style: .stuck))
    }

    func testWarnIsWarnStyleAndPaintsNoChip() throws {
        let m = try XCTUnwrap(LandingStepStrip.model(batch(severity: "warn"), nowMs: t0 + 5000))
        XCTAssertEqual(m.style, .warn)
        XCTAssertEqual(m.lines.first?.style, .warn)
        XCTAssertFalse(m.chips.contains { $0.stuck })
    }

    func testOldDaemonKeepsTodaysText() {
        var b = batch()
        b.steps = []; b.clearCurrentStep()
        XCTAssertNil(LandingStepStrip.model(b, nowMs: t0))
        XCTAssertEqual(LandingStepStrip.timingLine(b, nowMs: t0), "In this phase 2 min (usually ~6 min)")
    }

    func testTimingLineUsesTheStepWhenSent() {
        XCTAssertEqual(LandingStepStrip.timingLine(batch(), nowMs: t0 + 4000 + 60_000), "In suites for 1 min (usually ~6 min)")
    }

    func testStillVerifyingHasNoRoundForSplitRoundZero() {
        var b = Mason_V1_BatchLine()
        b.tasks = [1, 2, 3]; b.landed = [1]; b.splitRound = 0; b.phase = "running suites"
        XCTAssertEqual(LandingCards.splitBranches(b).last?.label, "Still verifying")
        b.splitRound = 2
        XCTAssertEqual(LandingCards.splitBranches(b).last?.label, "Still verifying (round 2)")
    }

    func testQueueItemShowsStepAndBehind() {
        var i = Mason_V1_TaskLanding()
        i.status = "queued"; i.position = 2; i.why = "behind batch #7"; i.stepName = "queued"
        XCTAssertEqual(LandingCards.extras(i), "queued #2, behind batch #7")
        i.stepName = "waiting for the batch ahead"
        XCTAssertEqual(LandingCards.extras(i), "waiting for the batch ahead · queued #2, behind batch #7")
    }
}
