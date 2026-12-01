// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Decision 1447: no one-click Retry on a running step; the dialog's answer carries the
/// confirmation.
@MainActor
final class RestartTests: XCTestCase {
    private final class Sent { var commands: [Mason_V1_Command] = [] }

    private func fixture() -> (MonitorModel, Sent) {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        let sent = Sent()
        m.sender = { c in MainActor.assumeIsolated { sent.commands.append(c) } }
        return (m, sent)
    }

    func testARunningStepAsksBeforeAnythingIsSent() {
        let (m, sent) = fixture()
        m.pressRetry(7, state: "developing", seen: 3)
        XCTAssertTrue(sent.commands.isEmpty)
        XCTAssertEqual(m.restartAsk, RestartAsk(task: 7, state: "developing", seen: 3))
        XCTAssertTrue(m.restartAsk?.confirmText.contains("throws away") == true)
        m.confirmRestart()
        XCTAssertNil(m.restartAsk)
        XCTAssertEqual(sent.commands.map(\.retry.restart), [true])
        XCTAssertEqual(sent.commands.first?.retry.seen, 3)
    }

    func testCancellingSendsNothing() {
        let (m, sent) = fixture()
        m.pressRetry(7, state: "testing", seen: 3)
        m.cancelRestart()
        m.confirmRestart()
        XCTAssertTrue(sent.commands.isEmpty)
    }

    func testAFailedTaskIsRetriedAtOnce() {
        let (m, sent) = fixture()
        m.pressRetry(7, state: "failed", seen: 3)
        XCTAssertNil(m.restartAsk)
        XCTAssertEqual(sent.commands.map(\.retry.restart), [false])
    }
}
