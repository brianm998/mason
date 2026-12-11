// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

final class PadLayoutTests: XCTestCase {
    func testLandscapeShowsSidebarAndKeepsIt() {
        for (w, h) in [(1366.0, 1024.0), (1180.0, 820.0)] {
            XCTAssertTrue(PadLayout.sidebarShownByDefault(width: w, height: h))
            XCTAssertFalse(PadLayout.hidesSidebarOnSelection(width: w, height: h))
        }
    }

    func testPortraitHidesOnSelection() {
        for (w, h) in [(1024.0, 1366.0), (820.0, 1180.0), (800.0, 800.0)] {
            XCTAssertFalse(PadLayout.sidebarShownByDefault(width: w, height: h))
            XCTAssertTrue(PadLayout.hidesSidebarOnSelection(width: w, height: h))
        }
    }
}
