// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import XCTest

@testable import MonitorUI

/// #2317: Home and a pushed page render offscreen in landscape, light and dark. No window.
@MainActor
final class PhoneLandscapeSnapshotTests: XCTestCase {
    private func model() -> MonitorModel {
        let m = MonitorModel()
        m.connected = true
        return m
    }

    func testSplitSizesRender() throws {
        for size in PhoneSnapshot.landscapeSizes {
            guard case .split = PhoneLandscape.shape(width: size.width, height: size.height) else {
                return XCTFail("\(size) should split")
            }
            for pushed: [Page] in [[], [.health]] {
                for dark in [false, true] {
                    let img = try XCTUnwrap(PhoneSnapshot.image(model(), pushed: pushed, size: size, dark: dark))
                    XCTAssertEqual(img.width, Int(size.width * 2))
                    XCTAssertEqual(img.height, Int(size.height * 2))
                }
            }
        }
    }

    func testNarrowLandscapeKeepsStack() throws {
        let size = CGSize(width: 667, height: 375)
        XCTAssertEqual(PhoneLandscape.shape(width: 667, height: 375), .stack(contentWidth: 667))
        let img = try XCTUnwrap(PhoneSnapshot.image(model(), pushed: [], size: size, dark: false))
        XCTAssertEqual(img.width, 1334)
        XCTAssertEqual(img.height, 750)
    }
}
