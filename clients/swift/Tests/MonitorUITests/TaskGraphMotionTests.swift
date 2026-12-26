// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #3762: cards and arrows glide to their new place. Checked at the values, not on a clock.
@MainActor
final class TaskGraphMotionTests: XCTestCase {
    private let on = Motion(enabled: true)

    private func node(_ id: UInt64, slot: UInt32, lane: UInt32) -> Mason_V1_GraphNode {
        var n = Mason_V1_GraphNode()
        n.id = id; n.key = "#\(id)"; n.title = "a task"; n.slot = slot; n.lane = lane; n.status = "running"
        return n
    }

    private func edge(_ from: UInt64, _ to: UInt64, arc: Bool = false, kind: String = "") -> Mason_V1_GraphEdge {
        var e = Mason_V1_GraphEdge()
        e.from = from; e.to = to; e.arc = arc; e.kind = kind
        return e
    }

    private func graph() -> TaskGraphView {
        var v = TaskGraphView()
        v.project = "mason"
        v.nodes = [node(1, slot: 0, lane: 0), node(2, slot: 1, lane: 0), node(3, slot: 2, lane: 1)]
        v.edges = [edge(1, 3), edge(1, 2, arc: true)]
        var z = Mason_V1_GraphZone(); z.state = "developing"; z.title = "Developing"; z.firstSlot = 0; z.lastSlot = 2
        v.zones = [z]
        return v
    }

    private func step(_ m: GraphMotionMemory, _ v: TaskGraphView, epoch: UInt64 = 1, motion: Motion) -> GraphMotionMemory.Step {
        m.step(v, key: GraphLayoutKey(v), epoch: epoch, motion: motion)
    }

    func testLayoutKeyIgnoresTextAndProgress() {
        let a = graph()
        var b = a
        b.nodes[0].title = "another title"
        b.nodes[1].status = "problem"
        b.zones[0].count = 9
        b.zones[0].title = "Dev"
        b.nodes.swapAt(0, 2)
        XCTAssertEqual(GraphLayoutKey(a), GraphLayoutKey(b))
        var c = a
        c.nodes[0].lane = 2
        XCTAssertNotEqual(GraphLayoutKey(a), GraphLayoutKey(c))
        var d = a
        d.edges.append(edge(2, 3))
        XCTAssertNotEqual(GraphLayoutKey(a), GraphLayoutKey(d))
    }

    func testMovedCountsNodesThatChangedPlaceOnly() {
        let a = graph()
        var b = a
        b.nodes[0].slot = 3
        b.nodes[1].lane = 4
        b.nodes.remove(at: 2)
        b.nodes.append(node(4, slot: 0, lane: 5))
        XCTAssertEqual(GraphLayoutKey(b).moved(from: GraphLayoutKey(a)), 2)
        XCTAssertEqual(GraphLayoutKey(a).moved(from: GraphLayoutKey(a)), 0)
    }

    func testAPushThatMovesACardAnimatesAndTheFirstViewDoesNot() {
        let m = GraphMotionMemory()
        var v = graph()
        XCTAssertEqual(step(m, v, motion: on), .init(still: true, animation: nil))
        v.nodes[0].slot = 3
        XCTAssertEqual(step(m, v, motion: on), .init(still: false, animation: on.move))
        XCTAssertEqual(step(m, v, motion: on), .init(still: false, animation: on.move), "asked twice")
        for off in [Motion(), Motion(enabled: true, reduced: true)] {
            v.nodes[0].slot += 1
            XCTAssertNil(step(m, v, motion: off).animation)
        }
    }

    func testAnotherProjectAndTheFirstViewAfterAReconnectAreStill() {
        let m = GraphMotionMemory()
        var v = graph()
        _ = step(m, v, motion: on)
        v.project = "star"; v.nodes[0].slot = 3
        XCTAssertEqual(step(m, v, motion: on), .init(still: true, animation: nil))
        v.nodes[0].slot = 4
        XCTAssertEqual(step(m, v, epoch: 2, motion: on), .init(still: true, animation: nil))
        v.nodes[0].slot = 5
        XCTAssertEqual(step(m, v, epoch: 2, motion: on), .init(still: false, animation: on.move))
    }

    func testMoreThanTheLimitPlaceAtOnce() {
        var v = TaskGraphView()
        v.nodes = (0...Motion.moveLimit).map { node(UInt64($0 + 1), slot: 0, lane: UInt32($0)) }
        let m = GraphMotionMemory()
        _ = step(m, v, motion: on)
        for i in v.nodes.indices { v.nodes[i].slot = 1 }
        XCTAssertNil(step(m, v, motion: on).animation)
    }

    func testModelStampsTheFirstGraphAfterAWelcome() {
        let m = MonitorModel()
        func welcome() {
            var s = Mason_V1_ServerMessage()
            s.welcome = .with { $0.protocol = 2; $0.owner = true }
            m.apply(s)
        }
        var view = Mason_V1_ServerMessage()
        view.view.view.taskGraph = graph()
        view.view.view.taskGraph.project = ""
        welcome()
        m.apply(view)
        let first = m.taskGraphEpoch
        m.apply(view)
        XCTAssertEqual(m.taskGraphEpoch, first)
        m.disconnected()
        welcome()
        XCTAssertEqual(m.taskGraphEpoch, first, "not before the graph arrives")
        m.apply(view)
        XCTAssertNotEqual(m.taskGraphEpoch, first)
    }

    private func points(_ p: Path) -> [CGPoint] {
        var out: [CGPoint] = []
        p.forEach { el in
            switch el {
            case .move(let a), .line(let a): out.append(a)
            case .quadCurve(let a, let c): out += [c, a]
            case .curve(let a, let c, let d): out += [c, d, a]
            case .closeSubpath: break
            }
        }
        return out
    }

    private func expected(_ e: GraphEdgePath, _ part: TaskGraphEdgeShape.Part) -> [CGPoint] {
        switch part {
        case .line: return [e.start] + (e.control.map { [$0] } ?? []) + [e.end]
        case .head: return [e.end, e.wingA, e.wingB]
        }
    }

    /// A `Path` keeps single precision, so its points are compared within a thousandth.
    private func assertEqual(_ a: [CGPoint], _ b: [CGPoint], _ message: String = "", line: UInt = #line) {
        XCTAssertEqual(a.count, b.count, message, line: line)
        for (p, q) in zip(a, b) {
            XCTAssertEqual(p.x, q.x, accuracy: 0.001, message, line: line)
            XCTAssertEqual(p.y, q.y, accuracy: 0.001, message, line: line)
        }
    }

    func testEdgeShapeAtItsEndDrawsTheGeometrysPaths() {
        for vertical in [false, true] {
            let v = graph()
            let g = TaskGraphGeometry(v, vertical: vertical, size: .s)
            let items = TaskGraphEdges.edgesToBuild(v, geometry: g, visible: nil)
            XCTAssertEqual(items.count, 2)
            for (item, want) in zip(items, g.edges(of: v)) {
                for part in TaskGraphEdgeShape.Part.allCases {
                    var shape = item.shape
                    shape.part = part
                    assertEqual(points(shape.path(in: .zero)), expected(want, part), "\(part)")
                }
            }
        }
    }

    func testEdgeShapeHalfwayTouchesTheInterpolatedCards() {
        let v = graph()
        let g = TaskGraphGeometry(v, size: .s)
        let a = g.cardRect(slot: 0, lane: 0), b0 = g.cardRect(slot: 2, lane: 1), b1 = g.cardRect(slot: 4, lane: 3)
        let start = TaskGraphEdgeShape(part: .line, geometry: g, from: a.origin, to: b0.origin, arc: false)
        var end = start
        end.to = b1.origin
        var half = start.animatableData
        half.second.first = (start.animatableData.second.first + end.animatableData.second.first) / 2
        half.second.second = (start.animatableData.second.second + end.animatableData.second.second) / 2
        var shape = start
        shape.animatableData = half
        let mid = CGRect(origin: CGPoint(x: (b0.minX + b1.minX) / 2, y: (b0.minY + b1.minY) / 2), size: g.cardSize)
        assertEqual(points(shape.path(in: .zero)), expected(g.edge(from: a, to: mid, arc: false), .line))
        // Its ends are on the two cards' sides: the waiting card's left, the blocker's right.
        XCTAssertEqual(shape.edge.start, CGPoint(x: mid.minX, y: mid.midY))
        XCTAssertEqual(shape.edge.end, CGPoint(x: a.maxX, y: a.midY))
    }

    func testEdgesOutsideTheVisibleRectAreNotBuilt() {
        var v = graph()
        v.nodes += [node(8, slot: 60, lane: 0), node(9, slot: 61, lane: 0)]
        v.edges.append(edge(8, 9))
        let g = TaskGraphGeometry(v, size: .s)
        let visible = CGRect(x: 0, y: 0, width: 400, height: 300)
        XCTAssertEqual(TaskGraphEdges.edgesToBuild(v, geometry: g, visible: visible).count, 2)
        XCTAssertEqual(TaskGraphEdges.edgesToBuild(v, geometry: g, visible: nil).count, 3)
    }

    func testDuplicateEdgesAndGroupsHaveUniqueIds() {
        var v = graph()
        v.edges = [edge(1, 3), edge(1, 3), edge(1, 3, kind: GraphEdgeKind.hold)]
        var group = Mason_V1_GraphGroup(); group.kind = "cluster"; group.label = "same"
        v.groups = [group, group]
        XCTAssertEqual(Set(v.identifiedEdges.map(\.id)).count, 3)
        XCTAssertEqual(Set(v.identifiedGroups.map(\.id)).count, 2)
    }

    func testEdgeShapeFollowsTheCardSizeBetweenItsEnds() {
        let v = graph()
        let small = TaskGraphGeometry(v, size: .s), large = TaskGraphGeometry(v, size: .l)
        let start = TaskGraphEdges.edgesToBuild(v, geometry: small, visible: nil)[0].shape
        let end = TaskGraphEdges.edgesToBuild(v, geometry: large, visible: nil)[0].shape
        var shape = end
        shape.animatableData = start.animatableData
        assertEqual(points(shape.path(in: .zero)), points(start.path(in: .zero)), "starts where the small cards are")
        shape.animatableData = end.animatableData
        assertEqual(points(shape.path(in: .zero)), points(end.path(in: .zero)))
    }

    // MARK: - The hosted page (offscreen, motion off, so every change is immediate)

    private var hostWindows: [NSWindow] = []

    override func tearDown() {
        for w in hostWindows { w.contentView = nil; w.close() }
        hostWindows = []
        super.tearDown()
    }

    /// `slots` running cards in a row, one per slot.
    private func page(slots: UInt32, first: UInt32 = 0, width: CGFloat, height: CGFloat) -> (MonitorModel, NSView) {
        var v = TaskGraphView()
        v.project = "mason"
        v.nodes = (0..<slots).map { i in
            var n = node(UInt64(i + 1), slot: i, lane: 0)
            if i < first { n.status = "done" }
            return n
        }
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        m.taskGraph = v
        m.go(.graph)
        let h = NSHostingView(rootView: TaskGraphPage(model: m).environment(\.theme, Theme(dark: false, scale: 1)))
        h.frame = NSRect(x: 0, y: 0, width: width, height: height)
        let w = NSWindow(contentRect: h.frame, styleMask: [.titled], backing: .buffered, defer: true)
        w.isReleasedWhenClosed = false
        w.contentView = h
        hostWindows.append(w)
        return (m, h)
    }

    private func draw(_ h: NSView) {
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        h.layoutSubtreeIfNeeded()
        if let rep = h.bitmapImageRepForCachingDisplay(in: h.bounds) { h.cacheDisplay(in: h.bounds, to: rep) }
    }

    /// Draw until `cond` holds (the count of passes is only a bound).
    private func wait(_ h: NSView, _ what: @autoclosure () -> String, line: UInt = #line, _ cond: () -> Bool) {
        for _ in 0..<200 {
            draw(h)
            if cond() { return }
        }
        XCTFail("never: \(what())", line: line)
    }

    private func scrollViews(_ v: NSView) -> [NSScrollView] {
        ((v as? NSScrollView).map { [$0] } ?? []) + v.subviews.flatMap(scrollViews)
    }

    /// The graph's own scroll view, inside the page's.
    private func graphScroll(_ h: NSView) -> NSScrollView? { scrollViews(h).first { $0.enclosingScrollView != nil } }

    func testCardsKeepTheirIdentityThroughARotate() {
        GraphCardBuilds.identities = 0
        let (m, h) = page(slots: 4, width: 1200, height: 900)
        wait(h, "the cards are built") { GraphCardBuilds.identities == 4 }
        for vertical in [true, false] {
            let builds = GraphCardBuilds.n
            m.toggleTaskGraphVertical()
            XCTAssertEqual(m.taskGraphVertical, vertical)
            for _ in 0..<5 { draw(h) }
            XCTAssertEqual(GraphCardBuilds.identities, 4, "vertical \(vertical), builds \(GraphCardBuilds.n - builds)")
        }
        m.stepTaskCardSize(view: "graph", up: true)
        wait(h, "the cards are drawn at the new size") { m.taskGraphSize == .m }
        XCTAssertEqual(GraphCardBuilds.identities, 4)
    }

    func testTheSlotAtTheOriginStaysAfterARotateAndASizeChange() throws {
        // The page opens on the first running card: slot 8 is at the origin.
        let slot = 8
        let (m, h) = page(slots: 30, first: UInt32(slot), width: 500, height: 400)
        func origin(_ size: TaskCardSize, vertical: Bool) -> CGFloat {
            let g = TaskGraphGeometry(m.taskGraph!, vertical: vertical, size: size)
            return TaskGraphGeometry.margin + g.gutter + CGFloat(slot) * g.slotStep
        }
        func offset(vertical: Bool) -> CGFloat {
            guard let c = graphScroll(h)?.contentView else { return -1 }
            return vertical ? c.bounds.origin.y : c.bounds.origin.x
        }
        func check(_ size: TaskCardSize, vertical: Bool) {
            wait(h, "slot \(slot) at the origin, \(size) vertical \(vertical): \(offset(vertical: vertical)), want \(origin(size, vertical: vertical))") {
                abs(offset(vertical: vertical) - origin(size, vertical: vertical)) < 1
            }
        }
        check(.s, vertical: false)
        // The cards are culled to what is in view there, so the far end is not built.
        GraphCardBuilds.n = 0
        m.taskGraph?.nodes[slot].title = "changed, in view"
        wait(h, "the card at the origin is built") { GraphCardBuilds.n > 0 }
        m.toggleTaskGraphVertical()
        check(.s, vertical: true)
        // Upright, the graph is as tall as the room left for it, and scrolls itself.
        let inner = try XCTUnwrap(graphScroll(h))
        XCTAssertLessThanOrEqual(inner.frame.height, 400)
        m.stepTaskCardSize(view: "graph", up: true)
        check(.m, vertical: true)
        m.toggleTaskGraphVertical()
        check(.m, vertical: false)
        m.stepTaskCardSize(view: "graph", up: false)
        check(.s, vertical: false)
    }
}
