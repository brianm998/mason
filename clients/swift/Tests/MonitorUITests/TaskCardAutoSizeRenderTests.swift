// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2990: the Auto card grid drawn offscreen (ImageRenderer, nothing on screen).
@MainActor
final class TaskCardAutoSizeRenderTests: XCTestCase {
    func testAutoGridFillsTheGivenSpace() throws {
        let theme = Theme(dark: false, scale: 1)
        let m = MonitorModel(preferences: MemoryPreferences())
        let rows: [TaskRow] = (1...6).map { var r = TaskRow(); r.id = UInt64($0); r.key = "#\($0)"; r.title = "Task \($0)"; return r }
        let width: CGFloat = 900, height: CGFloat = 500
        // The size Auto picks holds the cards inside the space.
        let size = TaskCardGrid.autoSize(count: rows.count, width: width, height: height)
        XCTAssertGreaterThan(size, TaskCardGrid.sectionDefault)
        XCTAssertGreaterThanOrEqual(TaskCardGrid.columns(width: width, size: size) * TaskCardGrid.rows(height: height, size: size), rows.count)
        let grid = TaskCardGridView(rows: rows, model: m, view: "cards.section.queued", fallback: .m) { r, w, s in
            TaskCard(content: TaskCardContent(row: r, canAct: false, showAccount: false), size: s, width: w)
        }
        .frame(width: width, alignment: .topLeading).environment(\.theme, theme)
        let r = ImageRenderer(content: grid)
        r.scale = 1
        let img = try XCTUnwrap(r.cgImage)
        XCTAssertLessThanOrEqual(CGFloat(img.width), width)
        XCTAssertLessThanOrEqual(CGFloat(img.height), height)
    }
}
