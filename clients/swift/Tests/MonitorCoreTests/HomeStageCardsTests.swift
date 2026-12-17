// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

/// Home's stage lists: a card size and a fold kept per list, apart from the stage page and the sidebar.
@MainActor
final class HomeStageCardsTests: XCTestCase {
    func testHomeSizeKeyIsPerStageAndSeparateFromStagePage() {
        let m = MonitorModel(preferences: MemoryPreferences())
        XCTAssertEqual(TaskCardGrid.homeView("developing"), "cards.home.developing")
        XCTAssertEqual(m.taskCardSize(view: TaskCardGrid.homeView("developing"), fallback: TaskCardGrid.homeDefault), .s)
        m.stepTaskCardSize(view: TaskCardGrid.homeView("developing"), up: true, fallback: TaskCardGrid.homeDefault)
        XCTAssertEqual(m.taskCardSize(view: TaskCardGrid.homeView("developing"), fallback: TaskCardGrid.homeDefault), .s.stepped(by: 1))
        XCTAssertEqual(m.taskCardSize(view: TaskCardGrid.homeView("testing"), fallback: TaskCardGrid.homeDefault), .s)
        XCTAssertEqual(m.taskCardSize(view: TaskCardGrid.sectionView("developing"), fallback: TaskCardGrid.sectionDefault), .m)
    }

    func testHomeSectionFoldIsSeparateFromSidebar() {
        let prefs = MemoryPreferences()
        let m = MonitorModel(preferences: prefs)
        m.setHomeSectionExpanded("testing", false)
        XCTAssertFalse(m.isHomeSectionExpanded("testing"))
        XCTAssertTrue(m.isExpanded(SidebarSection.with { $0.state = "testing" }))
        XCTAssertTrue(m.isHomeSectionExpanded("developing"))
        XCTAssertFalse(MonitorModel(preferences: prefs).isHomeSectionExpanded("testing"))
    }

    func testHomeSectionDefaultsExpanded() {
        let m = MonitorModel(preferences: MemoryPreferences())
        XCTAssertTrue(m.isHomeSectionExpanded("review"))
        m.setHomeSectionExpanded("review", false)
        m.setHomeSectionExpanded("review", true)
        XCTAssertTrue(m.isHomeSectionExpanded("review"))
    }
}
