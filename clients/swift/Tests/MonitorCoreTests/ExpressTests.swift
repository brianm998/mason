// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// #2820: the Express dialog model: Check all, what Confirm sends, outcome text, the pause screen.
@MainActor
final class ExpressTests: XCTestCase {
    final class Sent: @unchecked Sendable { var commands: [Mason_V1_Command] = [] }

    private func item(_ n: UInt64, batch: UInt64 = 0, ci: String = "") -> Mason_V1_TaskLanding {
        var i = Mason_V1_TaskLanding()
        i.task = n; i.key = "#\(n)"; i.title = "Task \(n)"; i.project = "mason"
        i.status = batch == 0 ? "queued" : "in_batch"; i.batch = batch; i.ciState = ci
        i.allowedActions = ["land_now"]
        return i
    }

    private func model(red: Bool = false, frozen: Bool = false, paused: Bool = false, offer: Bool = false) -> (MonitorModel, Sent) {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        let log = Sent()
        m.sender = { c in log.commands.append(c) }
        var b = Mason_V1_BatchLine()
        b.id = 7; b.running = true; b.tasks = [1, 2]; b.phase = red ? "red" : "running suites"
        b.allowedActions = ["land_now"]
        var c = Mason_V1_ProjectLanding()
        c.project = "mason"
        c.batches = [b]
        c.items = [item(1, batch: 7), item(2, batch: 7), item(3), item(4)]
        c.offerTestingPause = offer
        if frozen {
            var f = Mason_V1_FreezeLine(); f.project = "mason"; f.fixTask = 99
            c.freezes = [f]
        }
        if paused {
            var s = Mason_V1_TestingPauseState(); s.active = true; s.landed = 31; s.setSize = 84
            c.testingPause = s
        }
        var l = LandingView()
        l.cards = [c]
        m.landing = l
        return (m, log)
    }

    func testCheckAllSelectsEveryListedTask() {
        let (m, _) = model()
        var d = m.expressDialog(project: "mason")!
        XCTAssertEqual(d.batchRows.map(\.task), [1, 2])
        XCTAssertEqual(d.queuedRows.map(\.task), [3, 4])
        XCTAssertFalse(d.allChecked)
        d.setAll(true)
        XCTAssertEqual(d.checked, [1, 2, 3, 4])
        XCTAssertTrue(d.allChecked)
        d.setAll(false)
        XCTAssertTrue(d.checked.isEmpty)
        XCTAssertNotNil(d.blocker)
    }

    func testWholeBatchCheckedSendsOneLandNowBatch() {
        let (m, log) = model()
        m.askExpress(project: "mason")
        m.expressAsk?.setAll(true)
        m.expressAsk?.checked.remove(4)
        m.confirmExpress()
        XCTAssertEqual(log.commands.filter { $0.landNowBatch.batch == 7 }.count, 1)
        XCTAssertEqual(log.commands.filter { $0.landNow.task != 0 }.map(\.landNow.task), [3])
        XCTAssertNil(m.expressAsk)
    }

    func testPartOfTheBatchSendsOneLandNowPerTask() {
        let (m, log) = model()
        m.askExpress(project: "mason")
        m.expressAsk?.toggle(1)
        m.expressAsk?.toggle(4)
        m.confirmExpress()
        XCTAssertTrue(log.commands.filter { $0.landNowBatch.batch != 0 }.isEmpty)
        XCTAssertEqual(log.commands.filter { $0.landNow.task != 0 }.map(\.landNow.task), [1, 4])
    }

    func testNothingCheckedSendsNothing() {
        let (m, log) = model()
        m.askExpress(project: "mason")
        m.confirmExpress()
        XCTAssertTrue(log.commands.isEmpty)
    }

    func testOutcomeTextPerTask() {
        let (m, _) = model(frozen: true)
        XCTAssertEqual(m.expressDialog(project: "mason")!.rows[2].outcome, "develop is frozen: only the fix lands")
        let (r, _) = model(red: true)
        XCTAssertEqual(r.expressDialog(project: "mason")!.rows[0].outcome, "the batch is red: waits for the split")
        let (p, _) = model()
        XCTAssertTrue(p.expressDialog(project: "mason")!.rows[0].outcome.contains("lands alone"))
    }

    func testTaskPageOpensTheListWithOnlyThatTaskChecked() {
        let (m, log) = model()
        m.perform(.landNow, task: 3)
        XCTAssertEqual(m.expressAsk?.screen, .landNow)
        XCTAssertEqual(m.expressAsk?.checked, [3])
        XCTAssertTrue(log.commands.isEmpty)
        m.confirmExpress()
        XCTAssertEqual(log.commands.map(\.landNow.task), [3])
    }

    func testLandNowOnATestingTaskAsksAndConfirmSendsIt() {
        for landingPresent in [true, false] {
            let (m, log) = model()
            if !landingPresent { m.landing = nil }
            // Task 9 is in Testing: no landing card holds it.
            m.perform(.landNow, task: 9)
            XCTAssertEqual(m.landNowAsk, .task(9), "landing present: \(landingPresent)")
            XCTAssertNil(m.expressAsk)
            XCTAssertTrue(log.commands.isEmpty, "asks before sending")
            m.confirmLandNow()
            XCTAssertNil(m.landNowAsk)
            XCTAssertEqual(log.commands.map(\.landNow.task), [9])
        }
    }

    func testPausedCardShowsBannerStateAndOffersEnd() {
        let (m, _) = model(paused: true)
        let c = m.landingCard("mason")!
        XCTAssertEqual(m.expressLabel(c), "Resume testing")
        XCTAssertTrue(m.expressDialog(project: "mason")!.pauseActive)
        m.askExpress(project: "mason")
        m.expressChooseEndPause()
        XCTAssertEqual(m.resumeTestingAsk?.project, "mason")
        XCTAssertNil(m.expressAsk)
    }

    func testUnpausedCardSaysExpress() {
        let (m, _) = model()
        XCTAssertEqual(m.expressLabel(m.landingCard("mason")!), "Express")
    }

    func testAskResumeTestingOpensItsOwnDialogAndConfirmSendsOneDelete() {
        let (m, log) = model(paused: true)
        m.askResumeTesting(project: "mason")
        XCTAssertNil(m.expressAsk)
        let d = m.resumeTestingAsk!
        XCTAssertTrue(d.progress.contains("31 of 84 tasks landed"))
        XCTAssertEqual(d.consequences.count, 4)
        let all = d.consequences.joined(separator: " ")
        XCTAssertTrue(all.contains("not landed are tested normally"))
        XCTAssertTrue(all.contains("keep their owed test debts"))
        XCTAssertTrue(all.contains("full test of the project starts"))
        XCTAssertTrue(log.commands.isEmpty)
        m.confirmResumeTesting()
        XCTAssertNil(m.resumeTestingAsk)
        XCTAssertEqual(log.commands.count, 1)
        XCTAssertEqual(log.commands[0].raw.method, "DELETE")
        XCTAssertEqual(log.commands[0].raw.path, "/projects/mason/testing-pause")
    }

    func testKeepPausedSendsNothing() {
        let (m, log) = model(paused: true)
        m.askResumeTesting(project: "mason")
        m.cancelResumeTesting()
        XCTAssertNil(m.resumeTestingAsk)
        XCTAssertTrue(log.commands.isEmpty)
    }

    func testTestingPauseChoiceOpensThePauseDialog() {
        let (m, _) = model(offer: true)
        XCTAssertTrue(m.expressEmphasised(m.landingCard("mason")!))
        m.askExpress(project: "mason")
        m.expressChooseTestingPause()
        XCTAssertEqual(m.testingPauseAsk?.project, "mason")
        XCTAssertNil(m.expressAsk)
    }

    func testCardCarriesExactlyOneExpressButtonForOwners() {
        let (m, _) = model()
        XCTAssertEqual(m.landingCardActions(m.landingCard("mason")!), ["express"])
        m.isOwner = false
        XCTAssertTrue(m.landingCardActions(m.landingCard("mason")!).isEmpty)
    }
}
