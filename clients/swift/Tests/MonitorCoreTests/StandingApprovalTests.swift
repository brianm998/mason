// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// #2497: Always allow, its confirmation and Settings > Approvals, as the model sees them. The
/// countdown takes the clock as an argument; nothing here reads the time.
@MainActor
final class StandingApprovalTests: XCTestCase {
    private func ownerModel() -> (MonitorModel, () -> [Mason_V1_Command]) {
        let model = MonitorModel()
        var sent: [Mason_V1_Command] = []
        model.sender = { sent.append($0) }
        var w = Mason_V1_ServerMessage()
        w.welcome = .with { $0.protocol = 2; $0.owner = true }
        model.apply(w)
        return (model, { sent })
    }

    private func hold(_ lines: [String], hash: String = "abc123") -> Mason_V1_Approval {
        var a = Mason_V1_Approval()
        a.kind = "hold"
        a.lines = lines
        a.diffHash = hash
        return a
    }

    func testEachDurationSendsItsHoursAndNullForUntilOff() {
        let want: [(StandingDuration, String)] = [
            (.hour1, "{\"hours\":1}"), (.hours4, "{\"hours\":4}"), (.hours8, "{\"hours\":8}"),
            (.hours24, "{\"hours\":24}"), (.week1, "{\"hours\":168}"), (.untilOff, "{\"hours\":null}"),
        ]
        XCTAssertEqual(StandingDuration.default, .hours4)
        for (d, body) in want {
            let (model, sent) = ownerModel()
            model.askStandingApproval("mason", duration: d)
            XCTAssertTrue(sent().isEmpty, "nothing is sent before the confirmation")
            model.confirmStandingApproval()
            XCTAssertEqual(sent().count, 1)
            XCTAssertEqual(sent().last?.raw.method, "POST")
            XCTAssertEqual(sent().last?.raw.path, "/projects/mason/standing-approval")
            XCTAssertEqual(sent().last?.raw.json, body)
            XCTAssertNil(model.standingAsk)
        }
    }

    func testCancelSendsNothing() {
        let (model, sent) = ownerModel()
        model.askStandingApproval("mason", duration: .week1)
        model.cancelStandingApproval()
        model.confirmStandingApproval()
        XCTAssertTrue(sent().isEmpty)
        XCTAssertNil(model.standingAsk)
    }

    func testTurnOffIsOneDeleteWithNoConfirmation() {
        let (model, sent) = ownerModel()
        model.clearStandingApproval("mason")
        XCTAssertEqual(sent().last?.raw.method, "DELETE")
        XCTAssertEqual(sent().last?.raw.path, "/projects/mason/standing-approval")
    }

    func testButtonIsHiddenForAWeakeningOrUnreadableWait() {
        let protected = hold(["touches crates/daemon/src/protect.rs (a gate file). Decide: approve only if this change is intended. Diff: git diff"])
        XCTAssertTrue(StandingRules.coverable(protected))
        let weak = hold(["touches crates/x.rs (a guard)", "removed assertion at crates/engine/tests/m.rs:3 (assert_eq)"])
        XCTAssertEqual(StandingRules.whyNot(weak), "a change that weakens a check always needs approval of that exact diff")
        let unreadable = hold(["its change could not be read (no such ref)"], hash: "unreadable")
        XCTAssertFalse(StandingRules.coverable(unreadable))
        var proposed = Mason_V1_Approval()
        proposed.kind = "proposed"
        XCTAssertFalse(StandingRules.coverable(proposed))
    }

    func testTheDialogNamesTheProjectTheDurationAndWhereToUndo() {
        let zone = TimeZone(identifier: "UTC")!
        // 2026-12-12 10:00 UTC, a Saturday.
        let now: UInt64 = 1_797_069_600_000
        let t = StandingAsk(project: "mason", duration: .hours4).confirmText(nowMs: now, zone: zone)
        XCTAssertTrue(t.hasPrefix("Stop asking about changes to MASON's own rules in mason for 4 hours?"), t)
        XCTAssertTrue(t.contains("will land without asking until Sat 14:00."), t)
        XCTAssertTrue(t.contains("Changes that weaken a check will still ask."), t)
        XCTAssertTrue(t.contains("Settings > Approvals"), t)
        let off = StandingAsk(project: "mason", duration: .untilOff).confirmText(nowMs: now, zone: zone)
        XCTAssertTrue(off.contains("until you turn it off"), off)
        XCTAssertTrue(off.contains("Settings > Approvals"), off)
    }

    func testTheCountdownUsesTheGivenClock() {
        let g = StandingApproval(project: "mason", by: "brian", at: 0, expiresAt: 10_000_000)
        XCTAssertEqual(g.remaining(nowMs: 10_000_000 - (2 * 3600 + 10 * 60) * 1000), "2h 10m left")
        XCTAssertEqual(g.remaining(nowMs: 10_000_000 - 90_000), "2m left")
        XCTAssertEqual(g.remaining(nowMs: 10_000_000), "ending now")
        XCTAssertEqual(g.notice(nowMs: 10_000_000 - (2 * 3600 + 10 * 60) * 1000),
                       "Standing approval on: mason, 2h 10m left")
        XCTAssertEqual(StandingApproval(project: "p", by: "b", at: 0, expiresAt: nil).remaining(nowMs: 5), "until turned off")
    }

    func testTheStateComesFromTheSelfView() {
        let (model, _) = ownerModel()
        var r = Mason_V1_CommandResult()
        r.id = "standing-list"
        r.ok = true
        r.json = #"{"standing_approvals":[{"project":"mason","on":true,"by":"brian","at":5,"expires_at":null}]}"#
        model.handle(result: r)
        XCTAssertEqual(model.standingApproval("mason")?.by, "brian")
        XCTAssertNil(model.standingApproval("mason")?.expiresAt)
        r.json = #"{"standing_approvals":[]}"#
        model.handle(result: r)
        XCTAssertTrue(model.standingApprovals.isEmpty)
    }

    func testARefusalIsShownAndTheSetAnswerReloads() {
        let (model, sent) = ownerModel()
        var r = Mason_V1_CommandResult()
        r.id = "standing-set"
        r.ok = false
        r.error = "not the owner"
        model.handle(result: r)
        XCTAssertEqual(model.standingNotice, "not the owner")
        r.ok = true
        model.handle(result: r)
        XCTAssertEqual(sent().last?.raw.path, "/self")
    }
}
