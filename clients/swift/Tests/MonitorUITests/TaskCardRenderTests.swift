// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2216: one card of each size and status, drawn offscreen (ImageRenderer).
@MainActor
final class TaskCardRenderTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func content(status: String) -> TaskCardContent {
        var c = TaskCardContent()
        c.id = 4; c.key = "#4"; c.project = "web"; c.title = "A task with a title that is long enough to wrap"
        c.status = status; c.activity = "writing code"; c.model = "deep"; c.stateSinceMs = 1000; c.step = "develop"
        c.summary = "What the task does."
        return c
    }

    private func render<V: View>(_ v: V) -> NSBitmapImageRep? {
        let r = ImageRenderer(content: v.environment(\.theme, theme))
        r.scale = 1
        guard let cg = r.cgImage else { return nil }
        return NSBitmapImageRep(cgImage: cg)
    }

    func testEverySizeAndStatusRendersAtItsBox() throws {
        for size in TaskCardSize.allCases {
            for status in ["running", "waiting", "problem", "done"] {
                let rep = try XCTUnwrap(render(TaskCard(content: content(status: status), size: size)), "\(size.name) \(status)")
                XCTAssertEqual(CGFloat(rep.pixelsWide), size.box.width, "\(size.name) width")
                XCTAssertEqual(CGFloat(rep.pixelsHigh), size.box.height, "\(size.name) height")
            }
        }
    }

    /// Task #2835: at a larger text zoom the card's box grows by the zoom and its lines still fit it.
    func testTheCardGrowsWithTheTextZoomAndKeepsItsTitleInside() throws {
        for zoom in [1.0, 1.5, 2.0] {
            let z = Theme(dark: false, scale: zoom)
            let r = ImageRenderer(content: TaskCard(content: content(status: "running"), size: .m).environment(\.theme, z))
            r.scale = 1
            let rep = NSBitmapImageRep(cgImage: try XCTUnwrap(r.cgImage))
            XCTAssertEqual(CGFloat(rep.pixelsWide), TaskCardSize.m.box(zoom: zoom).width.rounded(), accuracy: 1, "width at \(zoom)")
            XCTAssertEqual(CGFloat(rep.pixelsHigh), TaskCardSize.m.box(zoom: zoom).height.rounded(), accuracy: 1, "height at \(zoom)")
            let fit = TaskCardLayout.fit(content: content(status: "running"), size: .m, width: TaskCardSize.m.box(zoom: zoom).width, zoom: zoom)
            XCTAssertGreaterThan(fit.titleLines, 0, "the title shows at \(zoom)")
            XCTAssertLessThanOrEqual(fit.height, TaskCardSize.m.box(zoom: zoom).height + 0.001, "the lines fit the box at \(zoom)")
        }
    }

    func testTheCardIsFilledWithTheStatusColour() throws {
        func sample(_ status: String) throws -> [CGFloat] {
            let rep = try XCTUnwrap(render(TaskCard(content: content(status: status), size: .xxl)))
            let c = rep.colorAt(x: Int(rep.pixelsWide) - 30, y: Int(rep.pixelsHigh) / 2)?.usingColorSpace(.sRGB)
            return [c?.redComponent ?? -1, c?.greenComponent ?? -1, c?.blueComponent ?? -1]
        }
        XCTAssertNotEqual(try sample("running"), try sample("problem"))
        XCTAssertNotEqual(try sample("waiting"), try sample("done"))
    }

    func testAFluidCardTakesTheGivenWidthAndTheHeightOfItsLines() throws {
        let narrow = try XCTUnwrap(render(TaskCard(content: content(status: "running"), size: .m, width: 100)))
        let wide = try XCTUnwrap(render(TaskCard(content: content(status: "running"), size: .m, width: 400)))
        XCTAssertEqual(narrow.pixelsWide, 100)
        XCTAssertEqual(wide.pixelsWide, 400)
        XCTAssertLessThanOrEqual(CGFloat(narrow.pixelsHigh), TaskCardSize.m.box.height + 1)
        XCTAssertLessThan(wide.pixelsHigh, narrow.pixelsHigh)
    }

    func testAnAccessoryIsDrawnUnderTheCard() throws {
        let plain = try XCTUnwrap(render(TaskCard(content: content(status: "running"), size: .s)))
        let acc = try XCTUnwrap(render(TaskCard(content: content(status: "running"), size: .s,
                                                accessory: AnyView(Color.blue.frame(height: 20)))))
        XCTAssertEqual(acc.pixelsHigh, plain.pixelsHigh + 20)
    }

    func testTheSizeControlsRender() throws {
        let m = MonitorModel(preferences: MemoryPreferences())
        XCTAssertNotNil(render(TaskCardSizeControls(model: m, view: "x")))
    }
}
