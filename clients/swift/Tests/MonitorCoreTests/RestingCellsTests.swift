// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2845: resting cells come from a by-task dictionary built once per sidebar assignment.
@MainActor
final class RestingCellsTests: XCTestCase {
    private func cell(_ name: String) -> ProgressCell {
        var c = ProgressCell(); c.label = name; return c
    }

    private func sidebar(_ rows: [(UInt64, [String])], extra: String = "") -> SidebarView {
        var v = SidebarView()
        var a = SidebarSection(), b = SidebarSection()
        for (i, r) in rows.enumerated() {
            var row = TaskRow(); row.id = r.0; row.title = extra + "t\(i)"; row.progress = r.1.map(cell)
            if i % 2 == 0 { a.rows.append(row) } else { b.rows.append(row) }
        }
        v.sections = [a, b]
        return v
    }

    func testCellsComeBackFromAnySectionAndUnknownIsEmpty() {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.sidebar = sidebar([(1, ["a"]), (2, ["b", "c"]), (3, [])])
        XCTAssertEqual(m.restingCells(task: 1).map(\.label), ["a"])
        XCTAssertEqual(m.restingCells(task: 2).map(\.label), ["b", "c"])
        XCTAssertEqual(m.restingCells(task: 3), [])
        XCTAssertEqual(m.restingCells(task: 99), [])
        m.sidebar = sidebar([(2, ["z"])])
        XCTAssertEqual(m.restingCells(task: 1), [])
        XCTAssertEqual(m.restingCells(task: 2).map(\.label), ["z"])
    }

    func testOneRebuildPerSidebarAssignmentNoneForLookups() {
        let m = MonitorModel(preferences: MemoryPreferences())
        let base = m.restingRebuilds
        m.sidebar = sidebar([(1, ["a"])])
        XCTAssertEqual(m.restingRebuilds, base + 1)
        for _ in 0..<50 { _ = m.restingCells(task: 1) }
        XCTAssertEqual(m.restingRebuilds, base + 1)
        m.sidebar = sidebar([(1, ["a"])])
        XCTAssertEqual(m.restingRebuilds, base + 2)
    }

    func testAPushThatChangesAnotherRowLeavesTheCardValueEqual() {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.sidebar = sidebar([(1, ["a"]), (2, ["b"])])
        let before = m.restingCells(task: 1)
        m.sidebar = sidebar([(1, ["a"]), (2, ["different"])])
        XCTAssertEqual(m.restingCells(task: 1), before)
        XCTAssertEqual(m.restingCells(task: 2).map(\.label), ["different"])
    }
}
