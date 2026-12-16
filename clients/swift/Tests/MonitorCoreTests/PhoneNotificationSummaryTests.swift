// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// s2823: what the phone's one compact notification bar says.
@MainActor
final class PhoneNotificationSummaryTests: XCTestCase {
    private func model(_ texts: [String]) -> MonitorModel {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        var h = HeaderView()
        h.banners = texts.map { t in
            var b = Mason_V1_Banner()
            b.kind = "info"
            b.project = "p"
            b.text = t
            return b
        }
        m.header = h
        return m
    }

    func testNoRowsIsEmpty() {
        let s = model([]).phoneNotificationSummary()
        XCTAssertTrue(s.isEmpty)
        XCTAssertNil(s.title)
    }

    func testOneRowIsItsText() {
        let s = model(["Only one"]).phoneNotificationSummary()
        XCTAssertEqual(s.count, 1)
        XCTAssertEqual(s.title, "Only one")
        XCTAssertEqual(s.label, "Only one")
    }

    func testSeveralRowsAreACount() {
        let s = model(["a", "b", "c"]).phoneNotificationSummary()
        XCTAssertEqual(s.count, 3)
        XCTAssertNil(s.title)
        XCTAssertEqual(s.label, "3 notifications")
    }

    func testDismissedRowsAreNotCounted() {
        let m = model(["a", "b", "c"])
        m.dismissNotification(m.notificationRows()[0].key)
        XCTAssertEqual(m.phoneNotificationSummary().count, 2)
        m.dismissNotification(m.notificationRows()[0].key)
        XCTAssertEqual(m.phoneNotificationSummary().title, "c")
    }

    func testPendingIssueUsesItsTitle() {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        var h = HeaderView()
        var p = Mason_V1_PendingIssue()
        p.project = "web"; p.number = 91; p.title = "Blocked one"; p.reason = "limit"
        h.pendingIssues = [p]
        m.header = h
        let rows = m.notificationRows().filter { $0.kind == .pending }
        XCTAssertEqual(rows.count, 1)
        let s = m.phoneNotificationSummary()
        if m.notificationRows().count == 1 { XCTAssertEqual(s.title, "Blocked one") }
        XCTAssertFalse(s.label.isEmpty)
    }
}
