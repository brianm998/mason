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
        for _ in 0..<10 { m.stepTaskGraphScale(up: true) }
        m.toggleTaskGraphVertical()
        XCTAssertEqual(m.taskGraphScale, 3)
        XCTAssertTrue(m.taskGraphVertical)
        let canvas = TaskGraphGeometry(graph(), scale: 3, vertical: true, textZoom: 1).canvasSize
        let width: CGFloat = 400, height: CGFloat = 300
        XCTAssertGreaterThan(canvas.width, width, "the canvas is wider than the window")
        let page = TaskGraphPage(model: m)
            .frame(width: width, height: height, alignment: .topLeading)
            .background(theme.background)
            .environment(\.theme, theme)
        // ImageRenderer does not draw AppKit-backed buttons, so lay the page out in an offscreen
        // hosting view (never in a window) and read the buttons' frames.
        let host = NSHostingView(rootView: page)
        host.frame = NSRect(x: 0, y: 0, width: width, height: height)
        host.layoutSubtreeIfNeeded()
        func buttons(_ v: NSView) -> [NSButton] { (v as? NSButton).map { [$0] } ?? v.subviews.flatMap(buttons) }
        let found = buttons(host)
        XCTAssertGreaterThanOrEqual(found.count, 3, "the three buttons exist")
        let bounds = host.bounds
        for b in found {
            let f = host.convert(b.bounds, from: b)
            XCTAssertTrue(bounds.insetBy(dx: -0.5, dy: -0.5).contains(f), "button at \(f) is outside \(bounds)")
        }
        XCTAssertLessThanOrEqual(host.fittingSize.width, width + 0.5, "the page is not wider than the window")
    }
}
