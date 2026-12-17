// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// #2827: conflict badges, the difficult chip and the plan note, from fixture views. Pure.
final class ConflictPlanTests: XCTestCase {
    private func conflict(_ with: String, _ files: [String], _ kind: String, _ evidence: String = "") -> Mason_V1_ConflictInfo {
        var c = Mason_V1_ConflictInfo()
        c.with = with; c.files = files; c.kind = kind; c.evidence = evidence
        return c
    }

    func testPredictedConflictNamesTheTaskAndFile() {
        var i = Mason_V1_TaskLanding()
        i.conflicts = [conflict("#2751", ["landing.rs"], "predicted", "trial merge failed")]
        let b = ConflictPlan.badges(i)
        XCTAssertEqual(b.count, 1)
        XCTAssertEqual(b[0].text, "conflicts with #2751 (landing.rs)")
        XCTAssertTrue(b[0].detail.contains("trial merge failed"))
    }

    func testManyFilesAreCounted() {
        XCTAssertEqual(ConflictPlan.filesText(["a", "b", "c", "d"]), "a, b +2")
        XCTAssertEqual(ConflictPlan.filesText([]), "")
    }

    func testSemanticConflictShowsItsEvidence() {
        var i = Mason_V1_TaskLanding()
        i.conflicts = [conflict("#9", ["x.rs"], "semantic", "breaks literals of Task")]
        XCTAssertEqual(ConflictPlan.badges(i)[0].text, "breaks literals of Task")
        i.conflicts = [conflict("#9", [], "semantic")]
        XCTAssertEqual(ConflictPlan.badges(i)[0].text, "semantic conflict with #9")
    }

    func testResolvedAheadNamesTheCommit() {
        var i = Mason_V1_TaskLanding()
        i.conflicts = [conflict("base", ["a.rs"], "resolved")]
        XCTAssertEqual(ConflictPlan.badges(i)[0].text, "resolved ahead")
        i.resolvedAhead = "abc123"
        XCTAssertEqual(ConflictPlan.badges(i)[0].text, "resolved ahead (abc123)")
    }

    func testNoConflictsNoBadge() {
        XCTAssertTrue(ConflictPlan.badges(Mason_V1_TaskLanding()).isEmpty)
    }

    func testDifficultChipHasTheReason() {
        var i = Mason_V1_TaskLanding()
        XCTAssertNil(ConflictPlan.difficultChip(i))
        i.difficult = "conflicted in 3 of the last 4 batches"
        XCTAssertEqual(ConflictPlan.difficultChip(i), "difficult: conflicted in 3 of the last 4 batches")
    }

    func testBatchLineCarriesTheNoteAndHeldOutCount() {
        var b = Mason_V1_BatchLine()
        XCTAssertTrue(ConflictPlan.batchLines(b).isEmpty)
        b.planNote = "32 tasks with no conflict between them; 5 waiting: #2611 conflicts with #2751"
        b.heldOut = 5
        XCTAssertEqual(ConflictPlan.batchLines(b), ["5 held out", b.planNote])
        b.heldOut = 0
        XCTAssertEqual(ConflictPlan.batchLines(b), [b.planNote])
    }
}
