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
}
