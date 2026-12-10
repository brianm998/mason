// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #2145: card size and orientation of the task graph.
@MainActor
final class TaskGraphScaleTests: XCTestCase {
    private func node(_ id: UInt64, slot: UInt32, lane: UInt32) -> Mason_V1_GraphNode {
        var n = Mason_V1_GraphNode()
        n.id = id; n.key = "#\(id)"; n.slot = slot; n.lane = lane; n.status = "running"
        return n
    }

    private func edge(_ a: UInt64, _ b: UInt64, arc: Bool = false) -> Mason_V1_GraphEdge {
        var e = Mason_V1_GraphEdge(); e.from = a; e.to = b; e.arc = arc; return e
    }

    private func fixture() -> TaskGraphView {
        var v = TaskGraphView()
        v.nodes = [node(1, slot: 0, lane: 0), node(2, slot: 1, lane: 0), node(3, slot: 2, lane: 1)]
        v.edges = [edge(2, 1), edge(1, 3, arc: true)]
        var q = Mason_V1_GraphZone(); q.title = "Queued"; q.firstSlot = 0; q.lastSlot = 0; q.count = 1
        var d = Mason_V1_GraphZone(); d.title = "Developing"; d.firstSlot = 1; d.lastSlot = 2; d.count = 2
        v.zones = [q, d]
        return v
    }

    func testScaleTwoDoublesCardsAndGrowsTheCanvas() {
        let one = TaskGraphGeometry(fixture()), two = TaskGraphGeometry(fixture(), scale: 2)
        XCTAssertEqual(two.cardRect(slot: 0, lane: 0).size, CGSize(width: 192, height: 88))
        XCTAssertEqual(two.cardRect(slot: 1, lane: 0).minX - two.cardRect(slot: 0, lane: 0).maxX, 12)
        XCTAssertEqual(two.cardRect(slot: 0, lane: 1).minY - two.cardRect(slot: 0, lane: 0).maxY, 20)
        XCTAssertGreaterThan(two.canvasSize.width, one.canvasSize.width * 1.8)
        XCTAssertGreaterThan(two.canvasSize.height, one.canvasSize.height * 1.4)
        XCTAssertEqual(TaskGraphGeometry.arrowLength, 8)
        XCTAssertEqual(TaskGraphGeometry.arcRise, 14)
        // Headings keep the text size.
        XCTAssertEqual(two.zoneRect(first: 0, last: 0).height, one.zoneRect(first: 0, last: 0).height)
    }

    func testDefaultsAreTodaysLayout() {
        let g = TaskGraphGeometry(fixture())
        XCTAssertEqual(g.scale, 1)
        XCTAssertFalse(g.vertical)
        XCTAssertEqual(g.cardRect(slot: 0, lane: 0).size, CGSize(width: 96, height: 44))
    }

    func testVerticalSwapsTheAxes() {
        let g = TaskGraphGeometry(fixture(), vertical: true)
        XCTAssertLessThan(g.cardRect(slot: 0, lane: 0).maxY, g.cardRect(slot: 1, lane: 0).minY, "slot 0 above slot 1")
        XCTAssertEqual(g.cardRect(slot: 0, lane: 0).minX, g.cardRect(slot: 1, lane: 0).minX)
        XCTAssertLessThan(g.cardRect(slot: 0, lane: 0).maxX, g.cardRect(slot: 0, lane: 1).minX, "lane 0 left of lane 1")
        let canvas = CGRect(origin: .zero, size: g.canvasSize)
        for n in fixture().nodes { XCTAssertTrue(canvas.contains(g.cardRect(n))) }
    }

    func testVerticalZonesAreRowHeadingsLeftOfTheCards() {
        let g = TaskGraphGeometry(fixture(), vertical: true)
        let z = g.zoneRect(first: 1, last: 2)
        XCTAssertEqual(z.minY, g.cardRect(slot: 1, lane: 0).minY)
        // The last slot's row: its card or the stacked heading, whichever is taller (#2174).
        XCTAssertEqual(z.maxY, g.cardRect(slot: 2, lane: 0).minY + max(g.cardH, g.headingBlockHeight))
        XCTAssertGreaterThanOrEqual(z.maxY, g.cardRect(slot: 2, lane: 0).maxY)
        XCTAssertLessThanOrEqual(z.maxX, g.cardRect(slot: 1, lane: 0).minX)
        XCTAssertLessThan(g.zoneRect(first: 0, last: 0).maxY, z.minY)
        XCTAssertLessThan(g.separatorY(beforeSlot: 1), z.minY)
        XCTAssertGreaterThan(g.separatorY(beforeSlot: 1), g.cardRect(slot: 0, lane: 0).maxY)
    }

    func testVerticalBandsAreColumnsAboveAndLandedIsAtTheBottom() {
        var v = fixture()
        var b = Mason_V1_GraphBand(); b.priority = "urgent"; b.firstLane = 0; b.lastLane = 0
        var b2 = Mason_V1_GraphBand(); b2.priority = "low"; b2.firstLane = 1; b2.lastLane = 1
        v.bands = [b, b2]; v.landedCount = 4
        let g = TaskGraphGeometry(v, vertical: true)
        XCTAssertLessThanOrEqual(g.bandLabelRect(firstLane: 0).maxY, g.cardRect(slot: 0, lane: 0).minY, "labels above")
        XCTAssertLessThan(g.bandLabelRect(firstLane: 0).minX, g.bandLabelRect(firstLane: 1).minX, "Urgent on the left")
        XCTAssertLessThan(g.bandSeparatorX(firstLane: 1), g.cardRect(slot: 0, lane: 1).minX)
        XCTAssertGreaterThan(g.bandSeparatorX(firstLane: 1), g.cardRect(slot: 0, lane: 0).maxX)
        XCTAssertGreaterThan(g.landedRect.minY, g.cardRect(slot: 2, lane: 1).maxY)
        XCTAssertLessThanOrEqual(g.landedRect.maxY, g.canvasSize.height)
    }

    func testVerticalStraightEdgesJoinTopAndBottomSides() {
        let g = TaskGraphGeometry(fixture(), vertical: true)
        let waiting = g.cardRect(slot: 0, lane: 0), needed = g.cardRect(slot: 1, lane: 0)
        // Blocker `needed` below the waiting task: the arrow points down onto its top edge.
        let e = g.edge(from: needed, to: waiting, arc: false)
        XCTAssertNil(e.control)
        XCTAssertEqual(e.start, CGPoint(x: waiting.midX, y: waiting.maxY))
        XCTAssertEqual(e.end, CGPoint(x: needed.midX, y: needed.minY))
        XCTAssertLessThan(e.wingA.y, e.end.y, "the head comes down into the top")
        XCTAssertLessThan(e.wingB.y, e.end.y)
        // And the other way round: onto the bottom edge, pointing up.
        let up = g.edge(from: waiting, to: needed, arc: false)
        XCTAssertEqual(up.end, CGPoint(x: waiting.midX, y: waiting.maxY))
    }

    func testVerticalArcsBowLeft() {
        let g = TaskGraphGeometry(fixture(), vertical: true)
        let a = g.cardRect(slot: 0, lane: 0), b = g.cardRect(slot: 1, lane: 0)
        let arc = g.edge(from: a, to: b, arc: true)
        let c = try! XCTUnwrap(arc.control)
        XCTAssertLessThan(c.x, a.minX, "the arc bows out to the left of its column")
        XCTAssertEqual(arc.end, CGPoint(x: a.minX, y: a.midY))
        XCTAssertLessThan(arc.wingA.x, arc.end.x, "the head comes in from the left, so its wings lie left of the tip")
        XCTAssertGreaterThanOrEqual(c.x, 0)
    }

    func testScaleStepsStopAtTheEnds() {
        XCTAssertEqual(TaskGraphGeometry.scaleSteps, [0.75, 1, 1.25, 1.5, 2, 2.5, 3])
        XCTAssertEqual(TaskGraphGeometry.steppedScale(0.75, by: -1), 0.75)
        XCTAssertEqual(TaskGraphGeometry.steppedScale(3, by: 1), 3)
        XCTAssertEqual(TaskGraphGeometry.steppedScale(1, by: 1), 1.25)
        XCTAssertEqual(TaskGraphGeometry.steppedScale(2, by: -1), 1.5)
        XCTAssertEqual(TaskGraphGeometry.nearestScale(1.9), 2)
        XCTAssertEqual(TaskGraphGeometry.nearestScale(.nan), 1)
    }

    func testModelStepsScaleAndRotatesAndKeepsBoth() {
        let prefs = MemoryPreferences()
        let m = MonitorModel(preferences: prefs)
        XCTAssertEqual(m.taskGraphSize, .s)
        XCTAssertFalse(m.taskGraphVertical)
        m.stepTaskCardSize(view: "graph", up: false)
        XCTAssertEqual(m.taskGraphSize, .xs)
        XCTAssertFalse(m.canStepTaskCardSize(view: "graph", up: false), "- is disabled at XS")
        XCTAssertTrue(m.canStepTaskCardSize(view: "graph", up: true))
        m.stepTaskCardSize(view: "graph", up: false)
        XCTAssertEqual(m.taskGraphSize, .xs)
        for _ in 0..<10 { m.stepTaskCardSize(view: "graph", up: true) }
        XCTAssertEqual(m.taskGraphSize, .xxl)
        XCTAssertFalse(m.canStepTaskCardSize(view: "graph", up: true), "+ is disabled at XXL")
        m.toggleTaskGraphVertical()
        XCTAssertTrue(m.taskGraphVertical)
        let again = MonitorModel(preferences: prefs)
        XCTAssertEqual(again.taskGraphSize, .xxl)
        XCTAssertTrue(again.taskGraphVertical)
        again.toggleTaskGraphVertical()
        XCTAssertFalse(again.taskGraphVertical)
    }
}
