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
        XCTAssertEqual(g.cardRect(slot: 0, lane: 1).minY - g.cardRect(slot: 0, lane: 0).maxY, 28)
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
        XCTAssertEqual(straight.start, CGPoint(x: a.maxX, y: a.midY))
        XCTAssertEqual(straight.end, CGPoint(x: c.minX, y: c.midY))
        let arc = g.edge(from: a, to: b, arc: true)
        let control = try! XCTUnwrap(arc.control)
        XCTAssertLessThan(control.y, a.minY, "the arc rises above the lane")
        XCTAssertEqual(arc.start.y, a.minY)
        XCTAssertEqual(arc.end, CGPoint(x: b.midX, y: b.minY))
        XCTAssertEqual(g.edges(of: fixture()).count, 2)
    }

    func testBackwardsEdgeEndsAtTheNearSide() {
        let g = TaskGraphGeometry(slotCount: 4, laneCount: 1)
        let left = g.cardRect(slot: 0, lane: 0), right = g.cardRect(slot: 3, lane: 0)
        let e = g.edge(from: right, to: left, arc: false)
        XCTAssertEqual(e.start.x, right.minX)
        XCTAssertEqual(e.end.x, left.maxX)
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

    func testStripScalesToWidth() {
        let v = fixture()
        for w in [160.0, 600.0] as [CGFloat] {
            let s = TaskGraphStrip(v, width: w)
            let r0 = s.rect(slot: 0, lane: 0), r3 = s.rect(slot: 3, lane: 1)
            XCTAssertLessThanOrEqual(r3.maxX, w)
            XCTAssertGreaterThanOrEqual(r0.minX, 0)
            XCTAssertLessThan(r0.minX, r3.minX)
            XCTAssertLessThan(r0.minY, r3.minY)
            XCTAssertLessThanOrEqual(r3.maxY, TaskGraphStrip.height)
            XCTAssertEqual(s.segments(of: v).count, 2)
        }
        XCTAssertGreaterThan(TaskGraphStrip(v, width: 600).rect(slot: 3, lane: 0).minX,
                             TaskGraphStrip(v, width: 160).rect(slot: 3, lane: 0).minX)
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
}
