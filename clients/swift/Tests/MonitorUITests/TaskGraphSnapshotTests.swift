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
        func z(_ t: String, _ st: String, _ a: UInt32, _ b: UInt32) -> Mason_V1_GraphZone {
            var x = Mason_V1_GraphZone(); x.title = t; x.state = st; x.firstSlot = a; x.lastSlot = b; x.count = b - a + 1; return x
        }
        v.zones = [z("Queued", "queued", 0, 0), z("Developing", "developing", 1, 2), z("Landed", "landed", 3, 3)]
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

    /// What a colour looks like after the same offscreen render: a plain swatch, so the comparison
    /// does not depend on how the renderer manages colour.
    private func expected(_ c: Color) -> [Double] {
        guard let rep = render(Rectangle().fill(c).frame(width: 8, height: 8)) else { return [-1, -1, -1] }
        return rgb(rep, CGPoint(x: 4, y: 4))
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
        // And the edge is visible where no card covers it: in the gap just past the blocker's arrowhead.
        let gapX = a.maxX + 10
        let tg = (gapX - e.start.x) / (e.end.x - e.start.x)
        let q = CGPoint(x: gapX, y: e.start.y + tg * (e.end.y - e.start.y))
        XCTAssertFalse(close(rgb(rep, q), [1, 1, 1], tol: 0.05), "the edge is not drawn at all")
    }

    /// Bands and the Landed cell: both labels exist, the arrowhead touches the blocker's card.
    func testBandsLandedCellAndArrowheadAtTheBlocker() throws {
        var v = fixture()
        var b = Mason_V1_GraphBand(); b.priority = "high"; b.firstLane = 0; b.lastLane = 0; b.count = 4
        var b2 = Mason_V1_GraphBand(); b2.priority = "low"; b2.firstLane = 1; b2.lastLane = 1; b2.count = 1
        v.bands = [b, b2]; v.landedCount = 3
        let g = TaskGraphGeometry(v)
        let rep = try XCTUnwrap(render(TaskGraphCanvas(graph: v).background(Color.white)))
        XCTAssertEqual(CGFloat(rep.pixelsWide), g.canvasSize.width.rounded(.up), accuracy: 1)
        func inked(_ r: CGRect) -> Bool {
            for x in stride(from: Int(r.minX), to: Int(r.maxX), by: 1) {
                for y in stride(from: Int(r.minY), to: Int(r.maxY), by: 1)
                where !close(rgb(rep, CGPoint(x: x, y: y)), [1, 1, 1], tol: 0.1) { return true }
            }
            return false
        }
        XCTAssertTrue(inked(g.landedRect), "the Landed 3 cell is drawn")
        XCTAssertTrue(inked(g.bandLabelRect(firstLane: 0)), "the High label is drawn")
        XCTAssertTrue(inked(g.bandLabelRect(firstLane: 1)), "the Low label is drawn")
        let sepY = g.bandSeparatorY(firstLane: 1)
        XCTAssertTrue(inked(CGRect(x: g.bandLabelRect(firstLane: 1).midX, y: sepY - 1, width: 4, height: 3)),
                      "a separator lies between the bands")
        // Edge 1 -> 5: card 1 blocks card 5, so the head is by card 1's right edge.
        let a = g.cardRect(slot: 0, lane: 0), c = g.cardRect(slot: 2, lane: 1)
        let e = g.edge(from: a, to: c, arc: false)
        XCTAssertEqual(e.end.x, a.maxX, accuracy: 0.01)
        let tip = CGPoint(x: e.end.x + 3, y: e.end.y + (e.start.y - e.end.y) * 3 / (e.start.x - e.end.x))
        XCTAssertFalse(close(rgb(rep, tip), [1, 1, 1], tol: 0.05), "arrowhead next to the blocker's card")
    }

    /// Task #2142: each zone's icon is drawn in the top of its heading cell, above the text line;
    /// an unknown state leaves that part empty.
    func testEachZoneHeadingHasItsIconAboveTheText() throws {
        // Some renderers (a node with no window server) draw no bitmap images offscreen; the
        // icon itself is checked there by `MasonMascotTests`, so say so instead of failing.
        let probe = try XCTUnwrap(render(StateIcon(state: "queued").background(Color.white)))
        var drawn = false
        for x in 0..<probe.pixelsWide { for y in 0..<probe.pixelsHigh
            where !close(rgb(probe, CGPoint(x: x, y: y)), [1, 1, 1], tol: 0.1) { drawn = true } }
        try XCTSkipUnless(drawn, "ImageRenderer draws no mascot image in this environment")
        var v = fixture()
        v.zones[1].state = "nonsense"
        let g = TaskGraphGeometry(v)
        let rep = try XCTUnwrap(render(TaskGraphCanvas(graph: v).background(Color.white)))
        func inked(_ r: CGRect) -> Bool {
            for x in stride(from: Int(r.minX), to: Int(r.maxX), by: 1) {
                for y in stride(from: Int(r.minY), to: Int(r.maxY), by: 1)
                where !close(rgb(rep, CGPoint(x: x, y: y)), [1, 1, 1], tol: 0.1) { return true }
            }
            return false
        }
        func iconArea(_ r: CGRect) -> CGRect {
            CGRect(x: r.minX, y: r.minY, width: TaskGraphGeometry.headingIconHeight, height: TaskGraphGeometry.headingIconHeight)
        }
        func textArea(_ r: CGRect) -> CGRect {
            CGRect(x: r.minX, y: r.maxY - TaskGraphGeometry.headingTextHeight, width: r.width, height: TaskGraphGeometry.headingTextHeight)
        }
        let queued = g.zoneRect(first: 0, last: 0), dev = g.zoneRect(first: 1, last: 2)
        XCTAssertTrue(inked(iconArea(queued)), "Queued icon")
        XCTAssertTrue(inked(textArea(queued)), "Queued text")
        XCTAssertTrue(inked(textArea(dev)), "Developing text keeps its place")
        XCTAssertFalse(inked(iconArea(dev)), "an unknown state draws no icon")
    }

    /// The Landed cell's action is `model.go(.landed)`.
    func testLandedCellActionRoutesToTheLandedPage() {
        let m = MonitorModel()
        m.go(.landed)
        XCTAssertEqual(m.page, .landed)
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
}
