// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s2584: a long command stays in its own column, clear of the copy icon.
@MainActor
final class CodeBoxLayoutTests: XCTestCase {
    private final class Box { var frames = CodeBoxFrames() }

    func testLongCommandEndsBeforeTheIcon() {
        let long = String(repeating: "abcdefghij", count: 30)
        XCTAssertEqual(long.count, 300)
        let box = Box()
        let view = CodeBox(model: MonitorModel(), text: long)
            .frame(width: 400)
            .onPreferenceChange(CodeBoxFramesKey.self) { box.frames = $0 }
            .environment(\.theme, Theme(dark: false, scale: 1))
        let host = NSHostingView(rootView: view)
        host.frame = CGRect(x: 0, y: 0, width: 400, height: 200)
        host.layoutSubtreeIfNeeded()
        RunLoop.current.run(until: Date().addingTimeInterval(0.1))
        let f = box.frames
        XCTAssertGreaterThan(f.icon.width, 0)
        XCTAssertGreaterThan(f.text.width, 0)
        XCTAssertLessThanOrEqual(f.text.maxX, f.icon.minX)
        // The text column is narrower than the 300 characters, so the line is cut.
        let full = (long as NSString).size(withAttributes: [.font: NSFont.monospacedSystemFont(ofSize: 12, weight: .regular)])
        XCTAssertLessThan(f.text.width, full.width)
    }

    func testLinesKeepEachLine() {
        XCTAssertEqual(CodeBox.lines("a\n\nb"), ["a", "", "b"])
    }
}
