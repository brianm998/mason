// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2218: the sidebar's task cards carry every piece a sidebar row showed.
@MainActor
final class SidebarCardContentTests: XCTestCase {
    private func fullRow() -> TaskRow {
        var r = TaskRow()
        r.id = 4321; r.key = "#4321"; r.title = "Make the sidebar rows cards"; r.project = "mason"
        r.state = "proposed"; r.inStateMs = 61_000; r.typical = "usually 5 to 8 min"
        r.display = "deep (Opus)"; r.runOnOverride = "marmot"; r.account = "main"; r.proposal = "agent · pipeline"
        r.issue = 12; r.issueURL = "https://example.com/12"; r.blockers = [3, 4]; r.allowedActions = ["approve"]
        return r
    }

    func testAFullRowKeepsEveryPieceOnTheCard() {
        let r = fullRow()
        let c = TaskCardContent(row: r, canAct: true)
        XCTAssertEqual([c.key, c.title, c.project], ["#4321", "Make the sidebar rows cards", "mason"])
        XCTAssertEqual(c.activity, QueueWait.line(r))
        XCTAssertEqual(c.runOn, "runs on marmot")
        XCTAssertEqual(c.account, "main")
        XCTAssertEqual(c.proposal, "agent · pipeline")
        XCTAssertEqual(c.typical, "usually 5 to 8 min")
        XCTAssertEqual(c.model, "deep (Opus)")
        XCTAssertEqual(c.issue, 12)
        XCTAssertTrue(c.canApprove)
        XCTAssertEqual(c.blockers.map(\.id), [3, 4])
        XCTAssertNotNil(c.timeText(now: 0))
    }

    func testTheCardColourFollowsTheRowsState() {
        XCTAssertEqual(TaskCardContent.status(forState: "developing"), "running")
        XCTAssertEqual(TaskCardContent.status(forState: "failed"), "problem")
        XCTAssertEqual(TaskCardContent.status(forState: "queued"), "waiting")
        XCTAssertEqual(TaskCardContent.status(forState: "landed"), "done")
    }
}
