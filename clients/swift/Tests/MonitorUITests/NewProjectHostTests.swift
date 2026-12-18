// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// The New Project window showed nothing when it was built before any main window had a model.
/// Drawn offscreen in a window that is never ordered front.
@MainActor
final class NewProjectHostTests: XCTestCase {
    private var windows: [NSWindow] = []

    private func draw(_ h: NSHostingView<NewProjectHost>) -> [UInt8]? {
        for _ in 0..<2 {
            h.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        }
        guard let rep = h.bitmapImageRepForCachingDisplay(in: h.bounds) else { return nil }
        h.cacheDisplay(in: h.bounds, to: rep)
        return rep.representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    func testContentAppearsOnceAModelIsRegisteredAfterTheWindowWasBuilt() {
        let r = WindowRegistry()
        let h = NSHostingView(rootView: NewProjectHost(pin: NewProjectModelPin(registry: r)))
        h.frame = NSRect(x: 0, y: 0, width: 1100, height: 700)
        let w = NSWindow(contentRect: h.frame, styleMask: [.titled], backing: .buffered, defer: true)
        w.isReleasedWhenClosed = false
        w.contentView = h
        windows.append(w)
        let before = draw(h)
        XCTAssertNotNil(before)
        let m = r.open().model
        m.isOwner = true
        let after = draw(h)
        XCTAssertNotNil(after)
        XCTAssertNotEqual(before, after, "the window stayed as it was when a model appeared")
    }
}
