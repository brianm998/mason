// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #3054: the sidebar toggle sits at the upper right of the left panel while it is shown and
/// floats over the main view's upper left while it is hidden; never in the top bar. Hosted offscreen
/// in a window that is never ordered in; frames come from the view tree, not from pixels.
@MainActor
final class SidebarTogglePlacementTests: XCTestCase {
    private var windows: [NSWindow] = []

    private func frames(hidden: Bool) -> [String: CGRect] {
        let m = MonitorModel()
        m.connected = true
        m.header = HeaderView()
        if m.sidebarHidden != hidden { m.toggleSidebar() }
        var seen: [String: CGRect] = [:]
        let root = RootView(model: m, onProbe: { seen = $0 })
        let h = NSHostingView(rootView: root)
        h.frame = NSRect(x: 0, y: 0, width: 1200, height: 800)
        let w = NSWindow(contentRect: h.frame, styleMask: [.titled], backing: .buffered, defer: true)
        w.isReleasedWhenClosed = false
        w.contentView = h
        windows.append(w)
        h.layoutSubtreeIfNeeded()
        if let rep = h.bitmapImageRepForCachingDisplay(in: h.bounds) { h.cacheDisplay(in: h.bounds, to: rep) }
        RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        h.layoutSubtreeIfNeeded()
        if let rep = h.bitmapImageRepForCachingDisplay(in: h.bounds) { h.cacheDisplay(in: h.bounds, to: rep) }
        return seen
    }

    func testShownToggleIsAtTheSidebarsTrailingTopCorner() {
        let f = frames(hidden: false)
        guard let t = f["sidebar-toggle"], let pane = f["sidebar-pane"], let bar = f["top-bar"] else {
            return XCTFail("missing frames: \(f.keys.sorted())")
        }
        XCTAssertTrue(pane.contains(t), "\(t) not inside \(pane)")
        XCTAssertGreaterThan(t.midX, pane.midX, "not at the trailing side")
        XCTAssertLessThan(t.minY - pane.minY, 60, "not at the top")
        XCTAssertFalse(bar.intersects(t), "inside the top bar")
    }

    func testHiddenToggleIsAtTheMainPanesLeadingTopCorner() {
        let f = frames(hidden: true)
        guard let t = f["sidebar-toggle"], let main = f["main-pane"], let bar = f["top-bar"] else {
            return XCTFail("missing frames: \(f.keys.sorted())")
        }
        XCTAssertNil(f["sidebar-pane"])
        XCTAssertTrue(main.contains(t), "\(t) not inside \(main)")
        XCTAssertLessThan(t.midX - main.minX, 60, "not at the leading side")
        XCTAssertLessThan(t.minY - main.minY, 60, "not at the top")
        XCTAssertFalse(bar.intersects(t), "inside the top bar")
    }
}
