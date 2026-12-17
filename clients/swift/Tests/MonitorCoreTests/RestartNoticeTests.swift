// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MasonProtocol
@testable import MonitorCore

/// A planned masond restart (task 2987). A fake clock drives every step: nothing sleeps.
@MainActor
final class RestartNoticeTests: XCTestCase {
    private func restarting(planned: Int64 = 30_000) -> Mason_V1_Restarting {
        var r = Mason_V1_Restarting()
        r.reason = "update"
        r.to = "0123456789abcdef"
        r.plannedDowntimeMs = planned
        return r
    }

    private func connected(_ m: MonitorModel) {
        m.connected = true
    }

    func testRestartingThenDropShowsCountdownNotDaemonDown() {
        let m = MonitorModel()
        connected(m)
        let t0 = Date()
        m.noteRestarting(restarting(), now: t0)
        m.disconnected(now: t0)
        m.pulse(now: t0.addingTimeInterval(10))
        XCTAssertFalse(m.daemonDown)
        XCTAssertEqual(m.restartBannerText(now: t0.addingTimeInterval(10)), "masond restarting (update to 0123456) — back in ~20 s")
        let rows = m.allNotificationRows()
        XCTAssertTrue(rows.contains { $0.uiID == "connection" && $0.text.contains("back in") })
        XCTAssertFalse(rows.contains { $0.uiID == "daemon-down" })
    }

    func testNoSpeechBeforeTheGraceEnds() {
        let m = MonitorModel()
        connected(m)
        let t0 = Date()
        m.noteRestarting(restarting(), now: t0)
        m.disconnected(now: t0)
        // Due at 30 s, grace 15 s: nothing until 45 s.
        m.pulse(now: t0.addingTimeInterval(44))
        XCTAssertFalse(m.announcer.daemonDown)
        XCTAssertTrue(m.announcer.queue.isEmpty)
        XCTAssertNil(m.announcer.speaking)
    }

    func testPastGraceShowsDidNotComeBack() {
        let m = MonitorModel()
        connected(m)
        let t0 = Date()
        m.noteRestarting(restarting(), now: t0)
        m.disconnected(now: t0)
        m.pulse(now: t0.addingTimeInterval(46))
        XCTAssertTrue(m.daemonDown)
        let rows = m.allNotificationRows()
        XCTAssertTrue(rows.contains { $0.uiID == "daemon-down" && $0.text.contains("masond did not come back after the update") })
    }

    func testReconnectToNewDaemonClearsRestarting() {
        let m = MonitorModel()
        connected(m)
        let t0 = Date()
        m.noteRestarting(restarting(), now: t0)
        m.disconnected(now: t0)
        XCTAssertNotNil(m.restarting)
        var msg = Mason_V1_ServerMessage()
        msg.welcome = Mason_V1_Welcome()
        m.apply(msg)
        XCTAssertNil(m.restarting)
        XCTAssertTrue(m.connected)
        // A later loss is an ordinary one again.
        m.disconnected(now: t0.addingTimeInterval(100))
        m.pulse(now: t0.addingTimeInterval(116))
        XCTAssertTrue(m.daemonDown)
    }
}
