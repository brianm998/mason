// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest
@testable import MonitorCore

@MainActor
final class IntakeTests: XCTestCase {
    func imported(_ id: UInt64, issue: UInt64, project: String = "web", brief: Mason_V1_IntakeRefine? = nil) -> TaskRow {
        var r = TaskRow()
        r.id = id
        r.title = "Issue \(issue)"
        r.project = project
        r.state = "proposed"
        r.issue = issue
        if let brief { r.refine = brief }
        return r
    }

    func brief(_ verdict: String, marker: String = "") -> Mason_V1_IntakeRefine {
        var b = Mason_V1_IntakeRefine()
        b.verdict = verdict
        b.marker = marker
        b.summary = "sum \(verdict)"
        return b
    }

    func fixture() -> MonitorModel {
        let m = MonitorModel()
        var h = HeaderView()
        var c = Mason_V1_IntakeCandidate()
        c.project = "web"; c.number = 90; c.title = "Why?"; c.author = "stranger"; c.outsider = true
        h.candidates = [c]
        var p = Mason_V1_PendingIssue()
        p.project = "web"; p.number = 91; p.title = "Blocked one"; p.reason = "limit"
        h.pendingIssues = [p]
        m.header = h
        var s = SidebarSection()
        s.state = "proposed_imports"
        s.rows = [
            imported(1, issue: 10),
            imported(2, issue: 11, brief: brief("ready")),
            imported(3, issue: 12, brief: brief("needs_owner")),
            imported(4, issue: 13, brief: brief("split")),
            imported(5, issue: 14, brief: brief("", marker: "refining")),
            imported(6, issue: 9, project: "api", brief: brief("ready")),
        ]
        var sb = SidebarView()
        sb.sections = [s]
        m.sidebar = sb
        return m
    }

    func testGroupsAppearInTheSpecifiedOrderAndEmptyOnesAreHidden() {
        let g = fixture().intakeGroups()
        XCTAssertEqual(g.map(\.group), [.new, .proposed, .refining, .needsYou, .ready, .split, .blocked])
        XCTAssertFalse(g.map(\.group).contains(.waiting), "hidden until the daemon sends it")
    }

    func testReadyIsSortedByProjectThenIssueNumber() {
        let ready = fixture().intakeGroups().first { $0.group == .ready }!.entries
        XCTAssertEqual(ready.map { "\($0.project)#\($0.number)" }, ["api#9", "web#11"])
    }

    func testNeedsYouCountsAndRefiningDoesNotCountInTheTile() {
        let m = fixture()
        XCTAssertEqual(m.intakeNeedsYouCount, 1)
        XCTAssertEqual(m.intakeCount, 7, "eight entries, one of them refining")
    }

    func testButtonsFollowTheVerdict() {
        let es = fixture().intakeEntries()
        func buttons(_ g: IntakeGroup) -> [String] {
            MonitorModel.intakeButtons(es.first { $0.group == g }!, splitSupported: true)
        }
        XCTAssertEqual(buttons(.needsYou), ["Answer", "Ask reporter", "Approve anyway", "Dismiss"])
        XCTAssertEqual(buttons(.ready).first, "Approve")
        XCTAssertEqual(buttons(.split), ["Approve split", "Approve as one", "Reject"])
        XCTAssertEqual(MonitorModel.intakeButtons(es.first { $0.group == .split }!, splitSupported: false),
                       ["Approve as one", "Reject"])
    }

    func testAskReporterIsPrefilledWithTheQuestions() {
        var b = brief("needs_owner")
        b.questionsForReporter = ["which screen?", "which version?"]
        XCTAssertEqual(MonitorModel.askReporterText(b), "- which screen?\n- which version?")
    }
}
