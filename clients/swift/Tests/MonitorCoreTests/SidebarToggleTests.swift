// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

/// Task #2764: the sidebar's hidden state, stored beside its width.
@MainActor
final class SidebarToggleTests: XCTestCase {
    func testToggleFlipsAndKeepsTheWidth() {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.setSidebarWidth(400)
        XCTAssertFalse(m.sidebarHidden)
        XCTAssertEqual(m.sidebarToggleTitle, "Hide Sidebar")
        m.toggleSidebar()
        XCTAssertTrue(m.sidebarHidden)
        XCTAssertEqual(m.sidebarToggleTitle, "Show Sidebar")
        XCTAssertEqual(m.sidebarWidth, 400)
        m.toggleSidebar()
        XCTAssertFalse(m.sidebarHidden)
        XCTAssertEqual(m.sidebarWidth, 400)
    }

    func testAFreshModelReadsItBack() {
        let prefs = MemoryPreferences()
        let a = MonitorModel(preferences: prefs)
        a.setSidebarWidth(300)
        a.toggleSidebar()
        let b = MonitorModel(preferences: prefs)
        XCTAssertTrue(b.sidebarHidden)
        XCTAssertEqual(b.sidebarWidth, 300)
        XCTAssertEqual(prefs.bool("sidebarHidden"), true)
    }

    func testATileClickAndSearchShowTheSidebarFirst() {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.toggleSidebar()
        m.reveal(state: "queued")
        XCTAssertFalse(m.sidebarHidden)
        XCTAssertEqual(m.scrollTarget, "queued")
        m.toggleSidebar()
        m.searchFocusTick += 1
        XCTAssertFalse(m.sidebarHidden)
    }

    func testPageNavigationLeavesItHidden() {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.toggleSidebar()
        m.goHome()
        XCTAssertTrue(m.sidebarHidden)
    }
}
