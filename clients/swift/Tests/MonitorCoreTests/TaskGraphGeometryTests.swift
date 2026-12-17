// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2092: the geometry of the task graph, from the daemon's slot, lane and arc.
final class TaskGraphGeometryTests: XCTestCase {
    private func node(_ id: UInt64, slot: UInt32, lane: UInt32, status: String = "running") -> Mason_V1_GraphNode {
        var n = Mason_V1_GraphNode()
        n.id = id; n.key = "#\(id)"; n.slot = slot; n.lane = lane; n.status = status
        return n
    }

    private func zone(_ title: String, _ a: UInt32, _ b: UInt32) -> Mason_V1_GraphZone {
        var z = Mason_V1_GraphZone()
        z.title = title; z.firstSlot = a; z.lastSlot = b; z.count = b - a + 1
        return z
    }

    private func edge(_ a: UInt64, _ b: UInt64, arc: Bool = false) -> Mason_V1_GraphEdge {
        var e = Mason_V1_GraphEdge()
        e.from = a; e.to = b; e.arc = arc
        return e
    }

    private func fixture() -> TaskGraphView {
        var v = TaskGraphView()
        v.nodes = [node(1, slot: 0, lane: 0), node(2, slot: 1, lane: 0), node(3, slot: 2, lane: 1), node(4, slot: 3, lane: 1, status: "done")]
        v.edges = [edge(1, 3), edge(1, 2, arc: true)]
        v.zones = [zone("Queued", 0, 0), zone("Developing", 1, 2), zone("Landed", 3, 3)]
        return v
    }

    func testPageRoundTripsThroughItsAddress() {
        XCTAssertEqual(Page.graph.url.absoluteString, "mason://graph")
        XCTAssertEqual(Page.from(url: Page.graph.url), .graph)
        XCTAssertNil(Page.from(url: URL(string: "mason://graph/x")!))
    }

    func testCardsHaveOneXPerSlotAndLanesStack() {
        let g = TaskGraphGeometry(fixture())
        XCTAssertEqual(g.slotCount, 4)
        XCTAssertEqual(g.laneCount, 2)
        let xs = (0..<4).map { g.cardRect(slot: $0, lane: 0).minX }
        XCTAssertEqual(Set(xs).count, 4)
        XCTAssertEqual(g.cardRect(slot: 1, lane: 0).minX - g.cardRect(slot: 0, lane: 0).maxX, 12)
        XCTAssertEqual(g.cardRect(slot: 0, lane: 1).minY - g.cardRect(slot: 0, lane: 0).maxY, 20)
        XCTAssertEqual(g.cardRect(slot: 0, lane: 0).size, CGSize(width: 96, height: 44))
        XCTAssertGreaterThan(g.cardRect(slot: 0, lane: 0).minY, TaskGraphGeometry.headingHeight)
        let canvas = CGRect(origin: .zero, size: g.canvasSize)
        for n in fixture().nodes { XCTAssertTrue(canvas.contains(g.cardRect(n)), "\(n.key) outside the canvas") }
    }

    func testStraightAndArcEdges() {
        let g = TaskGraphGeometry(fixture())
        let a = g.cardRect(slot: 0, lane: 0), c = g.cardRect(slot: 2, lane: 1), b = g.cardRect(slot: 1, lane: 0)
        let straight = g.edge(from: a, to: c, arc: false)
        XCTAssertNil(straight.control)
        // The edge starts at the waiting task `c` and its head points into the blocker `a`.
        XCTAssertEqual(straight.start, CGPoint(x: c.minX, y: c.midY))
        XCTAssertEqual(straight.end, CGPoint(x: a.maxX, y: a.midY))
        XCTAssertGreaterThan(straight.wingA.x, straight.end.x, "wings lie on the waiting side of the tip")
        XCTAssertGreaterThan(straight.wingB.x, straight.end.x)
        let arc = g.edge(from: a, to: b, arc: true)
        let control = try! XCTUnwrap(arc.control)
        XCTAssertLessThan(control.y, a.minY, "the arc rises above the lane")
        XCTAssertEqual(arc.start, CGPoint(x: b.midX, y: b.minY))
        XCTAssertEqual(arc.end, CGPoint(x: a.midX, y: a.minY), "the tip is on the blocker's top edge")
        XCTAssertLessThan(arc.wingA.y, arc.end.y, "the head comes down into the blocker's top")
        XCTAssertEqual(g.edges(of: fixture()).count, 2)
    }

    func testBackwardsEdgeEndsAtTheNearSide() {
        let g = TaskGraphGeometry(slotCount: 4, laneCount: 1)
        let left = g.cardRect(slot: 0, lane: 0), right = g.cardRect(slot: 3, lane: 0)
        let e = g.edge(from: right, to: left, arc: false)
        XCTAssertEqual(e.start.x, left.maxX)
        XCTAssertEqual(e.end.x, right.minX, "the tip is on the blocker's left edge")
        XCTAssertLessThan(e.wingA.x, e.end.x, "wings are on the waiting task's side")
    }

    func testBandsAndLandedCellMakeRoom() {
        var v = fixture()
        var b = Mason_V1_GraphBand(); b.priority = "high"; b.firstLane = 0; b.lastLane = 0; b.count = 4
        var b2 = Mason_V1_GraphBand(); b2.priority = "low"; b2.firstLane = 1; b2.lastLane = 1; b2.count = 1
        v.bands = [b, b2]; v.landedCount = 3
        let g = TaskGraphGeometry(v)
        let plain = TaskGraphGeometry(fixture())
        XCTAssertEqual(g.cardRect(slot: 0, lane: 0).minX, plain.cardRect(slot: 0, lane: 0).minX + g.gutter)
        XCTAssertGreaterThan(g.gutter, 0)
        XCTAssertLessThan(g.bandLabelRect(firstLane: 1).maxX, g.cardRect(slot: 0, lane: 1).minX)
        XCTAssertLessThan(g.bandSeparatorY(firstLane: 1), g.cardRect(slot: 0, lane: 1).minY)
        XCTAssertGreaterThan(g.bandSeparatorY(firstLane: 1), g.cardRect(slot: 0, lane: 0).maxY)
        XCTAssertGreaterThan(g.landedRect.minX, g.cardRect(slot: 3, lane: 0).maxX)
        XCTAssertLessThanOrEqual(g.landedRect.maxX, g.canvasSize.width)
    }

    func testZoneRectsCoverTheirSlots() {
        let g = TaskGraphGeometry(fixture())
        let z = g.zoneRect(first: 1, last: 2)
        XCTAssertEqual(z.minX, g.cardRect(slot: 1, lane: 0).minX)
        XCTAssertEqual(z.maxX, g.cardRect(slot: 2, lane: 0).maxX)
        XCTAssertLessThanOrEqual(z.maxY, g.cardRect(slot: 1, lane: 0).minY)
        XCTAssertLessThan(g.separatorX(beforeSlot: 1), z.minX)
        XCTAssertGreaterThan(g.separatorX(beforeSlot: 1), g.cardRect(slot: 0, lane: 0).maxX)
    }

    /// Task #2142: the heading row holds the icon, a gap and the text line, and the cards start below it.
    func testHeadingRowHoldsTheIconAboveTheText() {
        let g = TaskGraphGeometry(fixture())
        XCTAssertEqual(TaskGraphGeometry.headingHeight,
                       TaskGraphGeometry.headingIconHeight + TaskGraphGeometry.headingIconGap + TaskGraphGeometry.headingTextHeight)
        XCTAssertGreaterThan(TaskGraphGeometry.headingHeight, 22)
        let z = g.zoneRect(first: 0, last: 0)
        XCTAssertEqual(z.height, TaskGraphGeometry.headingHeight)
        XCTAssertGreaterThanOrEqual(g.cardRect(slot: 0, lane: 0).minY, z.maxY)
        XCTAssertEqual(g.landedRect.height, TaskGraphGeometry.headingHeight)
    }

    /// Task #2174: in a vertical graph every zone is at least as tall as the stacked heading at the
    /// text zoom, headings never overlap, and the Landed cell has the full heading height.
    func testVerticalHeadingsHoldTheStackedHeadingAtEveryScaleAndZoom() {
        var v = fixture()
        v.landedCount = 10
        for scale in [0.75, 1, 1.25, 1.5, 2, 2.5, 3] as [Double] {
            for zoom in [1, 1.5] as [Double] {
                let g = TaskGraphGeometry(v, scale: scale, vertical: true, textZoom: zoom)
                let full = TaskGraphGeometry.headingHeight * CGFloat(zoom)
                var rects = v.zones.map { g.zoneRect(first: Int($0.firstSlot), last: Int($0.lastSlot)) }
                for r in rects { XCTAssertGreaterThanOrEqual(r.height, full - 0.001, "scale \(scale) zoom \(zoom)") }
                XCTAssertEqual(g.landedRect.height, full, accuracy: 0.001)
                rects.append(g.landedRect)
                for i in rects.indices { for j in rects.indices where i < j {
                    XCTAssertFalse(rects[i].intersects(rects[j]), "scale \(scale) zoom \(zoom): \(i) meets \(j)")
                } }
                XCTAssertGreaterThanOrEqual(g.cardRect(slot: 0, lane: 0).minX, g.zoneRect(first: 0, last: 0).maxX)
            }
        }
    }

    func testMiniGraphIsXsHorizontalAndFixedHeight() {
        XCTAssertEqual(TaskGraphMini.size, .xs)
        XCTAssertFalse(TaskGraphMini.vertical)
        XCTAssertEqual(TaskGraphMini.height(scale: 1), 180)
        XCTAssertEqual(TaskGraphMini.height(scale: 2), 360)
        // Two lanes of xs cards and the heading row fit in the height at text scale 1.
        let g = TaskGraphGeometry(fixture(), vertical: false, textZoom: 1, size: TaskGraphMini.size)
        XCTAssertLessThanOrEqual(g.canvasSize.height, TaskGraphMini.height + 1)
        // Every card sits inside the canvas, and the height never shrinks below 0.5 scale.
        for n in fixture().nodes {
            let r = g.cardRect(n)
            XCTAssertGreaterThanOrEqual(r.minX, 0)
            XCTAssertLessThanOrEqual(r.maxX, g.canvasSize.width + 1)
            XCTAssertLessThanOrEqual(r.maxY, g.canvasSize.height + 1)
        }
        XCTAssertEqual(TaskGraphMini.height(scale: 0.1), TaskGraphMini.height(scale: 0.5))
        XCTAssertEqual(TaskGraphMini.height(scale: 1), TaskGraphMini.height)
        XCTAssertGreaterThan(g.canvasSize.width, 0)
        XCTAssertGreaterThan(TaskGraphGeometry.headingHeight, 0)
    }

    func testStatusMapsToTone() {
        XCTAssertEqual(GraphTone(status: "running"), .running)
        XCTAssertEqual(GraphTone(status: "waiting"), .waiting)
        XCTAssertEqual(GraphTone(status: "problem"), .problem)
        XCTAssertEqual(GraphTone(status: "done"), .done)
    }

    func testOpeningSlotIsTheFirstRunningCardElseAfterQueued() {
        XCTAssertEqual(fixture().openingSlot, 0)
        var v = fixture()
        v.nodes = [node(1, slot: 0, lane: 0, status: "waiting"), node(2, slot: 2, lane: 0, status: "waiting")]
        XCTAssertEqual(v.openingSlot, 2)
    }

    @MainActor func testModelKeepsTheLatestGraph() {
        let m = MonitorModel()
        var v = Mason_V1_View()
        v.taskGraph = fixture()
        m.apply(v)
        XCTAssertEqual(m.taskGraph, fixture())
    }

    /// Task #2173: the text column ends above the bar block at every size and title length.
    func testCardTextColumnEndsAboveTheBarBlock() {
        for scale in [1.0, 1.5, 2.0, 3.0] {
            for titleLines in [1, 5] {
                for hasStatus in [true, false] {
                    let hasCount = scale >= GraphProgressBar.countFromScale
                    let l = TaskGraphGeometry.cardLayout(scale: scale, titleLines: titleLines, hasStatus: hasStatus, hasCount: hasCount)
                    let cardH = TaskGraphGeometry.cardHeight * CGFloat(scale)
                    let block = TaskGraphGeometry.barBlockHeight(scale: scale, hasCount: hasCount)
                    let blockTop = cardH - block
                    XCTAssertLessThanOrEqual(TaskGraphGeometry.cardTopPad + l.textHeight, blockTop, "scale \(scale) title \(titleLines)")
                    XCTAssertGreaterThanOrEqual(block, (hasCount ? TaskGraphGeometry.countLineHeight : 0) + GraphProgressBar.height * CGFloat(scale))
                    XCTAssertGreaterThanOrEqual(l.titleLines, 0)
                }
            }
        }
    }

    /// Task #2254: a blocker edge and a file-hold edge keep their kinds through the geometry.
    func testEdgesCarryTheirKind() {
        var v = TaskGraphView()
        v.nodes = [node(1, slot: 0, lane: 0), node(2, slot: 1, lane: 0), node(3, slot: 2, lane: 0)]
        var hold = edge(3, 1)
        hold.kind = "hold"
        v.edges = [edge(2, 1), hold]
        let paths = TaskGraphGeometry(v).edges(of: v)
        XCTAssertEqual(paths.count, 2)
        XCTAssertEqual(paths.map(\.kind), ["", "hold"])
        XCTAssertEqual(paths.map(\.isHold), [false, true])
    }

    func testAWaitEdgeReadsAsAWaitNotABlockerNorAHold() {
        var v = TaskGraphView()
        v.nodes = [node(1, slot: 0, lane: 0), node(2, slot: 1, lane: 0)]
        var w = edge(2, 1)
        w.kind = "wait"
        v.edges = [w]
        let paths = TaskGraphGeometry(v).edges(of: v)
        XCTAssertEqual(paths.map(\.isWait), [true])
        XCTAssertEqual(paths.map(\.isHold), [false])
    }

    func testPinnedHeadingOffsetFollowsOnlyTheFreeAxis() {
        let m = TaskGraphGeometry.margin
        let scroll = CGPoint(x: 120, y: 80)
        let col = TaskGraphGeometry(slotCount: 3, laneCount: 2, vertical: true)
        XCTAssertEqual(col.pinnedHeadingOrigin(scroll: scroll), CGPoint(x: m, y: m + 80))
        XCTAssertEqual(col.pinnedShift(scroll: scroll, headings: true), CGPoint(x: 0, y: -80))
        let row = TaskGraphGeometry(slotCount: 3, laneCount: 2, vertical: false)
        XCTAssertEqual(row.pinnedHeadingOrigin(scroll: scroll), CGPoint(x: m + 120, y: m))
        XCTAssertEqual(row.pinnedShift(scroll: scroll, headings: true), CGPoint(x: -120, y: 0))
    }

    func testPinnedBandLabelOffsetFollowsTheOtherAxis() {
        let m = TaskGraphGeometry.margin
        let scroll = CGPoint(x: 120, y: 80)
        let col = TaskGraphGeometry(slotCount: 3, laneCount: 2, gutter: 22, vertical: true)
        XCTAssertEqual(col.pinnedBandLabelOrigin(scroll: scroll), CGPoint(x: m + 120, y: m))
        XCTAssertEqual(col.pinnedShift(scroll: scroll, headings: false), CGPoint(x: -120, y: 0))
        XCTAssertEqual(col.bandStripExtent, m + 22)
        let row = TaskGraphGeometry(slotCount: 3, laneCount: 2, gutter: 56, vertical: false)
        XCTAssertEqual(row.pinnedBandLabelOrigin(scroll: scroll), CGPoint(x: m, y: m + 80))
        XCTAssertEqual(row.pinnedShift(scroll: scroll, headings: false), CGPoint(x: 0, y: -80))
    }
}
