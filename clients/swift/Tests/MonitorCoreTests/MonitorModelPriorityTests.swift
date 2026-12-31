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

    private func sidebar(priority: String) -> Mason_V1_ServerMessage {
        var r = TaskRow()
        r.id = 42
        r.state = "queued"
        r.priority = priority
        var s = SidebarSection()
        s.state = r.state
        s.rows = [r]
        var sb = SidebarView()
        sb.sections = [s]
        var v = Mason_V1_View()
        v.body = .sidebar(sb)
        var u = Mason_V1_ViewUpdate()
        u.view = v
        var m = Mason_V1_ServerMessage()
        m.view = u
        return m
    }

    private final class Sent { var commands: [Mason_V1_Command] = [] }

    /// An owner's model showing task 42 at normal priority, with urgent just chosen.
    private func chosenUrgent() -> (MonitorModel, String) {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        m.apply(sidebar(priority: "normal"))
        let sent = Sent()
        m.sender = { c in MainActor.assumeIsolated { sent.commands.append(c) } }
        m.setPriority(42, "urgent")
        return (m, sent.commands.last?.id ?? "")
    }

    private func result(_ id: String, ok: Bool, error: String = "") -> Mason_V1_ServerMessage {
        var r = Mason_V1_CommandResult()
        r.id = id
        r.ok = ok
        r.error = error
        var m = Mason_V1_ServerMessage()
        m.result = r
        return m
    }

    func testAPriorityChangeIsPendingUntilTheNewPriorityArrives() {
        let (m, id) = chosenUrgent()
        XCTAssertEqual(m.pendingLabel(task: 42, action: "set_priority"), "Changing priority…")
        m.apply(result(id, ok: true))
        XCTAssertEqual(m.pendingLabel(task: 42, action: "set_priority"), "Priority changed, waiting for the pipeline…")
        m.apply(sidebar(priority: "normal"))
        XCTAssertNotNil(m.pendingCommand(task: 42, action: "set_priority"), "the priority has not changed yet")
        m.apply(sidebar(priority: "urgent"))
        XCTAssertNil(m.pendingCommand(task: 42, action: "set_priority"))
        XCTAssertNil(m.actionError(task: 42))
    }

    func testARefusedPriorityChangeSaysWhy() {
        let (m, id) = chosenUrgent()
        m.apply(result(id, ok: false, error: "task #42 is over; its priority cannot change"))
        XCTAssertEqual(m.actionErrors[42], "task #42 is over; its priority cannot change")
        XCTAssertNil(m.pendingCommand(task: 42, action: "set_priority"))
    }
}
