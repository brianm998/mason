// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import XCTest

@testable import MonitorCore

/// Task #2990: the Auto card size, the pure parts.
@MainActor
final class TaskCardAutoSizeTests: XCTestCase {
    func testFewCardsInALargeSpaceGetTheLargestSize() {
        XCTAssertEqual(TaskCardGrid.autoSize(count: 3, width: 1200, height: 800), .xxl)
        XCTAssertEqual(TaskCardGrid.autoSize(count: 1, width: 400, height: 300), .xxl)
    }

    func testManyCardsGetSmallerSizes() {
        let few = TaskCardGrid.autoSize(count: 3, width: 1000, height: 600)
        let some = TaskCardGrid.autoSize(count: 40, width: 1000, height: 600)
        let many = TaskCardGrid.autoSize(count: 200, width: 1000, height: 600)
        XCTAssertGreaterThan(few, some)
        XCTAssertGreaterThan(some, many)
        // The chosen size holds the cards.
        for (n, s) in [(40, some), (200, many)] {
            XCTAssertGreaterThanOrEqual(TaskCardGrid.columns(width: 1000, size: s) * TaskCardGrid.rows(height: 600, size: s), n)
        }
        // And the next size up does not.
        let up = some.stepped(by: 1)
        XCTAssertLessThan(TaskCardGrid.columns(width: 1000, size: up) * TaskCardGrid.rows(height: 600, size: up), 40)
        // Home's two-row floor keeps a short share from shrinking the cards.
        XCTAssertEqual(TaskCardGrid.autoSize(count: 4, width: 1000, height: 10, minRows: 2), .xxl)
    }

    func testNothingFitsPicksXsAndScrolls() {
        XCTAssertEqual(TaskCardGrid.autoSize(count: 5000, width: 300, height: 200), .xs)
        XCTAssertEqual(TaskCardGrid.autoSize(count: 10, width: 0, height: 0), .xs)
    }

    func testAutoIsTheDefaultAndStoredFixedSizesAreKept() {
        let prefs = MemoryPreferences()
        let v = TaskCardGrid.sectionView("queued"), h = TaskCardGrid.homeView("testing")
        prefs.setString("L", for: MonitorModel.taskCardKey(h))
        let m = MonitorModel(preferences: prefs)
        XCTAssertTrue(m.taskCardIsAuto(view: v, autoDefault: true))
        XCTAssertFalse(m.taskCardIsAuto(view: v))
        XCTAssertFalse(m.taskCardIsAuto(view: h, autoDefault: true), "a kept fixed size stays")
        XCTAssertEqual(m.taskCardSize(view: h, fallback: .s), .l)
        m.setTaskCardAuto(view: h)
        XCTAssertTrue(m.taskCardIsAuto(view: h, autoDefault: false))
        XCTAssertTrue(MonitorModel(preferences: prefs).taskCardIsAuto(view: h))
    }

    func testStepFromAutoStartsAtTheShownSize() {
        let m = MonitorModel(preferences: MemoryPreferences())
        let v = TaskCardGrid.sectionView("queued")
        m.reportTaskCardAutoSize(view: v, size: .l)
        m.stepTaskCardSize(view: v, up: true, fallback: .m, autoDefault: true)
        XCTAssertFalse(m.taskCardIsAuto(view: v, autoDefault: true))
        XCTAssertEqual(m.taskCardSize(view: v, fallback: .m), .xl)
        m.setTaskCardAuto(view: v)
        m.stepTaskCardSize(view: v, up: false, fallback: .m, autoDefault: true)
        XCTAssertEqual(m.taskCardSize(view: v, fallback: .m), .m, "from the reported L down one")
    }

    func testSameInputsGiveTheSameSize() {
        XCTAssertEqual(TaskCardGrid.autoSize(count: 17, width: 833, height: 411), TaskCardGrid.autoSize(count: 17, width: 833, height: 411))
        var hold = TaskCardAutoHold()
        XCTAssertEqual(hold.update(choice: .l, count: 5), .l)
        XCTAssertEqual(hold.update(choice: .m, count: 5), .l, "one differing pass is held")
        XCTAssertEqual(hold.update(choice: .l, count: 5), .l)
        XCTAssertEqual(hold.update(choice: .m, count: 5), .l)
        XCTAssertEqual(hold.update(choice: .m, count: 5), .m, "two in a row change it")
        XCTAssertEqual(hold.update(choice: .xs, count: 6), .xs, "a new count changes it at once")
    }
}
