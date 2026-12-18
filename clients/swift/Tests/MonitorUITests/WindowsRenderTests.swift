// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task 3058: two windows, two models, two pages. Drawn offscreen (ImageRenderer).
@MainActor
final class WindowsRenderTests: XCTestCase {
    private var windows: [NSWindow] = []

    /// Drawn in a window that is never ordered front, so nothing appears on screen.
    private func render(_ model: MonitorModel) -> [UInt8]? {
        let h = NSHostingView(rootView: RootView(model: model, handlesURLs: false))
        h.frame = NSRect(x: 0, y: 0, width: 1200, height: 800)
        let w = NSWindow(contentRect: h.frame, styleMask: [.titled], backing: .buffered, defer: true)
        w.isReleasedWhenClosed = false
        w.contentView = h
        windows.append(w)
        for _ in 0..<2 {
            h.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.2))
        }
        guard let rep = h.bitmapImageRepForCachingDisplay(in: h.bounds) else { return nil }
        h.cacheDisplay(in: h.bounds, to: rep)
        return rep.representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    private func withHeader(_ m: MonitorModel) {
        var h = HeaderView()
        h.projects = ["a", "b"]
        m.header = h
    }

    func testTwoRootViewsOnTwoModelsShowDifferentPages() {
        let r = WindowRegistry()
        let a = r.open().model
        let b = r.open().model
        withHeader(a)
        withHeader(b)
        a.go(.health)
        b.go(.settings)
        XCTAssertEqual(a.page, .health)
        XCTAssertEqual(b.page, .settings)
        let ia = render(a)
        let ib = render(b)
        XCTAssertNotNil(ia)
        XCTAssertNotNil(ib)
        XCTAssertNotEqual(ia, ib, "two windows drew the same page")
    }
}
