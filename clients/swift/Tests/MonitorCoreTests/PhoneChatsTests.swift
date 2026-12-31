// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// #2316: the chat sheet's size per platform, and the history fetch that leaves the sheet shut.
@MainActor
final class PhoneChatsTests: XCTestCase {
    func testSheetFit() {
        let mac = ChatSheetFit.frame(for: .mac)
        XCTAssertEqual(mac.width, 600)
        XCTAssertEqual(mac.height, 520)
        let phone = ChatSheetFit.frame(for: .phone)
        XCTAssertNil(phone.width)
        XCTAssertNil(phone.height)
        // The sheet grows by what it lacks, up to the screen's room, and never shrinks.
        XCTAssertEqual(ChatSheetFit.grown(520, by: 60, room: 900), 580)
        XCTAssertEqual(ChatSheetFit.grown(520, by: 60, room: 550), 550)
        XCTAssertEqual(ChatSheetFit.grown(520, by: 60, room: 400), 520)
    }

    func testLoadHistoryDoesNotOpenTheSheet() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.loadSessionHistory()
        XCTAssertFalse(m.sessionHistoryOpen)
        XCTAssertEqual(sent.last?.id, "osession-history")
        XCTAssertEqual(sent.last?.raw.path, "/sessions?state=all")
        m.showSessionHistory()
        XCTAssertTrue(m.sessionHistoryOpen)
        XCTAssertEqual(sent.count, 2)
    }
}
