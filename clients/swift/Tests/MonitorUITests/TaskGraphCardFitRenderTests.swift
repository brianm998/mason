// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2213: the page at the largest card size, vertical, in a window narrower than its canvas,
/// drawn offscreen (ImageRenderer): the controls stay inside the window.
@MainActor
final class TaskGraphCardFitRenderTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func graph() -> TaskGraphView {
        var v = TaskGraphView()
        for i in 0..<6 {
            var n = Mason_V1_GraphNode()
            n.id = UInt64(i + 1); n.key = "#\(i + 1)"; n.title = "a task title"; n.project = i % 2 == 0 ? "mason" : "star"
            n.slot = UInt32(i); n.lane = UInt32(i % 4); n.status = "running"
            v.nodes.append(n)
        }
        var z = Mason_V1_GraphZone(); z.title = "Developing"; z.firstSlot = 0; z.lastSlot = 5; z.count = 6
        v.zones = [z]
        return v
    }

    func testControlsStayInsideAWindowNarrowerThanTheCanvas() throws {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.taskGraph = graph()
        for _ in 0..<10 { m.stepTaskCardSize(view: "graph", up: true) }
        m.toggleTaskGraphVertical()
        XCTAssertEqual(m.taskGraphSize, .xxl)
        XCTAssertTrue(m.taskGraphVertical)
        let canvas = TaskGraphGeometry(graph(), vertical: true, textZoom: 1, size: .xxl).canvasSize
        let width: CGFloat = 400, height: CGFloat = 300
        XCTAssertGreaterThan(canvas.width, width, "the canvas is wider than the window")
        let page = TaskGraphPage(model: m)
            .frame(width: width, height: height, alignment: .topLeading)
            .background(theme.background)
            .environment(\.theme, theme)
        // ImageRenderer does not draw AppKit-backed buttons, so lay the page out in a hosting view
        // inside a window that is never shown, and read the buttons' accessibility frames.
        let host = NSHostingView(rootView: page)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: width, height: height),
                              styleMask: [.titled], backing: .buffered, defer: true)
        window.contentView = host
        host.frame = NSRect(x: 0, y: 0, width: width, height: height)
        host.layoutSubtreeIfNeeded()
        var frames: [String: NSRect] = [:]
        func walk(_ e: Any, _ depth: Int) {
            guard depth < 40, let p = e as? NSAccessibilityProtocol else { return }
            if let id = p.accessibilityIdentifier(), id.hasPrefix("graph:") { frames[id] = p.accessibilityFrame() }
            for c in p.accessibilityChildren() ?? [] { walk(c, depth + 1) }
        }
        walk(host, 0)
        let area = window.convertToScreen(host.convert(host.bounds, to: nil))
        let ids = ["graph:smaller", "graph:larger", "graph:rotate"]
        let inside = ids.allSatisfy { id in frames[id].map { area.insetBy(dx: -0.5, dy: -0.5).contains($0) } ?? false }
        let outside = ids.filter { id in frames[id].map { !area.insetBy(dx: -0.5, dy: -0.5).contains($0) } ?? false }
        XCTAssertTrue(outside.isEmpty, "buttons outside the window \(area): \(outside.map { "\($0) \(frames[$0]!)" })")

        // The same page drawn offscreen: ink at the top right where the buttons sit. The accessibility
        // tree can be empty for a window that is never shown, so either proof counts.
        let r = ImageRenderer(content: page)
        r.scale = 1
        for _ in 0..<5 { _ = RunLoop.main.run(mode: .default, before: Date()) }
        let cg = try XCTUnwrap(r.cgImage)
        let rep = NSBitmapImageRep(cgImage: cg)
        XCTAssertEqual(rep.pixelsWide, Int(width))
        func rgb(_ x: Int, _ y: Int) -> [Double] {
            let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB)
            return [Double(c?.redComponent ?? -1), Double(c?.greenComponent ?? -1), Double(c?.blueComponent ?? -1)]
        }
        let blank = rgb(Int(width) / 2, 80)
        var inked = 0
        for x in stride(from: Int(width) - 160, to: Int(width), by: 1) {
            for y in 0..<70 where zip(rgb(x, y), blank).contains(where: { abs($0 - $1) > 0.06 }) { inked += 1 }
        }
        XCTAssertTrue(inside || inked > 60, "controls found by accessibility: \(frames.keys.sorted()); ink \(inked)")
    }
}
