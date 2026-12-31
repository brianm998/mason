// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #522: a click is recorded before the command is written, and settled by the answer and then
/// by a view in which the task changed. No test waits for a clock.
@MainActor
final class PendingCommandTests: XCTestCase {
    private func row(_ id: UInt64, state: String, actions: [String]) -> TaskRow {
        var r = TaskRow()
        r.id = id
        r.key = "#\(id)"
        r.title = "t"
        r.state = state
        r.allowedActions = actions
        return r
    }

    private func sidebar(_ rows: [TaskRow]) -> Mason_V1_ServerMessage {
        var s = SidebarSection()
        s.state = rows.first?.state ?? ""
        s.rows = rows
        var sb = SidebarView()
        sb.sections = [s]
        var v = Mason_V1_View()
        v.body = .sidebar(sb)
        var u = Mason_V1_ViewUpdate()
        u.view = v
        var m = Mason_V1_ServerMessage()
        m.view = u
        return m
    }

    private func result(_ id: String, ok: Bool, error: String = "") -> Mason_V1_ServerMessage {
        var r = Mason_V1_CommandResult()
        r.id = id
        r.ok = ok
        r.error = error
        var m = Mason_V1_ServerMessage()
        m.result = r
        return m
    }

    /// The model, and the commands its fake sender received. The sender asserts that the pending
    /// entry and its label exist before the command leaves.
    private final class Sent { var commands: [Mason_V1_Command] = [] }

    private func fixture() -> (MonitorModel, Sent) {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        m.apply(sidebar([row(7, state: "proposed", actions: ["approve", "reject"])]))
        let sent = Sent()
        m.sender = { c in
            MainActor.assumeIsolated {
                XCTAssertEqual(m.pending[c.id]?.task, 7)
                XCTAssertEqual(m.pendingLabel(task: 7, action: "approve"), "Approving…")
                XCTAssertTrue(m.isBusy(task: 7))
            }
            sent.commands.append(c)
        }
        return (m, sent)
    }

    func testApproveIsPendingBeforeTheSenderIsCalled() {
        let (m, sent) = fixture()
        m.approve(7)
        XCTAssertEqual(sent.commands.count, 1)
        XCTAssertTrue(sent.commands[0].id.hasPrefix("act:approve:7:"))
    }

    func testASecondClickWhilePendingSendsNothing() {
        let (m, sent) = fixture()
        m.approve(7)
        m.approve(7)
        m.reject(7)
        XCTAssertEqual(sent.commands.count, 1)
    }

    func testAFailureClearsTheEntryAndShowsTheErrorOnThatTask() {
        let (m, sent) = fixture()
        m.approve(7)
        m.apply(result(sent.commands[0].id, ok: false, error: "owner only"))
        XCTAssertTrue(m.pending.isEmpty)
        XCTAssertEqual(m.actionError(task: 7), "owner only")
        XCTAssertNil(m.actionError(task: 8))
        XCTAssertFalse(m.isBusy(task: 7))
    }

    func testASuccessChangesTheLabelAndKeepsTheControlsDisabledUntilTheTaskChanges() {
        let (m, sent) = fixture()
        m.approve(7)
        m.apply(result(sent.commands[0].id, ok: true))
        XCTAssertEqual(m.pendingLabel(task: 7, action: "approve"), "Approved, waiting for the pipeline…")
        XCTAssertTrue(m.isBusy(task: 7))
        m.apply(sidebar([row(7, state: "proposed", actions: ["approve", "reject"])]))
        XCTAssertTrue(m.isBusy(task: 7), "the same state and actions: still waiting")
        m.apply(sidebar([row(7, state: "queued", actions: ["cancel"])]))
        XCTAssertTrue(m.pending.isEmpty)
        XCTAssertFalse(m.isBusy(task: 7))
    }

    func testAViewThatChangedBeforeTheResultEndsItAtOnce() {
        let (m, sent) = fixture()
        m.approve(7)
        m.apply(sidebar([row(7, state: "queued", actions: ["cancel"])]))
        m.apply(result(sent.commands[0].id, ok: true))
        XCTAssertTrue(m.pending.isEmpty)
    }

    func testAnAcceptedEntryEndsAfterThreeViewsWithoutAChange() {
        let (m, sent) = fixture()
        m.approve(7)
        m.apply(result(sent.commands[0].id, ok: true))
        for _ in 0..<(PendingCommand.viewsToWait - 1) {
            m.apply(sidebar([row(7, state: "proposed", actions: ["approve", "reject"])]))
            XCTAssertTrue(m.isBusy(task: 7))
        }
        m.apply(sidebar([row(7, state: "proposed", actions: ["approve", "reject"])]))
        XCTAssertFalse(m.isBusy(task: 7), "the action is offered again")
    }

    func testDisconnectMarksNotSentAndWelcomeClears() {
        let (m, _) = fixture()
        m.approve(7)
        m.disconnected()
        XCTAssertEqual(m.pendingLabel(task: 7, action: "approve"), "Not sent: reconnecting")
        var w = Mason_V1_Welcome()
        w.resume = .upToDate
        var msg = Mason_V1_ServerMessage()
        msg.welcome = w
        m.apply(msg)
        XCTAssertTrue(m.pending.isEmpty)
    }

    func testReadOnlyRecordsNothing() {
        let (m, sent) = fixture()
        m.readOnlyReason = "old protocol"
        m.approve(7)
        XCTAssertTrue(sent.commands.isEmpty)
        XCTAssertTrue(m.pending.isEmpty)
    }

    // MARK: Skip testing (task #1971)

    private func skipFixture() -> (MonitorModel, Sent) {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        m.apply(sidebar([10, 11, 12].map { row($0, state: "testing", actions: ["skip_test"]) }))
        let sent = Sent()
        m.sender = { sent.commands.append($0) }
        return (m, sent)
    }

    func testSkipTestIsPendingAcceptedThenClear() {
        let (m, sent) = skipFixture()
        m.skipTest(10, step: "")
        XCTAssertEqual(m.pendingLabel(task: 10, action: "skip_test"), "Skipping…")
        XCTAssertTrue(m.isBusy(task: 10))
        m.apply(result(sent.commands[0].id, ok: true))
        XCTAssertEqual(m.pendingLabel(task: 10, action: "skip_test"), "Skipped, waiting for the pipeline…")
        m.apply(sidebar([row(10, state: "testing", actions: []), row(11, state: "testing", actions: ["skip_test"])]))
        XCTAssertNil(m.pendingLabel(task: 10, action: "skip_test"))
        XCTAssertFalse(m.isBusy(task: 10))
    }

    func testSkipRefusalClearsAndSetsTheActionError() {
        let (m, sent) = skipFixture()
        m.skipTest(10, step: "")
        m.apply(result(sent.commands[0].id, ok: false, error: "no"))
        XCTAssertFalse(m.isBusy(task: 10))
        XCTAssertEqual(m.actionError(task: 10), "no")
    }

    func testSkipAllCountsDownAndNamesTheRefused() {
        let (m, sent) = skipFixture()
        let rows = m.sectionRows("testing")
        m.skipAllTests(rows)
        XCTAssertTrue(m.anySkipPending(rows))
        XCTAssertEqual(m.skipAllLabel(rows), "Skipping testing for 3 tasks…")
        XCTAssertNil(m.skipNotice)
        m.apply(result(sent.commands[0].id, ok: true))
        m.apply(result(sent.commands[1].id, ok: true))
        XCTAssertEqual(m.skipAllLabel(rows), "Skipped 2 of 3, waiting for the pipeline…")
        XCTAssertNil(m.skipNotice)
        m.apply(result(sent.commands[2].id, ok: false, error: "no"))
        XCTAssertEqual(m.skipNotice, "Skipped testing for 2 of 3; refused: #12")
    }

    // MARK: task #2516

    private func answering() -> (MonitorModel, Sent) {
        let (m, sent) = fixture()
        m.sender = { c in MainActor.assumeIsolated { sent.commands.append(c) } }
        return (m, sent)
    }

    func testARefusedAnswerReachesTheCard() {
        let (m, sent) = answering()
        m.answer(task: 7, "1", cardHash: "h")
        XCTAssertEqual(m.pending.values.first?.answerText, "1")
        m.apply(result(sent.commands[0].id, ok: false, error: "weekly cap"))
        XCTAssertEqual(m.cardRefusal(task: 7), "weekly cap")
        XCTAssertTrue(m.pending.isEmpty)
    }

    func testASecondClickWhilePendingSaysWhatItWaitsFor() {
        let (m, sent) = answering()
        m.answer(task: 7, "1", cardHash: "h")
        m.answer(task: 7, "2", cardHash: "h")
        XCTAssertEqual(sent.commands.count, 1)
        XCTAssertEqual(m.actionError(task: 7), "Still waiting for Sending answer… on this task")
    }

    func testALostResultTimesOutOnTheInjectedClockAndResends() {
        let (m, sent) = answering()
        m.answer(task: 7, "1", cardHash: "h")
        let t0 = m.pending.values.first!.sent
        m.pulse(now: t0.addingTimeInterval(29))
        XCTAssertFalse(m.pending.isEmpty)
        m.pulse(now: t0.addingTimeInterval(31))
        XCTAssertTrue(m.pending.isEmpty)
        XCTAssertEqual(m.cardRefusal(task: 7), "No answer from masond in 30 s; press again to resend")
        m.answer(task: 7, "1", cardHash: "h")
        // pulse also sends the announcer's claim, so count the answers only.
        XCTAssertEqual(sent.commands.filter { if case .answer? = $0.body { return true } else { return false } }.count, 2)
        XCTAssertNil(m.actionError(task: 7))
    }

    func testANotSentEntryIsNotExpired() {
        let (m, _) = answering()
        m.answer(task: 7, "1", cardHash: "h")
        let t0 = m.pending.values.first!.sent
        m.markPendingNotSent()
        m.pulse(now: t0.addingTimeInterval(60))
        XCTAssertEqual(m.pending.count, 1)
    }

    func testEveryDescribedActionHasAPlaceItsRefusalIsDrawn() {
        var bodies: [Mason_V1_Command] = []
        func add(_ f: (inout Mason_V1_Command) -> Void) { var c = Mason_V1_Command(); f(&c); bodies.append(c) }
        add { $0.cancel = .with { $0.task = 7 } }
        add { $0.retry = .with { $0.task = 7 } }
        add { $0.approve = .with { $0.task = 7 } }
        add { $0.approveHold = .with { $0.task = 7 } }
        add { $0.reject = .with { $0.task = 7 } }
        add { $0.exploreAnyway = .with { $0.task = 7 } }
        add { $0.answer = .with { $0.task = 7 } }
        add { $0.diagnose = .with { $0.task = 7 } }
        add { $0.skip = .with { $0.task = 7 } }
        add { $0.skip = .with { $0.task = 7; $0.allTests = true } }
        add { $0.landNow = .with { $0.task = 7 } }
        add { $0.landNowBatch = .with { $0.batch = 3 } }
        add { $0.force = .with { $0.task = 7 } }
        add { $0.unblock = .with { $0.task = 7 } }
        add { $0.block = .with { $0.task = 7 } }
        add { $0.revive = .with { $0.task = 7 } }
        add { $0.defer = .with { $0.task = 7 } }
        add { $0.undefer = .with { $0.task = 7 } }
        add { $0.setTaskPriority = .with { $0.task = 7; $0.priority = "urgent" } }
        add { $0.setPlacement = .with { $0.scope = "task"; $0.task = 7 } }
        for c in bodies {
            guard let (action, task) = PendingCommand.describe(c) else { return XCTFail("not described") }
            XCTAssertNotNil(PendingCommand.refusalShownAt(action: action), "\(action) has no refusal view")
            let (m, sent) = answering()
            m.send(c)
            guard let id = sent.commands.last?.id else { return XCTFail("\(action) not sent") }
            m.apply(result(id, ok: false, error: "refused \(action)"))
            let shown = m.actionError(task: task) ?? m.lastResult
            XCTAssertEqual(shown, "refused \(action)")
            if action == "answer" { XCTAssertEqual(m.cardRefusal(task: task), shown) }
        }
    }
}
