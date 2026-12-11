// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

final class ConnectionPillTests: XCTestCase {
    func testConnected() {
        XCTAssertEqual(ConnectionPill.from(connected: true, reconnecting: false, linkStatus: "Reached through m.local"), .connected)
    }

    func testReconnectingCountsAttempts() {
        XCTAssertEqual(ConnectionPill.from(connected: false, reconnecting: true, linkStatus: "Looking for x…", attempt: 3), .reconnecting(attempt: 3))
        XCTAssertEqual(ConnectionPill.from(connected: false, reconnecting: false, linkStatus: nil).label, "Reconnecting (attempt 1)")
    }

    func testUnreachableKeepsHostsTried() {
        let s = LinkStatus.unreachable(instance: "MASON on m", tried: ["a.local", "10.0.0.2"])
        let p = ConnectionPill.from(connected: false, reconnecting: true, linkStatus: s)
        XCTAssertEqual(p, .unreachable(detail: s))
        XCTAssertTrue(p.isUnreachable)
    }
}
