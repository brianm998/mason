// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest

@testable import MonitorCore

/// #2317: the landscape rule and the selection that survives rotation.
final class PhoneLandscapeTests: XCTestCase {
    func testShapeByWidth() {
        let table: [(Double, Double, PhoneLandscape.Shape)] = [
            (393, 852, .stack(contentWidth: 393)),
            (375, 667, .stack(contentWidth: 375)),
            (667, 375, .stack(contentWidth: 667)),
            (736, 414, .stack(contentWidth: 720)),
            (812, 375, .split(listWidth: 324.8, detailWidth: 486.2)),
            (852, 393, .split(listWidth: 340.8, detailWidth: 510.2)),
            (932, 430, .split(listWidth: 372.8, detailWidth: 558.2)),
            (800, 800, .stack(contentWidth: 720)),
        ]
        for (w, h, want) in table {
            let got = PhoneLandscape.shape(width: w, height: h)
            switch (got, want) {
            case let (.split(a, b), .split(c, d)):
                XCTAssertEqual(a, c, accuracy: 0.001, "\(w)x\(h)")
                XCTAssertEqual(b, d, accuracy: 0.001, "\(w)x\(h)")
            default:
                XCTAssertEqual(got, want, "\(w)x\(h)")
            }
        }
    }

    func testSplitFitsExactlyAndIsStable() {
        for (w, h) in [(812.0, 375.0), (852, 393), (932, 430), (1000, 400)] {
            guard case let .split(l, d) = PhoneLandscape.shape(width: w, height: h) else { return XCTFail("\(w)") }
            let total = l + PhoneLandscape.dividerWidth + d
            XCTAssertEqual(total, w, accuracy: 0.0001)
            guard case let .split(l2, d2) = PhoneLandscape.shape(width: total, height: h) else { return XCTFail("again \(w)") }
            XCTAssertEqual(l2, l, accuracy: 0.0001)
            XCTAssertEqual(d2, d, accuracy: 0.0001)
        }
        XCTAssertEqual(PhoneLandscape.shape(width: 430, height: 932), .stack(contentWidth: 430))
    }

    func testDetailIsTopOfStack() {
        XCTAssertNil(PhoneLandscape.detail(stack: []))
        XCTAssertEqual(PhoneLandscape.detail(stack: [.usage, .health]), .health)
    }

    func testSelectInSplitReplacesStack() {
        var nav = PhoneTabNav()
        nav.show(.usage)
        nav.show(.health)
        nav.show(.landing)
        nav.selectInSplit(.settings)
        XCTAssertEqual(nav.stack(.more), [.settings])
        XCTAssertEqual(nav.stack(.landing), [.landing])
        XCTAssertEqual(nav.selected, .more)
    }

    func testSelectionSurvivesShapeChange() {
        var nav = PhoneTabNav()
        nav.selectInSplit(.health)
        let before = nav
        _ = PhoneLandscape.shape(width: 932, height: 430)
        _ = PhoneLandscape.shape(width: 430, height: 932)
        XCTAssertEqual(nav, before)
        XCTAssertEqual(nav.selected, .more)
        XCTAssertEqual(nav.stack(.more), [.health])
    }
}
