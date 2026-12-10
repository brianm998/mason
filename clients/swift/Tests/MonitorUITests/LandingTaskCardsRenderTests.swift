// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2220: Landing task cards, drawn offscreen (ImageRenderer).
@MainActor
final class LandingTaskCardsRenderTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func item(_ t: UInt64, batch: UInt64 = 0) -> Mason_V1_TaskLanding {
        var i = Mason_V1_TaskLanding()
        i.task = t; i.key = "#\(t)"; i.title = "Task number \(t) with a longer title"; i.project = "web"
        if batch > 0 { i.status = "in_batch"; i.batch = batch; i.standing = "verifying" }
        else { i.status = "queued"; i.position = UInt32(t); i.why = "behind 1 batch" }
        return i
    }

    private func render<V: View>(_ v: V) -> NSBitmapImageRep? {
        let r = ImageRenderer(content: v.environment(\.theme, theme))
        r.scale = 1
        guard let cg = r.cgImage else { return nil }
        return NSBitmapImageRep(cgImage: cg)
    }

    func testATaskCardTakesTheInnerWidthAndGrowsWithIt() throws {
        let model = MonitorModel()
        let narrow = try XCTUnwrap(render(LandingTaskCard(model: model, item: item(1, batch: 3)).environment(\.landingInnerWidth, 200)))
        let wide = try XCTUnwrap(render(LandingTaskCard(model: model, item: item(1, batch: 3)).environment(\.landingInnerWidth, 460)))
        XCTAssertEqual(narrow.pixelsWide, 200)
        XCTAssertEqual(wide.pixelsWide, 460)
    }

    func testAProjectCardDrawsAtItsNarrowestAndWidestWithAGripLine() throws {
        var card = Mason_V1_ProjectLanding()
        card.project = "web"
        card.items = [item(1, batch: 3), item(2, batch: 3), item(4), item(5)]
        var b = Mason_V1_BatchLine()
        b.id = 3; b.running = true; b.phase = "running suites"
        b.members = ([1, 2] as [UInt64]).map { var m = Mason_V1_BatchMember(); m.task = $0; m.standing = "verifying"; return m }
        card.batches = [b]
        var g = Mason_V1_PlannedGroup(); g.ordinal = 1; g.tasks = [4]
        card.planned = [g]
        let model = MonitorModel()
        var widths: [Int] = []
        for w in [LandingCards.minWidth, LandingCards.maxWidth] {
            let view = ProjectLandingCard(model: model, card: card)
                .padding(8).frame(width: CGFloat(w))
                .environment(\.landingInnerWidth, LandingCards.innerWidth(cardWidth: w, padding: 8))
            let rep = try XCTUnwrap(render(view), "width \(w)")
            XCTAssertEqual(rep.pixelsWide, Int(w))
            widths.append(rep.pixelsHigh)
        }
        XCTAssertGreaterThan(widths[0], 0)
        let framed = try XCTUnwrap(render(
            LandingCardFrame(model: model, key: "web") { Text("x").frame(height: 120) }.frame(height: 160)))
        // The grip line is ink at the right edge, where the card has none otherwise.
        let x = framed.pixelsWide - 3
        let ink = (20..<140).contains { y in
            (framed.colorAt(x: x, y: y)?.usingColorSpace(.sRGB)?.alphaComponent ?? 0) > 0.2
        }
        XCTAssertTrue(ink, "the grip line is drawn")
    }
}
