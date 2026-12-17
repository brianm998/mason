// SPDX-License-Identifier: GPL-3.0-or-later
import XCTest
import MasonProtocol
@testable import MonitorCore

final class ProviderLastKnownTests: XCTestCase {
    func testLastKnownWindowShowsPercentResetAndAge() {
        var w = Mason_V1_UsageWindow()
        w.id = "five_hour"; w.label = "5-hour"; w.reported = true
        w.hasPercent_p = true; w.percent = 100
        w.hasReset_p = true; w.resetsAt = 2_000_000_000
        w.state = "blocked"; w.lastKnown = true; w.age = "last reading 2 h 0 m ago"
        var p = Mason_V1_ProviderStatus()
        p.windows = [w]
        let u = ProviderUsage(p, now: 1_999_990_000)
        XCTAssertEqual(u.windows.count, 1)
        XCTAssertTrue(u.windows[0].lastKnown)
        XCTAssertEqual(u.windows[0].percent, 100)
        XCTAssertTrue(u.windows[0].text.contains("100% used"))
        XCTAssertFalse(u.windows[0].reset.isEmpty)
        XCTAssertEqual(u.windows[0].age, "last reading 2 h 0 m ago")
    }
}
