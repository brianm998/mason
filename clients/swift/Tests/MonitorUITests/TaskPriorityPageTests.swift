// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #3332: the detail page's Priority row, rendered offscreen (ImageRenderer).
@MainActor
final class TaskPriorityPageTests: XCTestCase {
    private func render(priority: String, canSet: Bool, owner: Bool) -> (MonitorModel, Bool) {
        let m = MonitorModel()
        m.isOwner = owner
        var d = TaskDetailView()
        d.row.id = 5; d.row.key = "#5"; d.row.title = "T"; d.row.project = "mason"; d.row.state = "queued"
        d.row.priority = priority
        d.canSetPriority = canSet
        let page = TaskDetailPage(model: m, id: 5).content(d).environment(\.theme, Theme(dark: false, scale: 1))
        let r = ImageRenderer(content: page.frame(width: 600, height: 400))
        r.scale = 1
        return (m, r.cgImage != nil)
    }

    private func menu(priority: String, canSet: Bool, owner: Bool) -> Bool {
        TaskPriorityRow.isMenu(level: priority, canSet: canSet, canAct: owner)
    }

    func testMenuWhileTheDaemonAccepts() {
        let (_, ok) = render(priority: "high", canSet: true, owner: true)
        XCTAssertTrue(ok)
        XCTAssertTrue(menu(priority: "high", canSet: true, owner: true))
    }

    func testPlainTextWhenCannotSet() {
        XCTAssertTrue(render(priority: "normal", canSet: false, owner: true).1)
        XCTAssertTrue(render(priority: "normal", canSet: true, owner: false).1)
        XCTAssertFalse(menu(priority: "normal", canSet: false, owner: true))
        XCTAssertFalse(menu(priority: "normal", canSet: true, owner: false))
    }

    func testNoRowWithoutAPriority() {
        XCTAssertTrue(render(priority: "", canSet: true, owner: true).1)
        XCTAssertFalse(menu(priority: "", canSet: true, owner: true))
        XCTAssertFalse(TaskPriorityRow.shows(level: ""))
    }
}
