// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import XCTest

@testable import MonitorCore

/// Task #2219: the card grid of the stage pages and the Landed page, the pure parts.
@MainActor
final class SectionCardGridTests: XCTestCase {
    func testColumnsForAPageWidthAndSize() {
        // n cards and n-1 gaps of 12 fit in n*w + (n-1)*12.
        XCTAssertEqual(TaskCardGrid.columns(width: 88, size: .xs), 1)
        XCTAssertEqual(TaskCardGrid.columns(width: 88 * 2 + 12 - 1, size: .xs), 1)
        XCTAssertEqual(TaskCardGrid.columns(width: 88 * 2 + 12, size: .xs), 2)
        XCTAssertEqual(TaskCardGrid.columns(width: 900, size: .m), 4)
        XCTAssertEqual(TaskCardGrid.columns(width: 900, size: .xxl), 2)
        XCTAssertEqual(TaskCardGrid.columns(width: 10, size: .xxl), 1)
        XCTAssertEqual(TaskCardGrid.columns(width: 0, size: .s), 1)
        XCTAssertEqual(TaskCardGrid.columns(width: .nan, size: .s), 1)
        XCTAssertEqual(TaskCardGrid.gap, 12)
    }

    /// Task #2835: wider cards (a larger text zoom) reflow into fewer columns.
    func testColumnsShrinkWithTheTextZoom() {
        for size in TaskCardSize.allCases {
            XCTAssertLessThanOrEqual(TaskCardGrid.columns(width: 1400, size: size, zoom: 1.5), TaskCardGrid.columns(width: 1400, size: size, zoom: 1), size.name)
        }
        XCTAssertLessThan(TaskCardGrid.columns(width: 1400, size: .m, zoom: 1.5), TaskCardGrid.columns(width: 1400, size: .m, zoom: 1))
        XCTAssertLessThan(TaskCardGrid.rows(height: 900, size: .m, zoom: 1.5), TaskCardGrid.rows(height: 900, size: .m, zoom: 1))
    }

    func testSizeIsKeptPerPageWithItsOwnDefault() {
        let prefs = MemoryPreferences()
        let m = MonitorModel(preferences: prefs)
        let q = TaskCardGrid.sectionView("queued"), t = TaskCardGrid.sectionView("testing")
        XCTAssertEqual(q, "cards.section.queued")
        XCTAssertEqual(m.taskCardSize(view: q, fallback: TaskCardGrid.sectionDefault), .m)
        XCTAssertEqual(m.taskCardSize(view: TaskCardGrid.landedView, fallback: TaskCardGrid.landedDefault), .s)
        m.stepTaskCardSize(view: q, up: true, fallback: TaskCardGrid.sectionDefault)
        XCTAssertEqual(m.taskCardSize(view: q, fallback: TaskCardGrid.sectionDefault), .l)
        XCTAssertEqual(m.taskCardSize(view: t, fallback: TaskCardGrid.sectionDefault), .m)
        XCTAssertEqual(MonitorModel(preferences: prefs).taskCardSize(view: q, fallback: .m), .l)
        for _ in 0..<10 { m.stepTaskCardSize(view: q, up: false, fallback: TaskCardGrid.sectionDefault) }
        XCTAssertEqual(m.taskCardSize(view: q, fallback: .m), .xs)
        XCTAssertFalse(m.canStepTaskCardSize(view: q, up: false, fallback: .m))
        XCTAssertTrue(m.canStepTaskCardSize(view: q, up: true, fallback: .m))
    }
}
