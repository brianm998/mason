// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2752: the tab root measures the space it is given, so rotating there and back settles at the
/// given size and never grows past the frame. Offscreen only; no window, no XCUITest.
@MainActor
final class PhoneRotationTests: XCTestCase {
    private func model() -> MonitorModel {
        let m = MonitorModel()
        m.connected = true
        var h = HeaderView()
        h.attention = 1
        m.header = h
        return m
    }

    private func render(_ m: MonitorModel, _ size: CGSize, tab: PhoneTab, sizes: Box) -> CGImage? {
        m.phoneTabs.selected = tab
        let root = PhoneTabRoot(model: m, windowHeight: 800, setHeight: { _ in }, openAttention: {}, add: {},
                                improve: {}, onMeasure: { sizes.seen.append($0) })
            .frame(width: size.width, height: size.height)
        let r = ImageRenderer(content: root)
        r.scale = 1
        return r.cgImage
    }

    final class Box { var seen: [CGSize] = [] }

    func testRotatingThereAndBackKeepsTheGivenSize() throws {
        let landscape = CGSize(width: 932, height: 430)
        let portrait = CGSize(width: 430, height: 932)
        for tab in PhoneTab.allCases {
            let m = model()
            for size in [landscape, portrait, landscape, portrait] {
                let box = Box()
                let img = try XCTUnwrap(render(m, size, tab: tab, sizes: box))
                XCTAssertEqual(img.width, Int(size.width))
                XCTAssertEqual(img.height, Int(size.height))
                for seen in box.seen {
                    XCTAssertLessThanOrEqual(seen.width, size.width, "\(tab) \(size)")
                    XCTAssertLessThanOrEqual(seen.height, size.height, "\(tab) \(size)")
                }
                // Whatever was measured last is the given size, so the shape follows it.
                if let last = box.seen.last {
                    XCTAssertEqual(last, size, "\(tab)")
                    let isStack: Bool
                    if case .stack = PhoneLandscape.shape(width: last.width, height: last.height) { isStack = true } else { isStack = false }
                    XCTAssertEqual(isStack, size == portrait, "\(tab) \(size)")
                }
            }
        }
    }

    func testMeasuredSizeSettles() throws {
        let m = model()
        let box = Box()
        let size = CGSize(width: 932, height: 430)
        _ = render(m, size, tab: .home, sizes: box)
        let first = box.seen.count
        XCTAssertLessThanOrEqual(first, 4, "writes while settling")
        // A fresh render at the same size writes the same bounded number of times.
        let again = Box()
        _ = render(m, size, tab: .home, sizes: again)
        XCTAssertEqual(again.seen.count, first)
    }
}
