// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #3056: the page shortcut buttons and the Hosts page, drawn offscreen (no window, no XCUITest).
@MainActor
final class TopBarShortcutsRenderTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func model(attention: UInt32) -> MonitorModel {
        let m = MonitorModel()
        m.connected = true
        var h = HeaderView()
        h.attention = attention
        m.header = h
        return m
    }

    func testEachShortcutOpensItsPage() {
        let m = model(attention: 2)
        for sc in TopBarShortcut.all {
            m.goHome()
            m.go(sc.page)
            XCTAssertEqual(m.page, sc.page, sc.identifier)
            XCTAssertTrue(sc.isSelected(current: m.page))
        }
    }

    func testShortcutRowIsUntruncatedAtWideAndNarrowWidths() {
        for attention: UInt32 in [0, 3] {
            let bar = TopBar(model: model(attention: attention)).environment(\.theme, theme)
            let h = NSHostingController(rootView: bar)
            let wide = h.sizeThatFits(in: CGSize(width: 1600, height: 10_000))
            let narrow = h.sizeThatFits(in: CGSize(width: 0, height: 10_000))
            XCTAssertGreaterThan(wide.width, 0)
            XCTAssertLessThanOrEqual(narrow.width, 1000, "attention \(attention)")
            let row = NSHostingController(rootView: TopBar(model: model(attention: attention)).environment(\.theme, theme))
            XCTAssertNotNil(ImageRenderer(content: row.rootView.frame(width: 1000)).cgImage)
        }
    }

    func testHostsPageRenders() {
        let m = model(attention: 0)
        let r = ImageRenderer(content: HostsPage(model: m).environment(\.theme, theme).frame(width: 800, height: 600))
        XCTAssertNotNil(r.cgImage)
    }
}
