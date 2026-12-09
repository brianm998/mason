// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2092: the task graph drawn offscreen (ImageRenderer; nothing is put on screen).
@MainActor
final class TaskGraphSnapshotTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func node(_ id: UInt64, slot: UInt32, lane: UInt32, _ status: String) -> Mason_V1_GraphNode {
        var n = Mason_V1_GraphNode()
        n.id = id; n.key = "#\(id)"; n.title = "task \(id)"; n.project = "web"; n.slot = slot; n.lane = lane
        n.status = status; n.statusText = status
        return n
    }

    /// Three zones, two lanes, one arc edge, every status. Edge 1 -> 5 runs straight behind card 2.
    private func fixture() -> TaskGraphView {
        var v = TaskGraphView()
        v.nodes = [node(1, slot: 0, lane: 0, "waiting"), node(2, slot: 1, lane: 0, "running"),
                   node(3, slot: 2, lane: 0, "problem"), node(4, slot: 3, lane: 0, "done"),
                   node(5, slot: 2, lane: 1, "running")]
        func e(_ a: UInt64, _ b: UInt64, _ arc: Bool) -> Mason_V1_GraphEdge {
            var x = Mason_V1_GraphEdge(); x.from = a; x.to = b; x.arc = arc; return x
        }
        v.edges = [e(1, 5, false), e(1, 3, true)]
        func z(_ t: String, _ a: UInt32, _ b: UInt32) -> Mason_V1_GraphZone {
            var x = Mason_V1_GraphZone(); x.title = t; x.firstSlot = a; x.lastSlot = b; x.count = b - a + 1; return x
        }
        v.zones = [z("Queued", 0, 0), z("Developing", 1, 2), z("Landed", 3, 3)]
        return v
    }

    private func render<V: View>(_ v: V) -> NSBitmapImageRep? {
        let r = ImageRenderer(content: v.environment(\.theme, theme))
        r.scale = 1
        guard let cg = r.cgImage else { return nil }
        return NSBitmapImageRep(cgImage: cg)
    }

    private func rgb(_ rep: NSBitmapImageRep, _ p: CGPoint) -> [Double] {
        let c = rep.colorAt(x: Int(p.x), y: Int(p.y))?.usingColorSpace(.sRGB)
        return [Double(c?.redComponent ?? -1), Double(c?.greenComponent ?? -1), Double(c?.blueComponent ?? -1)]
    }

    private func close(_ a: [Double], _ b: [Double], tol: Double = 0.06) -> Bool {
        zip(a, b).allSatisfy { abs($0 - $1) <= tol }
    }

    private func expected(_ c: Color) -> [Double] {
        let n = NSColor(c).usingColorSpace(.sRGB)!
        return [Double(n.redComponent), Double(n.greenComponent), Double(n.blueComponent)]
    }

    func testFullPageRendersAtTheCanvasSizeWithEveryCardInItsStatusColour() throws {
        let v = fixture()
        let g = TaskGraphGeometry(v)
        let rep = try XCTUnwrap(render(TaskGraphCanvas(graph: v).background(Color.white)))
        XCTAssertEqual(CGFloat(rep.pixelsWide), g.canvasSize.width.rounded(.up), accuracy: 1)
        XCTAssertEqual(CGFloat(rep.pixelsHigh), g.canvasSize.height.rounded(.up), accuracy: 1)
        for n in v.nodes {
            let r = g.cardRect(n)
            // Bottom-left inside the card: no text, no dot.
            let p = CGPoint(x: r.minX + 4, y: r.maxY - 4)
            XCTAssertTrue(close(rgb(rep, p), expected(theme.graph(GraphTone(status: n.status)))), "card \(n.key)")
        }
    }

    func testAnEdgeUnderACardIsHiddenByIt() throws {
        let v = fixture()
        let g = TaskGraphGeometry(v)
        let a = g.cardRect(slot: 0, lane: 0), c = g.cardRect(slot: 2, lane: 1)
        let e = g.edge(from: a, to: c, arc: false)
        // A point on the straight edge that lies inside card 2 (slot 1, lane 0).
        let card2 = g.cardRect(slot: 1, lane: 0)
        let t = (card2.minX + 3 - e.start.x) / (e.end.x - e.start.x)
        let p = CGPoint(x: card2.minX + 3, y: e.start.y + t * (e.end.y - e.start.y))
        XCTAssertTrue(card2.contains(p), "the fixture's edge must cross card 2")
        let rep = try XCTUnwrap(render(TaskGraphCanvas(graph: v).background(Color.white)))
        let want = expected(theme.graph(.running))
        XCTAssertTrue(close(rgb(rep, p), want), "edge drawn above a card")
        // And the edge is visible where no card covers it: just before the arrowhead, in the gap.
        let gapX = c.minX - 6
        let tg = (gapX - e.start.x) / (e.end.x - e.start.x)
        let q = CGPoint(x: gapX, y: e.start.y + tg * (e.end.y - e.start.y))
        XCTAssertFalse(close(rgb(rep, q), [1, 1, 1], tol: 0.05), "the edge is not drawn at all")
    }

    func testStripRendersWithAFixedShortHeight() throws {
        let v = fixture()
        let rep = try XCTUnwrap(render(TaskGraphStripContent(graph: v).frame(width: 400).background(Color.white)))
        XCTAssertEqual(rep.pixelsWide, 400)
        XCTAssertEqual(CGFloat(rep.pixelsHigh), TaskGraphStrip.height, accuracy: 1)
        let s = TaskGraphStrip(v, width: 400)
        let r = s.rect(v.nodes[1])
        XCTAssertTrue(close(rgb(rep, CGPoint(x: r.midX, y: r.midY)), expected(theme.graph(.running))))
    }

    func testEmptyGraphSaysSo() {
        XCTAssertNotNil(render(TaskGraphStripContent(graph: nil).frame(width: 300)))
    }

    // PROBES (temporary)
    private func canvasRep() -> NSBitmapImageRep? { render(TaskGraphCanvas(graph: fixture()).background(Color.white)) }
    private func stripRep() -> NSBitmapImageRep? { render(TaskGraphStripContent(graph: fixture()).frame(width: 400).background(Color.white)) }
    func testProbe01CanvasRenders() { XCTAssertNotNil(canvasRep()) }
    func testProbe02CanvasWidth436() { XCTAssertEqual(canvasRep()?.pixelsWide, 436) }
    func testProbe03CanvasHeight() { XCTAssertEqual(canvasRep()?.pixelsHigh, Int(TaskGraphGeometry(fixture()).canvasSize.height.rounded(.up))) }
    func testProbe04Card2NotWhite() {
        let r = TaskGraphGeometry(fixture()).cardRect(slot: 1, lane: 0)
        XCTAssertFalse(close(rgb(canvasRep()!, CGPoint(x: r.minX + 4, y: r.maxY - 4)), [1, 1, 1], tol: 0.05))
    }
    func testProbe05Card2Loose() {
        let r = TaskGraphGeometry(fixture()).cardRect(slot: 1, lane: 0)
        XCTAssertTrue(close(rgb(canvasRep()!, CGPoint(x: r.minX + 4, y: r.maxY - 4)), expected(theme.graph(.running)), tol: 0.3))
    }
    func testProbe06Card2Tight() {
        let r = TaskGraphGeometry(fixture()).cardRect(slot: 1, lane: 0)
        XCTAssertTrue(close(rgb(canvasRep()!, CGPoint(x: r.minX + 4, y: r.maxY - 4)), expected(theme.graph(.running)), tol: 0.02))
    }
    func testProbe07Card2CentreNotWhite() {
        let r = TaskGraphGeometry(fixture()).cardRect(slot: 1, lane: 0)
        XCTAssertFalse(close(rgb(canvasRep()!, CGPoint(x: r.midX, y: r.midY)), [1, 1, 1], tol: 0.05))
    }
    func testProbe08StripRenders() { XCTAssertNotNil(stripRep()) }
    func testProbe09StripWidth() { XCTAssertEqual(stripRep()?.pixelsWide, 400) }
    func testProbe10StripHeight() { XCTAssertEqual(stripRep()?.pixelsHigh, 48) }
    func testProbe11StripNodeNotWhite() {
        let r = TaskGraphStrip(fixture(), width: 400).rect(fixture().nodes[1])
        XCTAssertFalse(close(rgb(stripRep()!, CGPoint(x: r.midX, y: r.midY)), [1, 1, 1], tol: 0.05))
    }
    func testProbe12StripNodeLoose() {
        let r = TaskGraphStrip(fixture(), width: 400).rect(fixture().nodes[1])
        XCTAssertTrue(close(rgb(stripRep()!, CGPoint(x: r.midX, y: r.midY)), expected(theme.graph(.running)), tol: 0.3))
    }
    func testProbe13CardAloneNotWhite() {
        let rep = render(TaskGraphCard(node: fixture().nodes[1], showProject: false).background(Color.white))
        XCTAssertFalse(close(rgb(rep!, CGPoint(x: 4, y: 40)), [1, 1, 1], tol: 0.05))
    }
    func testProbe14ExpectedIsGreenish() { XCTAssertGreaterThan(expected(theme.graph(.running))[1], expected(theme.graph(.running))[0]) }
    func testProbe15RepIsOpaqueAtCorner() { XCTAssertTrue(close(rgb(canvasRep()!, CGPoint(x: 1, y: 1)), [1, 1, 1], tol: 0.01)) }
}
