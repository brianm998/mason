// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// Task #3762: what makes a graph item the same item across pushes. `n` tells duplicates apart, in
/// the order the daemon sends them.
struct GraphItemID: Hashable {
    var key: String
    var n: Int

    static func unique(_ keys: [String]) -> [GraphItemID] {
        var seen: [String: Int] = [:]
        return keys.map { k in
            let n = seen[k, default: 0]
            seen[k] = n + 1
            return GraphItemID(key: k, n: n)
        }
    }
}

extension TaskGraphView {
    /// The zones with their identity: the state.
    var identifiedZones: [(id: GraphItemID, index: Int, zone: Mason_V1_GraphZone)] {
        zip(GraphItemID.unique(zones.map(\.state)), zones.enumerated()).map { ($0, $1.offset, $1.element) }
    }

    /// The bands with their identity: the priority.
    var identifiedBands: [(id: GraphItemID, index: Int, band: Mason_V1_GraphBand)] {
        zip(GraphItemID.unique(bands.map(\.priority)), bands.enumerated()).map { ($0, $1.offset, $1.element) }
    }

    /// The groups with their identity: the kind and the label.
    var identifiedGroups: [(id: GraphItemID, index: Int, group: Mason_V1_GraphGroup)] {
        zip(GraphItemID.unique(groups.map { "\($0.kind)\u{1f}\($0.label)" }), groups.enumerated()).map { ($0, $1.offset, $1.element) }
    }

    /// The edges with their identity: from, to and kind.
    var identifiedEdges: [(id: GraphItemID, edge: Mason_V1_GraphEdge)] {
        zip(GraphItemID.unique(edges.map { "\($0.from)>\($0.to) \($0.kind)" }), edges).map { ($0, $1) }
    }
}

/// Where things are in a graph, and which things there are: nothing a title or progress push changes.
struct GraphLayoutKey: Equatable {
    struct Place: Equatable { var slot: UInt32; var lane: UInt32 }
    struct Span: Equatable { var id: GraphItemID; var first: UInt32; var last: UInt32 }

    var nodes: [UInt64: Place] = [:]
    var edges: Set<GraphItemID> = []
    var zones: [Span] = []
    var bands: [Span] = []
    var groups: [Span] = []

    init(_ v: TaskGraphView) {
        for n in v.nodes { nodes[n.id] = Place(slot: n.slot, lane: n.lane) }
        edges = Set(v.identifiedEdges.map(\.id))
        zones = v.identifiedZones.map { Span(id: $0.id, first: $0.zone.firstSlot, last: $0.zone.lastSlot) }
        bands = v.identifiedBands.map { Span(id: $0.id, first: $0.band.firstLane, last: $0.band.lastLane) }
        groups = v.identifiedGroups.map { Span(id: $0.id, first: $0.group.firstLane, last: $0.group.lastLane) }
    }

    /// The number of nodes in both layouts that changed place.
    func moved(from old: GraphLayoutKey) -> Int {
        nodes.reduce(0) { sum, n in
            if let was = old.nodes[n.key], was != n.value { return sum + 1 }
            return sum
        }
    }
}

/// Decides, push by push, how a graph's layout changes: it remembers the last graph it saw.
final class GraphMotionMemory {
    struct Step: Equatable {
        /// The first view, another project, or the first view after a reconnect: nothing animates.
        var still: Bool
        /// The animation of a layout change; nil places it at once.
        var animation: Animation?
    }

    private var graph: TaskGraphView?
    private var epoch: UInt64 = 0
    private var key: GraphLayoutKey?
    private var last = Step(still: true, animation: nil)

    /// The step to `graph`. Asking again for the same graph gives the same answer.
    func step(_ graph: TaskGraphView, key new: GraphLayoutKey, epoch: UInt64, motion: Motion) -> Step {
        if let old = self.graph, old == graph, epoch == self.epoch {
            return Step(still: last.still, animation: last.still ? nil : last.animation)
        }
        if let old = self.graph, let oldKey = key, old.project == graph.project, epoch == self.epoch {
            last = Step(still: false, animation: motion.move(count: new.moved(from: oldKey)))
        } else {
            last = Step(still: true, animation: nil)
        }
        self.graph = graph
        self.epoch = epoch
        key = new
        return last
    }
}

/// Animates a graph layer when a push changes its layout, and only then. The narrower animations
/// below (a card's colour) are switched off too on a view that must not animate.
private struct GraphLayoutMotion: ViewModifier {
    @Environment(\.motion) private var motion
    @State private var memory = GraphMotionMemory()
    let graph: TaskGraphView
    let epoch: UInt64

    func body(content: Content) -> some View {
        let key = GraphLayoutKey(graph)
        let step = memory.step(graph, key: key, epoch: epoch, motion: motion)
        content
            .animation(step.animation, value: key)
            .environment(\.motion, step.still ? Motion() : motion)
    }
}

extension View {
    /// `epoch` is `MonitorModel.taskGraphEpoch`: it changes with the first graph after a reconnect.
    func graphLayoutMotion(_ graph: TaskGraphView, epoch: UInt64) -> some View {
        modifier(GraphLayoutMotion(graph: graph, epoch: epoch))
    }
}

/// One arrow, between the cards at `from` (the blocker) and `to`. Its animatable data is the two
/// cards' origins and their size, so the curve and the arrowhead follow the cards frame by frame.
struct TaskGraphEdgeShape: Shape {
    enum Part: CaseIterable { case line, head }

    var part: Part
    let geometry: TaskGraphGeometry
    var from: CGPoint
    var to: CGPoint
    let arc: Bool
    var cardSize: CGSize

    init(part: Part, geometry: TaskGraphGeometry, from: CGPoint, to: CGPoint, arc: Bool) {
        self.part = part; self.geometry = geometry; self.from = from; self.to = to; self.arc = arc
        cardSize = geometry.cardSize
    }

    var animatableData: AnimatablePair<AnimatablePair<CGPoint.AnimatableData, CGSize.AnimatableData>, CGPoint.AnimatableData> {
        get { AnimatablePair(AnimatablePair(from.animatableData, cardSize.animatableData), to.animatableData) }
        set {
            from.animatableData = newValue.first.first
            cardSize.animatableData = newValue.first.second
            to.animatableData = newValue.second
        }
    }

    var edge: GraphEdgePath {
        geometry.edge(from: CGRect(origin: from, size: cardSize),
                      to: CGRect(origin: to, size: cardSize), arc: arc)
    }

    func path(in rect: CGRect) -> Path {
        let e = edge
        var p = Path()
        switch part {
        case .line:
            p.move(to: e.start)
            if let c = e.control { p.addQuadCurve(to: e.end, control: c) } else { p.addLine(to: e.end) }
        case .head:
            p.move(to: e.end); p.addLine(to: e.wingA); p.addLine(to: e.wingB); p.closeSubpath()
        }
        return p
    }

    /// The box around everything the arrow draws.
    var bounds: CGRect {
        let e = edge
        let points = [e.start, e.end, e.control ?? e.start, e.wingA, e.wingB]
        let xs = points.map(\.x), ys = points.map(\.y)
        return CGRect(x: xs.min()!, y: ys.min()!, width: xs.max()! - xs.min()!, height: ys.max()! - ys.min()!)
            .insetBy(dx: -1, dy: -1)
    }
}
