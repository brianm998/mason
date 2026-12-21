// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

@MainActor
final class MonitorModelPriorityTests: XCTestCase {
    func testSetPriorityBuildsTheCommand() {
        let m = MonitorModel()
        m.isOwner = true
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.setPriority(42, "urgent")
        XCTAssertEqual(sent.count, 1)
        guard case .setTaskPriority(let s)? = sent.first?.body else { return XCTFail("not set_task_priority") }
        XCTAssertEqual(s.task, 42)
        XCTAssertEqual(s.priority, "urgent")
    }
}
