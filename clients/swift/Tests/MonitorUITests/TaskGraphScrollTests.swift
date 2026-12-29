// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// The real scroller, scrolled in a window that is never shown: the state labels stay level with
/// their columns. `ImageRenderer` cannot scroll, so the pinned layers' own tests cannot see this.
@MainActor
final class TaskGraphScrollTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func graph() -> TaskGraphView {
        var v = TaskGraphView()
        for i in 0..<40 {
            var n = Mason_V1_GraphNode()
            n.id = UInt64(i + 1); n.key = "#\(i + 1)"; n.title = "t"; n.slot = UInt32(i); n.lane = UInt32(i % 12); n.status = "waiting"
            v.nodes.append(n)
        }
        for (i, s) in ["queued", "exploring", "developing", "landing"].enumerated() {
            var z = Mason_V1_GraphZone()
            z.state = s; z.title = s.capitalized; z.firstSlot = UInt32(i * 10); z.lastSlot = UInt32(i * 10 + 9); z.count = 10
            v.zones.append(z)
        }
        return v
    }

    private func scrollView(in v: NSView) -> NSScrollView? {
        (v as? NSScrollView) ?? v.subviews.lazy.compactMap { self.scrollView(in: $0) }.first
    }

    private func drawn(_ v: NSView) throws -> NSBitmapImageRep {
        let rep = try XCTUnwrap(v.bitmapImageRepForCachingDisplay(in: v.bounds))
        v.cacheDisplay(in: v.bounds, to: rep)
        return rep
    }

    /// Whether anything but the background is drawn in `r`, in points.
    private func inked(_ rep: NSBitmapImageRep, _ r: CGRect, width: CGFloat) -> Bool {
        let s = CGFloat(rep.pixelsWide) / width
        func at(_ x: CGFloat, _ y: CGFloat) -> NSColor? { rep.colorAt(x: Int(x * s), y: Int(y * s))?.usingColorSpace(.sRGB) }
        guard let bg = at(r.minX, r.minY) else { return false }
        for x in stride(from: r.minX, to: r.maxX, by: 1) { for y in stride(from: r.minY, to: r.maxY, by: 1) {
            if let c = at(x, y), abs(c.redComponent - bg.redComponent) + abs(c.blueComponent - bg.blueComponent) > 0.4 { return true }
        } }
        return false
    }

    private func check(vertical: Bool) throws {
        let v = graph()
        let g = TaskGraphGeometry(v, vertical: vertical, textZoom: 1, size: .s)
        let size = CGSize(width: 700, height: 400)
        let host = NSHostingView(rootView: GraphScroller(model: nil, graph: v, size: .s, vertical: vertical, fresh: false,
                                                         open: { _ in }).environment(\.theme, theme))
        host.frame = CGRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: host.frame, styleMask: [.borderless], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = host
        func settle() { host.layoutSubtreeIfNeeded(); RunLoop.main.run(until: Date().addingTimeInterval(0.2)) }
        settle()
        let scroll = try XCTUnwrap(scrollView(in: host))
        // The Developing heading's icon, brought 200 pt from the leading edge of the view.
        let zone = g.zoneRect(first: 20, last: 29)
        let icon = TaskGraphGeometry.headingIconHeight
        let to = vertical ? CGPoint(x: 0, y: zone.minY - 200) : CGPoint(x: zone.minX - 200, y: 0)
        let box = CGRect(x: zone.minX - to.x, y: zone.minY - to.y, width: icon, height: icon)
        XCTAssertFalse(inked(try drawn(host), box, width: size.width), "nothing is there before the scroll")
        scroll.contentView.scroll(to: to)
        scroll.reflectScrolledClipView(scroll.contentView)
        settle()
        XCTAssertTrue(inked(try drawn(host), box, width: size.width), "the heading moved with its column")
    }

    func testHeadingsFollowASidewaysScroll() throws { try check(vertical: false) }
    func testHeadingsFollowADownwardScrollWhenVertical() throws { try check(vertical: true) }
}
