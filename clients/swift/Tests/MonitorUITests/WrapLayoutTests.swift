// SPDX-License-Identifier: GPL-3.0-or-later
import SwiftUI
import XCTest
@testable import MonitorUI

@MainActor
final class WrapLayoutTests: XCTestCase {
    private func lay(_ a: CGFloat, _ b: CGFloat, width: CGFloat?) -> (frames: [String: CGRect], size: CGSize?) {
        var got: [String: CGRect] = [:]
        var size: CGSize?
        let content = WrapLayout(spacing: 4) {
            Color.red.frame(width: a, height: 10).reportFrame("a")
            Color.blue.frame(width: b, height: 10).reportFrame("b")
        }
        .background(GeometryReader { g in Color.clear.onAppear { size = g.size } })
        .frame(width: width, alignment: .leading)
        .coordinateSpace(name: "layout-frames")
        .onPreferenceChange(LayoutFrames.self) { got = $0 }
        let r = ImageRenderer(content: content)
        r.scale = 1
        _ = r.cgImage
        return (got, size)
    }

    func testPlacedNarrowerThanMeasuredKeepsOneRow() {
        // Two children fit in 104 pt; place them in 103.75 pt.
        let (f, _) = lay(50, 50, width: 103.75)
        guard let a = f["a"], let b = f["b"] else { return XCTFail("no frames: \(f.keys)") }
        XCTAssertEqual(a.minY, b.minY, accuracy: 0.01)
        XCTAssertGreaterThan(b.minX, a.minX)
    }

    func testWrapsWhenItReallyDoesNotFit() {
        let (f, size) = lay(50, 50, width: 74)
        guard let a = f["a"], let b = f["b"] else { return XCTFail("no frames: \(f.keys)") }
        XCTAssertGreaterThan(b.minY, a.minY)
        XCTAssertGreaterThanOrEqual(size?.height ?? 0, 24)
    }
}
