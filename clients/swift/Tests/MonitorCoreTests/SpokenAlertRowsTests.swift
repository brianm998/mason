// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// #2985: whatever the announcer speaks or sounds also shows in the notification bar, with the
/// page it is about.
@MainActor
final class SpokenAlertRowsTests: XCTestCase {
    private func claim(_ announcements: String, live: String = "null") -> String {
        "{\"speaker\":true,\"live_alerts\":\(live),\"announcements\":[\(announcements)]}"
    }

    private func failed(_ n: Int) -> String {
        "{\"key\":\"alert:failed:\(n):1:initial:01\",\"kind\":\"failed\",\"sentence\":\"Task \(n) failed.\",\"title\":\"Task \(n) failed.\",\"target\":\"mason://task/\(n)\",\"alert\":\"failed:\(n)\",\"speech\":true,\"sound\":false}"
    }

    private func model() -> MonitorModel {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        m.header = HeaderView()
        return m
    }

    func testSpokenAnnouncementAddsARowWithTarget() {
        let m = model()
        m.announcer.handle(claim: claim(failed(7)))
        let rows = m.notificationRows()
        XCTAssertEqual(rows.map(\.kind), [.spoken])
        XCTAssertEqual(rows[0].key, "spoken:alert:failed:7:1:initial:01")
        XCTAssertEqual(rows[0].text, "Task 7 failed.")
        XCTAssertEqual(rows[0].spokenTarget, "mason://task/7")
        XCTAssertTrue(rows[0].spoken)
    }

    func testSoundOnlyAnnouncementAlsoGetsARow() {
        let m = model()
        m.announcer.handle(claim: claim("{\"key\":\"k\",\"kind\":\"failed\",\"sentence\":\"Beep.\",\"speech\":false,\"sound\":true}"))
        XCTAssertEqual(m.notificationRows().count, 1)
        XCTAssertEqual(m.notificationRows()[0].spokenTarget, "mason://health")
    }

    func testSummaryRowListsItsParts() {
        let m = model()
        m.announcer.handle(claim: claim("{\"key\":\"summary:m:1\",\"kind\":\"failed\",\"sentence\":\"Two things failed.\",\"title\":\"Two things failed.\",\"target\":\"mason://health\",\"parts\":[{\"title\":\"Task 3 failed.\",\"target\":\"mason://task/3\"},{\"title\":\"Task 4 failed.\",\"target\":\"mason://task/4\"}],\"speech\":true,\"sound\":false}"))
        let row = m.notificationRows()[0]
        XCTAssertEqual(row.parts.map(\.target), ["mason://task/3", "mason://task/4"])
        XCTAssertEqual(row.parts.map(\.title), ["Task 3 failed.", "Task 4 failed."])
    }

    func testBannerForSameAlertIsMarkedNotDuplicated() {
        let m = model()
        var b = Mason_V1_Banner()
        b.kind = "failed"
        b.text = "Task 7 failed badly"
        b.target = "mason://task/7"
        var h = HeaderView()
        h.banners = [b]
        m.header = h
        m.announcer.handle(claim: claim(failed(7)))
        let rows = m.notificationRows()
        XCTAssertEqual(rows.count, 1)
        XCTAssertEqual(rows[0].kind, .banner)
        XCTAssertTrue(rows[0].spoken)
    }

    func testClearedAlertRemovesItsSpokenRow() {
        let m = model()
        m.announcer.handle(claim: claim(failed(7) + "," + failed(8)))
        XCTAssertEqual(m.notificationRows().count, 2)
        m.announcer.handle(claim: claim("", live: "[\"failed:8\"]"))
        XCTAssertEqual(m.notificationRows().map(\.spokenTarget), ["mason://task/8"])
    }
}
