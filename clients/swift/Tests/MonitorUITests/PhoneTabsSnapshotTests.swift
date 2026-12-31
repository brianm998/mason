// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import XCTest

@testable import MonitorUI

/// #2313: each phone tab renders offscreen at both portrait sizes, light and dark. No window.
@MainActor
final class PhoneTabsSnapshotTests: XCTestCase {
    func testEveryTabRendersAtBothSizes() throws {
        let m = MonitorModel()
        m.connected = true
        var h = HeaderView()
        h.attention = 2
        m.header = h
        for tab in PhoneTab.allCases {
            for size in PhoneSnapshot.portraitSizes {
                for dark in [false, true] {
                    let img = try XCTUnwrap(PhoneSnapshot.image(m, pushed: [], size: size, dark: dark, tab: tab),
                                            "\(tab) \(size) dark=\(dark)")
                    XCTAssertEqual(img.width, Int(size.width * 2))
                    XCTAssertEqual(img.height, Int(size.height * 2))
                    XCTAssertNotNil(IPadSnapshot.png(img))
                }
            }
        }
    }

    /// Task #4844: the More tab's first page row is Projects, and it opens the page.
    func testTheMoreTabsProjectsRowOpensThePage() throws {
        let m = MonitorModel()
        m.connected = true
        m.header = HeaderView()
        let row = try XCTUnwrap(PhoneMoreScreen.pageRows.first)
        XCTAssertEqual(row.title, "Projects")
        XCTAssertEqual(row.icon, "square.grid.2x2")
        XCTAssertEqual(row.id, "more:projects")
        PhoneMoreScreen(model: m, improve: {}).open(row)
        XCTAssertEqual(m.phoneTabs.selected, .more)
        XCTAssertEqual(m.phoneTabs.stack(.more), [.projects])
        for size in PhoneSnapshot.allSizes {
            XCTAssertNotNil(PhoneSnapshot.image(m, pushed: [.projects], size: size, dark: false, tab: .more))
        }
    }
}
