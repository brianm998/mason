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
        let g = TaskGraphGeometry(v, size: .s)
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
        let g = TaskGraphGeometry(v, size: .s)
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
        let g = TaskGraphGeometry(v, size: .s)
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
    /// an unknown state leaves that part empty. One test per region, so a red one names it.
    private func headingInk() throws -> (queuedIcon: Bool, queuedText: Bool, devText: Bool, devIcon: Bool) {
        var v = fixture()
        v.zones[1].state = "nonsense"
        let g = TaskGraphGeometry(v, size: .s)
        let rep = try XCTUnwrap(render(TaskGraphCanvas(graph: v).background(Color.white)))
        func inked(_ r: CGRect) -> Bool {
            for x in stride(from: Int(r.minX), to: Int(r.maxX), by: 1) {
                for y in stride(from: Int(r.minY), to: Int(r.maxY), by: 1)
                where !close(rgb(rep, CGPoint(x: x, y: y)), [1, 1, 1], tol: 0.1) { return true }
            }
            return false
        }
        let iconH = TaskGraphGeometry.headingIconHeight, textH = TaskGraphGeometry.headingTextHeight
        func icon(_ r: CGRect) -> Bool { inked(CGRect(x: r.minX, y: r.minY, width: iconH, height: iconH)) }
        func text(_ r: CGRect) -> Bool { inked(CGRect(x: r.minX, y: r.maxY - textH, width: r.width, height: textH)) }
        let queued = g.zoneRect(first: 0, last: 0), dev = g.zoneRect(first: 1, last: 2)
        return (icon(queued), text(queued), text(dev), icon(dev))
    }

    /// Task #2174: the icon is drawn in the top band of the heading, the full title below it, and
    /// nothing is drawn past the heading's bottom, for short and long titles at two text zooms.
    func testZoneHeadingsStackTheIconAboveTheFullTitle() throws {
        XCTAssertEqual(zoneHeadingLabel("Proposed", 128), "Proposed 128")
        for zoom in [1.0, 1.5] {
            let t = Theme(dark: false, scale: zoom)
            let full = TaskGraphGeometry.headingHeight * CGFloat(zoom)
            let width = TaskGraphGeometry.headingColumnWidth * CGFloat(zoom)
            for title in ["Developing 3", "Testing 1", "Landing 1", "Landed 10 >", "Proposed 128"] {
                let view = ZoneHeading(state: "developing", text: title)
                    .frame(width: width, height: full + 30, alignment: .topLeading).background(Color.white)
                let r = ImageRenderer(content: view.environment(\.theme, t)); r.scale = 1
                let rep = try XCTUnwrap(r.cgImage.map { NSBitmapImageRep(cgImage: $0) })
                func inked(_ y0: CGFloat, _ y1: CGFloat) -> Bool {
                    for x in 0..<Int(width) { for y in Int(y0)..<Int(y1)
                        where !close(rgb(rep, CGPoint(x: x, y: y)), [1, 1, 1], tol: 0.1) { return true } }
                    return false
                }
                let icon = t.mascotIconSmall
                XCTAssertTrue(inked(0, icon), "\(title): icon")
                XCTAssertTrue(inked(icon + 1, full), "\(title): text under the icon")
                XCTAssertFalse(inked(full, full + 30), "\(title): nothing below the heading")
            }
        }
    }

    func testQueuedZoneDrawsItsIcon() throws { XCTAssertTrue(try headingInk().queuedIcon) }
    func testQueuedZoneDrawsItsText() throws { XCTAssertTrue(try headingInk().queuedText) }
    func testDevelopingZoneKeepsItsTextPlace() throws { XCTAssertTrue(try headingInk().devText) }
    func testAnUnknownStateDrawsNoIcon() throws { XCTAssertFalse(try headingInk().devIcon) }

    /// The Landed cell's action is `model.go(.landed)`.
    func testLandedCellActionRoutesToTheLandedPage() {
        let m = MonitorModel()
        m.go(.landed)
        XCTAssertEqual(m.page, .landed)
    }

    func testMiniGraphRendersXsCardsWithHeadingsAtAFixedHeight() throws {
        let v = fixture()
        let m = MonitorModel()
        _ = m
        // ImageRenderer does not draw a ScrollView's content, so the canvas itself is drawn at xs.
        let g = TaskGraphGeometry(v, vertical: false, textZoom: 1, size: TaskGraphMini.size)
        let canvas = try XCTUnwrap(render(TaskGraphCanvas(model: nil, graph: v, size: TaskGraphMini.size)
            .background(Color.white)))
        let r = g.cardRect(v.nodes[1])
        XCTAssertEqual(r.width, TaskCardSize.xs.box.width, accuracy: 0.5)
        XCTAssertEqual(r.height, TaskCardSize.xs.box.height, accuracy: 0.5)
        // The heading row above the cards holds ink (icon and zone names).
        var ink = false
        for x in stride(from: 0, to: Int(g.canvasSize.width), by: 2) { for y in 0..<Int(r.minY) - 2 {
            if rgb(canvas, CGPoint(x: x, y: y)).contains(where: { $0 < 0.9 && $0 >= 0 }) { ink = true }
        } }
        XCTAssertTrue(ink)
    }

    func testEmptyGraphSaysSo() {
        let rep = render(TaskGraphMiniView(model: MonitorModel(), graph: nil).frame(width: 300))
        XCTAssertNotNil(rep)
        XCTAssertGreaterThanOrEqual(CGFloat(rep?.pixelsHigh ?? 0), TaskGraphMini.height - 1)
    }

    func testClickingAMiniCardOpensThatTask() {
        let m = MonitorModel()
        TaskGraphMiniView(model: m, graph: fixture()).openTask(3)
        XCTAssertEqual(m.page, .task(3))
    }

    // MARK: Pinned labels (task #2983). ImageRenderer cannot scroll, so the pinned layers are drawn
    // directly at the offset the scroller would give them, in a fixed viewport.

    private let viewport = CGSize(width: 360, height: 260)

    private func withBands() -> TaskGraphView {
        var v = fixture()
        var b = Mason_V1_GraphBand(); b.priority = "high"; b.firstLane = 0; b.lastLane = 0; b.count = 4
        var b2 = Mason_V1_GraphBand(); b2.priority = "low"; b2.firstLane = 1; b2.lastLane = 1; b2.count = 1
        v.bands = [b, b2]; v.landedCount = 3
        return v
    }

    private func pinned(_ v: TaskGraphView, vertical: Bool, scroll: CGPoint, size: TaskCardSize = .s) throws -> NSBitmapImageRep {
        try XCTUnwrap(render(TaskGraphPinnedLayers(graph: v, size: size, vertical: vertical, scroll: scroll)
            .frame(width: viewport.width, height: viewport.height, alignment: .topLeading)
            .background(Color.white)))
    }

    /// Whether anything but the page background is drawn in `r` (on screen).
    private func inked(_ rep: NSBitmapImageRep, _ r: CGRect) -> Bool {
        let bg = expected(theme.background)
        let clip = r.intersection(CGRect(origin: .zero, size: viewport))
        guard !clip.isNull else { return false }
        for x in stride(from: Int(clip.minX), to: Int(clip.maxX), by: 1) {
            for y in stride(from: Int(clip.minY), to: Int(clip.maxY), by: 1)
            where !close(rgb(rep, CGPoint(x: x, y: y)), bg, tol: 0.05) { return true }
        }
        return false
    }

    private func iconBox(_ r: CGRect) -> CGRect {
        CGRect(x: r.minX, y: r.minY, width: TaskGraphGeometry.headingIconHeight, height: TaskGraphGeometry.headingIconHeight)
    }

    func testPinnedHeadingColumnStaysAtTheLeftWhenScrolledSideways() throws {
        let v = fixture()
        let g = TaskGraphGeometry(v, vertical: true, size: .s)
        let rep = try pinned(v, vertical: true, scroll: CGPoint(x: 500, y: 0))
        XCTAssertTrue(inked(rep, iconBox(g.zoneRect(first: 0, last: 0))), "the queued heading is where it was")
    }

    func testPinnedHeadingColumnFollowsTheVerticalScroll() throws {
        let v = fixture()
        let g = TaskGraphGeometry(v, vertical: true, size: .s)
        let dev = g.zoneRect(first: 1, last: 2)
        let rep = try pinned(v, vertical: true, scroll: CGPoint(x: 0, y: dev.minY))
        XCTAssertTrue(inked(rep, iconBox(CGRect(x: dev.minX, y: 0, width: dev.width, height: dev.height))),
                      "the developing heading is level with its zone, now at the top")
    }

    func testPinnedHeadingRowStaysAtTheTopWhenScrolledDown() throws {
        let v = fixture()
        let g = TaskGraphGeometry(v, vertical: false, size: .s)
        let rep = try pinned(v, vertical: false, scroll: CGPoint(x: 0, y: 400))
        XCTAssertTrue(inked(rep, iconBox(g.zoneRect(first: 0, last: 0))), "the queued heading is where it was")
    }

    func testPinnedHeadingRowFollowsTheSidewaysScroll() throws {
        let v = fixture()
        let g = TaskGraphGeometry(v, vertical: false, size: .s)
        let dev = g.zoneRect(first: 1, last: 2)
        let rep = try pinned(v, vertical: false, scroll: CGPoint(x: dev.minX, y: 0))
        XCTAssertTrue(inked(rep, iconBox(CGRect(x: 0, y: dev.minY, width: dev.width, height: dev.height))),
                      "the developing heading is above its zone, now at the left")
    }

    func testMiniGraphKeepsItsHeadingRowWhenScrolledSideways() throws {
        let v = fixture()
        let g = TaskGraphGeometry(v, vertical: false, textZoom: 1, size: TaskGraphMini.size)
        let dev = g.zoneRect(first: 1, last: 2)
        let rep = try pinned(v, vertical: false, scroll: CGPoint(x: dev.minX, y: 0), size: TaskGraphMini.size)
        XCTAssertTrue(inked(rep, iconBox(CGRect(x: 0, y: dev.minY, width: dev.width, height: dev.height))))
    }

    func testPinnedBandLabelRowStaysAtTheTopWhenScrolledDown() throws {
        let v = withBands()
        let g = TaskGraphGeometry(v, vertical: true, size: .s)
        let rep = try pinned(v, vertical: true, scroll: CGPoint(x: 0, y: 300))
        XCTAssertTrue(inked(rep, g.bandLabelRect(firstLane: 0)), "the High label is still at the top")
        XCTAssertTrue(inked(rep, g.bandLabelRect(firstLane: 1)), "the Low label is still at the top")
    }

    func testPinnedBandLabelColumnStaysAtTheLeftWhenScrolledSideways() throws {
        let v = withBands()
        let g = TaskGraphGeometry(v, vertical: false, size: .s)
        let rep = try pinned(v, vertical: false, scroll: CGPoint(x: 400, y: 0))
        XCTAssertTrue(inked(rep, g.bandLabelRect(firstLane: 0)), "the High label is still at the left")
        XCTAssertTrue(inked(rep, g.bandLabelRect(firstLane: 1)), "the Low label is still at the left")
    }

    func testStateLabelsDrawAboveBandLabelsInTheCorner() throws {
        let v = withBands()
        let g = TaskGraphGeometry(v, vertical: true, size: .s)
        let z = g.zoneRect(first: 0, last: 0)
        // Scrolled so the first heading's icon sits inside the band label row's height.
        let rep = try pinned(v, vertical: true, scroll: CGPoint(x: 0, y: z.minY - 4))
        XCTAssertTrue(inked(rep, iconBox(CGRect(x: z.minX, y: 4, width: z.width, height: z.height))),
                      "the state label is not hidden by the band label row's background")
    }
}

/// Task #2145: card size and orientation, drawn offscreen.
@MainActor
final class TaskGraphScaleSnapshotTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func render<V: View>(_ v: V) -> NSBitmapImageRep? {
        let r = ImageRenderer(content: v.environment(\.theme, theme))
        r.scale = 1
        guard let cg = r.cgImage else { return nil }
        return NSBitmapImageRep(cgImage: cg)
    }

    private func fixture() -> TaskGraphView {
        func node(_ id: UInt64, _ slot: UInt32, _ lane: UInt32, _ status: String) -> Mason_V1_GraphNode {
            var n = Mason_V1_GraphNode()
            n.id = id; n.key = "#\(id)"; n.project = "web"; n.slot = slot; n.lane = lane
            n.title = "a long task title that needs several lines to be read in full"
            n.status = status; n.statusText = status
            return n
        }
        func e(_ a: UInt64, _ b: UInt64, _ arc: Bool) -> Mason_V1_GraphEdge {
            var x = Mason_V1_GraphEdge(); x.from = a; x.to = b; x.arc = arc; return x
        }
        func z(_ t: String, _ st: String, _ a: UInt32, _ b: UInt32) -> Mason_V1_GraphZone {
            var x = Mason_V1_GraphZone(); x.title = t; x.state = st; x.firstSlot = a; x.lastSlot = b; x.count = b - a + 1; return x
        }
        var v = TaskGraphView()
        v.nodes = [node(1, 0, 0, "waiting"), node(2, 1, 0, "running"), node(3, 2, 0, "problem"), node(5, 2, 1, "running")]
        v.edges = [e(1, 5, false), e(1, 3, true)]
        v.zones = [z("Queued", "queued", 0, 0), z("Developing", "developing", 1, 2)]
        return v
    }

    private func isInk(_ rep: NSBitmapImageRep, _ x: Int, _ y: Int) -> Bool {
        guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { return false }
        return c.redComponent + c.greenComponent + c.blueComponent < 2.9
    }

    /// Rows of a card's text area (right of the dot column) that hold the page background colour.
    private func textRows(size: TaskCardSize) throws -> Int {
        let v = fixture()
        let g = TaskGraphGeometry(v, size: size)
        let rep = try XCTUnwrap(render(TaskGraphCanvas(graph: v, size: size).background(Color.white)))
        let r = g.cardRect(slot: 0, lane: 0)
        var rows = 0
        for y in Int(r.minY + 20)..<Int(r.maxY - 2) {
            for x in Int(r.minX + 6)..<Int(r.maxX - 16) {
                // Text is drawn in the background colour (white here) over the coloured card.
                if let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB), c.redComponent > 0.9, c.greenComponent > 0.9,
                   c.blueComponent > 0.9 { rows += 1; break }
            }
        }
        return rows
    }

    func testVerticalGraphIsTallerThanWideWithQueuedAboveDeveloping() throws {
        var v = fixture()
        // A longer run of slots, as a real graph has.
        for i in 3..<9 {
            var n = v.nodes[0]; n.id = UInt64(10 + i); n.key = "#\(10 + i)"; n.slot = UInt32(i); n.lane = 0
            v.nodes.append(n)
        }
        v.zones[1].lastSlot = 8
        let g = TaskGraphGeometry(v, vertical: true, size: .s)
        let rep = try XCTUnwrap(render(TaskGraphCanvas(graph: v, vertical: true).background(Color.white)))
        XCTAssertEqual(CGFloat(rep.pixelsHigh), g.canvasSize.height.rounded(.up), accuracy: 1)
        XCTAssertGreaterThan(rep.pixelsHigh, rep.pixelsWide)
        XCTAssertLessThan(g.zoneRect(first: 0, last: 0).minY, g.zoneRect(first: 1, last: 2).minY)
        // The Queued heading is drawn above the Developing one.
        func inked(_ r: CGRect) -> Bool {
            for x in stride(from: Int(r.minX), to: Int(r.maxX), by: 1) {
                for y in stride(from: Int(r.minY), to: Int(r.maxY), by: 1) where isInk(rep, x, y) { return true }
            }
            return false
        }
        XCTAssertTrue(inked(g.zoneRect(first: 0, last: 0)))
        XCTAssertTrue(inked(CGRect(x: g.zoneRect(first: 1, last: 2).minX, y: g.zoneRect(first: 1, last: 2).minY,
                                   width: 100, height: 22)))
    }

    func testALargerCardShowsTheTitleOnMoreLines() throws {
        let one = try textRows(size: .s), two = try textRows(size: .l)
        // A size gives the title at most two lines (task #2216), so one more line of text, not several.
        XCTAssertGreaterThan(two, one + 4, "at L the title wraps (\(one) rows at S, \(two) at L)")
    }

    func testEdgesStayBehindCardsInBothOrientations() throws {
        for vertical in [false, true] {
            let v = fixture()
            let g = TaskGraphGeometry(v, scale: 1, vertical: vertical, size: .s)
            let rep = try XCTUnwrap(render(TaskGraphCanvas(graph: v, vertical: vertical).background(Color.white)))
            // The straight edge 1 -> 5 crosses a card: the card's centre keeps its fill.
            let centre = g.cardRect(slot: 1, lane: 0)
            let c = try XCTUnwrap(rep.colorAt(x: Int(centre.minX + 3), y: Int(centre.maxY - 3))?.usingColorSpace(.sRGB))
            let want = try XCTUnwrap(render(Rectangle().fill(theme.graph(.running)).frame(width: 8, height: 8)))
            let w = try XCTUnwrap(want.colorAt(x: 4, y: 4)?.usingColorSpace(.sRGB))
            XCTAssertEqual(c.redComponent, w.redComponent, accuracy: 0.06, "vertical \(vertical)")
            XCTAssertEqual(c.greenComponent, w.greenComponent, accuracy: 0.06)
        }
    }
}
