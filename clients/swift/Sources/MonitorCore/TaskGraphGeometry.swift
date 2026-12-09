// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import Foundation
import MasonProtocol

public typealias TaskGraphView = Mason_V1_TaskGraphView

/// What a card's colour says, from the daemon's `status` string. The daemon decides the status;
/// this only names the four it can send (anything else is drawn as `done`, the quiet one).
public enum GraphTone: Equatable, Sendable {
    case running, waiting, problem, done

    public init(status: String) {
        switch status {
        case "running": self = .running
        case "waiting": self = .waiting
        case "problem": self = .problem
        default: self = .done
        }
    }
}

/// Where an edge is drawn: a straight line, or a quadratic curve through `control`, from the
/// waiting task (`start`) to the task it needs, the blocker (`end`), with the arrowhead at the
/// blocker's end. Pure geometry: the daemon has already chosen straight or arc.
public struct GraphEdgePath: Equatable, Sendable {
    public var start: CGPoint
    public var end: CGPoint
    /// The curve's control point; `nil` for a straight line.
    public var control: CGPoint?
    /// The two outer corners of the arrowhead (its tip is `end`).
    public var wingA: CGPoint
    public var wingB: CGPoint
}

/// The geometry of the task graph, from the daemon's `slot`, `lane` and `arc`: no layout decision
/// is made here. A card is about 96 x 44 pt; slots are a card plus 12 pt apart, lanes a card plus
/// 28 pt apart, with a heading row for the zone names on top.
public struct TaskGraphGeometry: Equatable, Sendable {
    public static let cardWidth: CGFloat = 96
    public static let cardHeight: CGFloat = 44
    public static let slotGap: CGFloat = 12
    public static let laneGap: CGFloat = 28
    public static let slotPitch: CGFloat = cardWidth + slotGap
    public static let lanePitch: CGFloat = cardHeight + laneGap
    public static let margin: CGFloat = 8
    /// The line of text ("Queued 4") in a heading cell.
    public static let headingTextHeight: CGFloat = 22
    /// The state icon above the heading text (the 20 pt small mascot icon) and the gap under it.
    public static let headingIconHeight: CGFloat = 20
    public static let headingIconGap: CGFloat = 2
    /// The row of zone headings above the lanes: icon, gap, then the text line.
    public static let headingHeight: CGFloat = headingIconHeight + headingIconGap + headingTextHeight
    /// How far an arc rises above the top of its lane.
    public static let arcRise: CGFloat = 20
    public static let arrowLength: CGFloat = 8
    public static let arrowHalfWidth: CGFloat = 4

    /// Width of the column at the left that holds the priority band labels.
    public static let bandGutterWidth: CGFloat = 56

    public let slotCount: Int
    public let laneCount: Int
    /// Room at the left for band labels (0 when the view has no bands).
    public let gutter: CGFloat
    /// Whether a trailing "Landed N >" heading cell follows the last slot.
    public let landedCell: Bool

    public init(slotCount: Int, laneCount: Int, gutter: CGFloat = 0, landedCell: Bool = false) {
        self.slotCount = max(slotCount, 0)
        self.laneCount = max(laneCount, 0)
        self.gutter = max(gutter, 0)
        self.landedCell = landedCell
    }

    public init(_ view: TaskGraphView) {
        var slots = 0, lanes = 0
        for n in view.nodes { slots = max(slots, Int(n.slot) + 1); lanes = max(lanes, Int(n.lane) + 1) }
        for z in view.zones { slots = max(slots, Int(z.lastSlot) + 1) }
        for b in view.bands { lanes = max(lanes, Int(b.lastLane) + 1) }
        self.init(slotCount: slots, laneCount: lanes, gutter: view.bands.isEmpty ? 0 : Self.bandGutterWidth,
                  landedCell: view.landedCount > 0)
    }

    /// Where lane 0's cards start: under the heading row, with room for an arc above them.
    private var top: CGFloat { Self.margin + Self.headingHeight + Self.arcRise }

    public func cardRect(slot: Int, lane: Int) -> CGRect {
        CGRect(x: Self.margin + gutter + CGFloat(slot) * Self.slotPitch, y: top + CGFloat(lane) * Self.lanePitch,
               width: Self.cardWidth, height: Self.cardHeight)
    }

    public func cardRect(_ n: Mason_V1_GraphNode) -> CGRect { cardRect(slot: Int(n.slot), lane: Int(n.lane)) }

    public var canvasSize: CGSize {
        let cols = slotCount + (landedCell ? 1 : 0)
        let w = cols == 0 ? 0 : CGFloat(cols) * Self.slotPitch - Self.slotGap + gutter
        let h = laneCount == 0 ? 0 : CGFloat(laneCount) * Self.lanePitch - Self.laneGap
        return CGSize(width: Self.margin * 2 + w, height: top + h + Self.margin)
    }

    /// The heading cell of a zone: its slots' width, in the heading row.
    public func zoneRect(first: Int, last: Int) -> CGRect {
        let a = cardRect(slot: first, lane: 0), b = cardRect(slot: last, lane: 0)
        return CGRect(x: a.minX, y: Self.margin, width: b.maxX - a.minX, height: Self.headingHeight)
    }

    /// The trailing "Landed N >" heading cell: one slot wide, right after the last slot.
    public var landedRect: CGRect {
        let a = cardRect(slot: slotCount, lane: 0)
        return CGRect(x: a.minX, y: Self.margin, width: Self.cardWidth, height: Self.headingHeight)
    }

    /// The label cell of a band: the gutter at the left of its first lane.
    public func bandLabelRect(firstLane: Int) -> CGRect {
        let r = cardRect(slot: 0, lane: firstLane)
        return CGRect(x: Self.margin, y: r.minY, width: gutter - Self.slotGap / 2, height: Self.cardHeight)
    }

    /// The y of the separator above a band: the middle of the gap above its first lane.
    public func bandSeparatorY(firstLane: Int) -> CGFloat { cardRect(slot: 0, lane: firstLane).minY - Self.laneGap / 2 }

    /// The x of the separator between a zone and the slot before it: the middle of the gap.
    public func separatorX(beforeSlot slot: Int) -> CGFloat { cardRect(slot: slot, lane: 0).minX - Self.slotGap / 2 }

    /// The path of an edge between the blocker `from` and the waiting task `to`: it starts at the
    /// waiting task and the arrowhead points into the blocker.
    public func edge(from: CGRect, to: CGRect, arc: Bool) -> GraphEdgePath {
        if arc {
            let s = CGPoint(x: to.midX, y: to.minY), e = CGPoint(x: from.midX, y: from.minY)
            let c = CGPoint(x: (s.x + e.x) / 2, y: min(s.y, e.y) - Self.arcRise * 2)
            return Self.arrow(start: s, end: e, control: c, heading: CGPoint(x: e.x - c.x, y: e.y - c.y))
        }
        let s: CGPoint, e: CGPoint
        if from.maxX <= to.minX {
            s = CGPoint(x: to.minX, y: to.midY); e = CGPoint(x: from.maxX, y: from.midY)
        } else if to.maxX <= from.minX {
            s = CGPoint(x: to.maxX, y: to.midY); e = CGPoint(x: from.minX, y: from.midY)
        } else if from.maxY <= to.minY {
            s = CGPoint(x: to.midX, y: to.minY); e = CGPoint(x: from.midX, y: from.maxY)
        } else {
            s = CGPoint(x: to.midX, y: to.maxY); e = CGPoint(x: from.midX, y: from.minY)
        }
        return Self.arrow(start: s, end: e, control: nil, heading: CGPoint(x: e.x - s.x, y: e.y - s.y))
    }

    private static func arrow(start: CGPoint, end: CGPoint, control: CGPoint?, heading: CGPoint) -> GraphEdgePath {
        let len = max((heading.x * heading.x + heading.y * heading.y).squareRoot(), 0.0001)
        let d = CGPoint(x: heading.x / len, y: heading.y / len)
        let base = CGPoint(x: end.x - d.x * arrowLength, y: end.y - d.y * arrowLength)
        let n = CGPoint(x: -d.y, y: d.x)
        return GraphEdgePath(
            start: start, end: end, control: control,
            wingA: CGPoint(x: base.x + n.x * arrowHalfWidth, y: base.y + n.y * arrowHalfWidth),
            wingB: CGPoint(x: base.x - n.x * arrowHalfWidth, y: base.y - n.y * arrowHalfWidth))
    }

    /// The edges of a view that have both ends among its nodes, with the card rects they join.
    public func edges(of view: TaskGraphView) -> [GraphEdgePath] {
        var rects: [UInt64: CGRect] = [:]
        for n in view.nodes { rects[n.id] = cardRect(n) }
        return view.edges.compactMap { e in
            guard let a = rects[e.from], let b = rects[e.to] else { return nil }
            return edge(from: a, to: b, arc: e.arc)
        }
    }
}

/// The condensed strip on Home: every card a small rect, scaled to a width and a fixed short height.
public struct TaskGraphStrip: Equatable, Sendable {
    public static let height: CGFloat = 48
    public static let maxNodeWidth: CGFloat = 14
    public static let maxNodeHeight: CGFloat = 10
    public static let pad: CGFloat = 3

    public let slotCount: Int
    public let laneCount: Int
    public let width: CGFloat

    public init(slotCount: Int, laneCount: Int, width: CGFloat) {
        self.slotCount = max(slotCount, 0)
        self.laneCount = max(laneCount, 0)
        self.width = max(width, 0)
    }

    public init(_ view: TaskGraphView, width: CGFloat) {
        let g = TaskGraphGeometry(view)
        self.init(slotCount: g.slotCount, laneCount: g.laneCount, width: width)
    }

    public var nodeSize: CGSize {
        let w = slotCount == 0 ? Self.maxNodeWidth : min(Self.maxNodeWidth, max(2, (width - 2 * Self.pad) / CGFloat(slotCount) - 1))
        let h = laneCount == 0 ? Self.maxNodeHeight
            : min(Self.maxNodeHeight, max(2, (Self.height - 2 * Self.pad) / CGFloat(laneCount) - 2))
        return CGSize(width: w, height: h)
    }

    public func rect(slot: Int, lane: Int) -> CGRect {
        let s = nodeSize
        let spanX = max(width - 2 * Self.pad - s.width, 0)
        let spanY = max(Self.height - 2 * Self.pad - s.height, 0)
        let x = slotCount <= 1 ? Self.pad + spanX / 2 : Self.pad + spanX * CGFloat(slot) / CGFloat(slotCount - 1)
        let y = laneCount <= 1 ? Self.pad + spanY / 2 : Self.pad + spanY * CGFloat(lane) / CGFloat(laneCount - 1)
        return CGRect(x: x, y: y, width: s.width, height: s.height)
    }

    public func rect(_ n: Mason_V1_GraphNode) -> CGRect { rect(slot: Int(n.slot), lane: Int(n.lane)) }

    /// Thin edges: a segment between the two rects' centres (an arc is a straight segment here).
    public func segments(of view: TaskGraphView) -> [(CGPoint, CGPoint)] {
        var rects: [UInt64: CGRect] = [:]
        for n in view.nodes { rects[n.id] = rect(n) }
        return view.edges.compactMap { e in
            guard let a = rects[e.from], let b = rects[e.to] else { return nil }
            return (CGPoint(x: a.midX, y: a.midY), CGPoint(x: b.midX, y: b.midY))
        }
    }
}

extension TaskGraphView {
    /// The slot to bring into view when the page opens: the first running card, else the first
    /// card after the Queued zone (the zone titled "Queued"), else the first card.
    public var openingSlot: Int? {
        if let n = nodes.filter({ $0.status == "running" }).min(by: { $0.slot < $1.slot }) { return Int(n.slot) }
        if let q = zones.first(where: { $0.title == "Queued" }),
           let n = nodes.filter({ $0.slot > q.lastSlot }).min(by: { $0.slot < $1.slot }) { return Int(n.slot) }
        return nodes.map { Int($0.slot) }.min()
    }
}
