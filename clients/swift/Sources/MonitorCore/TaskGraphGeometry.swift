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
    /// The daemon's edge kind: empty for a blocker, `hold` for a file hold (#2253).
    public var kind: String = ""

    /// A file hold: the waiting task holds back until the other lands, and the hold lapses by
    /// itself, so it is drawn dashed rather than as a dependency.
    public var isHold: Bool { kind == GraphEdgeKind.hold }

    /// A diagnosis wait: the failed task retries by itself when the other lands; drawn dotted.
    public var isWait: Bool { kind == GraphEdgeKind.wait }
}

/// The edge kinds the daemon sends in `GraphEdge.kind`.
public enum GraphEdgeKind {
    /// A blocker: the waiting task needs the other.
    public static let blocker = ""
    /// A file hold: the waiting task waits for the other to land because both change a file.
    public static let hold = "hold"
    /// A diagnosis wait: the failed task is retried when the other lands.
    public static let wait = "wait"
}

/// The geometry of the task graph, from the daemon's `slot`, `lane` and `arc`: no layout decision
/// is made here. A card is about 96 x 44 pt; slots are a card plus 12 pt apart, lanes a card plus
/// 20 pt apart, at every card size (the gaps never scale), with a heading row for the zone names on top.
public struct TaskGraphGeometry: Equatable, Sendable {
    public static let cardWidth: CGFloat = 96
    public static let cardHeight: CGFloat = 44
    public static let slotGap: CGFloat = 12
    public static let laneGap: CGFloat = 20
    public static let slotPitch: CGFloat = cardWidth + slotGap
    public static let lanePitch: CGFloat = cardHeight + laneGap
    public static let margin: CGFloat = 8
    /// The text of a heading cell ("Developing 3"): room for two lines, so a name wraps and is never cut.
    public static let headingTextHeight: CGFloat = 34
    /// The state icon above the heading text (the 20 pt small mascot icon) and the gap under it.
    public static let headingIconHeight: CGFloat = 20
    public static let headingIconGap: CGFloat = 2
    /// The row of zone headings above the lanes: icon, gap, then the text line.
    public static let headingHeight: CGFloat = headingIconHeight + headingIconGap + headingTextHeight
    /// How far an arc's highest point is above the top of its lane; less than `laneGap`, so an arc stays in the gap.
    public static let arcRise: CGFloat = 14
    public static let arrowLength: CGFloat = 8
    public static let arrowHalfWidth: CGFloat = 4

    /// Width of the column at the left that holds the priority band labels.
    public static let bandGutterWidth: CGFloat = 56

    /// The board layout's gutter for group labels: the column at the left (horizontal), or the row above the strips (vertical).
    public static let groupGutterWidth: CGFloat = 132
    public static let groupHeaderHeight: CGFloat = 44

    /// The width of the column at the left of a vertical graph that holds the zone headings.
    public static let headingColumnWidth: CGFloat = 120
    /// The height of the row above a vertical graph that holds the band labels.
    public static let bandHeaderHeight: CGFloat = 22

    /// A card's inner layout (#2173): the text column on top, the bar block under it, never sharing
    /// a pixel. Heights in points at the card's own scale; text sizes do not scale.
    public static let cardTopPad: CGFloat = 4
    /// The padding under the bar, at every card size.
    public static let cardBottomPad: CGFloat = 5
    public static let keyLineHeight: CGFloat = 13
    /// A title, status or project line plus the 1 pt gap above it.
    public static let textLineHeight: CGFloat = 13
    public static let countLineHeight: CGFloat = 11

    /// The bar block: the count line when shown, 1 pt, the bar, and the padding under it.
    public static func barBlockHeight(scale: Double, hasCount: Bool) -> CGFloat {
        let s = CGFloat(scale)
        return (hasCount ? countLineHeight + 1 : 0) + GraphProgressBar.height * s + cardBottomPad
    }

    /// The room the text column has: the card, less the top padding and the bar block.
    public static func textColumnHeight(scale: Double, hasCount: Bool) -> CGFloat {
        cardHeight * CGFloat(scale) - cardTopPad - barBlockHeight(scale: scale, hasCount: hasCount)
    }

    /// What of a card's text fits. Lines are cut in the order status text, title lines (down to
    /// none); the key line (key and project) always stays.
    public struct CardLayout: Equatable, Sendable {
        public var titleLines: Int
        public var showStatus: Bool
        /// The height the shown text needs.
        public var textHeight: CGFloat {
            keyLineHeight + textLineHeight * CGFloat(titleLines + (showStatus ? 1 : 0))
        }
    }

    /// The frames of a card's text lines and, when shown, the count line, in card coordinates, as
    /// the card lays them out: text from the top, the count line at the top of the bar block.
    public static func textFrames(scale: Double, layout: CardLayout, hasCount: Bool) -> [CGRect] {
        let w = cardWidth * CGFloat(scale)
        var y = cardTopPad
        var out = [CGRect(x: 6, y: y, width: w - 20, height: keyLineHeight)]
        y += keyLineHeight
        for _ in 0..<(layout.titleLines + (layout.showStatus ? 1 : 0)) {
            out.append(CGRect(x: 6, y: y + 1, width: w - 20, height: textLineHeight - 1))
            y += textLineHeight
        }
        if hasCount {
            let top = cardHeight * CGFloat(scale) - barBlockHeight(scale: scale, hasCount: true)
            out.append(CGRect(x: 6, y: top, width: w - 12, height: countLineHeight))
        }
        return out
    }

    /// How many lines a title needs at this scale, estimated at about 5.3 pt a character.
    public static func titleLinesNeeded(_ title: String, scale: Double) -> Int {
        let perLine = max(1, Int((cardWidth * CGFloat(scale) - 20) / 5.3))
        return max(1, (title.count + perLine - 1) / perLine)
    }

    public static func cardLayout(scale: Double, titleLines: Int, hasStatus: Bool, hasCount: Bool) -> CardLayout {
        // At scale 1 and below the title is one line; larger cards let it wrap.
        var l = CardLayout(titleLines: scale > 1 ? max(1, titleLines) : min(1, max(1, titleLines)), showStatus: hasStatus && scale > 1)
        let room = textColumnHeight(scale: scale, hasCount: hasCount)
        if l.textHeight > room { l.showStatus = false }
        while l.titleLines > 0 && l.textHeight > room { l.titleLines -= 1 }
        return l
    }

    /// The card sizes the - and + buttons step through (1 is the original size).
    public static let scaleSteps: [Double] = [0.75, 1, 1.25, 1.5, 2, 2.5, 3]

    /// The step nearest `s` (1 for a value that is not a number).
    public static func nearestScale(_ s: Double) -> Double {
        guard s.isFinite else { return 1 }
        return scaleSteps.min(by: { abs($0 - s) < abs($1 - s) }) ?? 1
    }

    /// The next step up (`by: 1`) or down (`by: -1`); the same step at an end.
    public static func steppedScale(_ s: Double, by d: Int) -> Double {
        let i = scaleSteps.firstIndex(of: nearestScale(s)) ?? 1
        return scaleSteps[min(max(i + d, 0), scaleSteps.count - 1)]
    }

    public let slotCount: Int
    public let laneCount: Int
    /// Room for band labels: at the left when horizontal, above the columns when vertical
    /// (0 when the view has no bands).
    public let gutter: CGFloat
    /// The inner part of `gutter` that holds the board's group labels, after the band labels' own
    /// column (0: the gutter is one kind of label's, whole).
    public let groupGutter: CGFloat
    /// Whether a trailing "Landed N >" heading cell follows the last slot.
    public let landedCell: Bool
    /// Card size is multiplied by this; text sizes, gaps, arc rise and arrowheads are not.
    public let scale: CGFloat
    /// Slots run top to bottom and lanes left to right (the transpose of the default).
    public let vertical: Bool
    /// The card's box: from the card size when one is given, else the original box times `scale`.
    public let cardBox: CGSize
    /// The text zoom (the theme's scale): the heading icon, its text and its column grow with it.
    public let textZoom: CGFloat

    public init(slotCount: Int, laneCount: Int, gutter: CGFloat = 0, groupGutter: CGFloat = 0, landedCell: Bool = false,
                scale: Double = 1, vertical: Bool = false, textZoom: Double = 1, size: TaskCardSize? = nil) {
        self.textZoom = CGFloat(max(textZoom, 0.5))
        self.slotCount = max(slotCount, 0)
        self.laneCount = max(laneCount, 0)
        self.gutter = max(gutter, 0)
        self.groupGutter = min(max(groupGutter, 0), max(gutter, 0))
        self.landedCell = landedCell
        let sc = CGFloat(Self.nearestScale(scale))
        self.scale = sc
        self.cardBox = size?.box(zoom: textZoom) ?? CGSize(width: Self.cardWidth * sc, height: Self.cardHeight * sc)
        self.vertical = vertical
    }

    public init(_ view: TaskGraphView, scale: Double = 1, vertical: Bool = false, textZoom: Double = 1, size: TaskCardSize? = nil) {
        var slots = 0, lanes = 0
        for n in view.nodes { slots = max(slots, Int(n.slot) + 1); lanes = max(lanes, Int(n.lane) + 1) }
        for z in view.zones { slots = max(slots, Int(z.lastSlot) + 1) }
        for b in view.bands { lanes = max(lanes, Int(b.lastLane) + 1) }
        for g in view.groups { lanes = max(lanes, Int(g.lastLane) + 1) }
        let board = !view.groups.isEmpty
        let bandPart = view.bands.isEmpty ? 0 : (vertical ? Self.bandHeaderHeight : Self.bandGutterWidth)
        let groupPart = board ? (vertical ? Self.groupHeaderHeight : Self.groupGutterWidth) : 0
        self.init(slotCount: slots, laneCount: lanes,
                  gutter: bandPart + groupPart, groupGutter: groupPart,
                  landedCell: view.landedCount > 0, scale: scale, vertical: vertical, textZoom: textZoom, size: size)
    }

    // The scaled sizes.
    public var cardW: CGFloat { cardBox.width }
    public var cardH: CGFloat { cardBox.height }
    public var cardSize: CGSize { CGSize(width: cardW, height: cardH) }

    /// The stacked heading (icon, gap, two text lines) at this text zoom, and the heading column's width.
    public var headingBlockHeight: CGFloat { Self.headingHeight * textZoom }
    public var headingColumnWidthScaled: CGFloat { Self.headingColumnWidth * textZoom }

    /// Distance between slot origins / lane origins, along their own axis.
    public var slotStep: CGFloat { (vertical ? max(cardH, headingBlockHeight) : cardW) + Self.slotGap }
    private var laneStep: CGFloat { (vertical ? cardW : cardH) + Self.laneGap }

    /// Where the cards start across the slot axis' perpendicular: lane 0's origin. Horizontal: under
    /// the heading row, with room for an arc above. Vertical: right of the heading column, with
    /// room for an arc to the left.
    private var laneOrigin: CGFloat {
        vertical ? Self.margin + headingColumnWidthScaled + Self.arcRise : Self.margin + headingBlockHeight + Self.arcRise
    }

    /// Where slot 0 starts: after the band gutter (horizontal) or the band label row (vertical).
    private var slotOrigin: CGFloat { Self.margin + gutter }

    public func cardRect(slot: Int, lane: Int) -> CGRect {
        let a = slotOrigin + CGFloat(slot) * slotStep
        let b = laneOrigin + CGFloat(lane) * laneStep
        return vertical ? CGRect(x: b, y: a, width: cardW, height: cardH)
                        : CGRect(x: a, y: b, width: cardW, height: cardH)
    }

    /// The slot nearest the origin of a graph scrolled `offset` along its slot axis.
    public func slot(atOrigin offset: CGFloat) -> Int {
        let slot = ((offset - slotOrigin) / slotStep).rounded()
        return min(max(Int(slot), 0), max(slotCount - 1, 0))
    }

    public func cardRect(_ n: Mason_V1_GraphNode) -> CGRect { cardRect(slot: Int(n.slot), lane: Int(n.lane)) }

    public var canvasSize: CGSize {
        let cols = slotCount + (landedCell ? 1 : 0)
        let slotExtent = cols == 0 ? 0 : CGFloat(cols) * slotStep - Self.slotGap
        let laneExtent = laneCount == 0 ? 0 : CGFloat(laneCount) * laneStep - Self.laneGap
        if vertical {
            return CGSize(width: laneOrigin + laneExtent + Self.margin, height: slotOrigin + slotExtent + Self.margin)
        }
        return CGSize(width: slotOrigin + slotExtent + Self.margin, height: laneOrigin + laneExtent + Self.margin)
    }

    /// How thick the pinned state-label strip is, measured from the canvas edge: the heading column
    /// (vertical) or the heading row (horizontal), with the margin.
    public var headingStripExtent: CGFloat {
        Self.margin + (vertical ? headingColumnWidthScaled : headingBlockHeight)
    }

    /// How thick the pinned band-label strip is: the band label row (vertical) or the gutter
    /// (horizontal), with the margin; zero when there are no bands.
    public var bandStripExtent: CGFloat { gutter > 0 ? Self.margin + gutter : 0 }

    /// Where the pinned state labels' first cell sits in the canvas' own coordinates when the graph
    /// is scrolled by `scroll`: `margin`, plus the scroll offset on the free axis (down for the
    /// heading column, sideways for the heading row) and none on the other.
    public func pinnedHeadingOrigin(scroll: CGPoint) -> CGPoint {
        vertical ? CGPoint(x: Self.margin, y: Self.margin + scroll.y) : CGPoint(x: Self.margin + scroll.x, y: Self.margin)
    }

    /// The same for the band labels, which sit on the other edge: the free axis is the other one.
    public func pinnedBandLabelOrigin(scroll: CGPoint) -> CGPoint {
        vertical ? CGPoint(x: Self.margin + scroll.x, y: Self.margin) : CGPoint(x: Self.margin, y: Self.margin + scroll.y)
    }

    /// How far a pinned layer's canvas-position cells move on screen to stay level: back by the scroll
    /// offset on the layer's free axis, not at all on the other.
    public func pinnedShift(scroll: CGPoint, headings: Bool) -> CGPoint {
        let alongY = headings == vertical
        return alongY ? CGPoint(x: 0, y: -scroll.y) : CGPoint(x: -scroll.x, y: 0)
    }

    /// The heading cell of a zone: its slots' width in the heading row (horizontal), or its slots'
    /// height in the heading column (vertical).
    public func zoneRect(first: Int, last: Int) -> CGRect {
        let a = cardRect(slot: first, lane: 0), b = cardRect(slot: last, lane: 0)
        if vertical {
            return CGRect(x: Self.margin, y: a.minY, width: headingColumnWidthScaled,
                          height: b.minY + max(cardH, headingBlockHeight) - a.minY)
        }
        return CGRect(x: a.minX, y: Self.margin, width: b.maxX - a.minX, height: headingBlockHeight)
    }

    /// The trailing "Landed N >" heading cell: one slot after the last (to the right, or at the bottom).
    public var landedRect: CGRect {
        let a = cardRect(slot: slotCount, lane: 0)
        if vertical {
            return CGRect(x: Self.margin, y: a.minY, width: headingColumnWidthScaled, height: headingBlockHeight)
        }
        return CGRect(x: a.minX, y: Self.margin, width: cardW, height: headingBlockHeight)
    }

    /// The thickness of the band label column (horizontal) or row (vertical): the whole gutter, less
    /// the group labels' share on a board.
    public var bandLabelExtent: CGFloat { groupGutter > 0 ? gutter - groupGutter : gutter }

    /// The thickness of the group label column or row, and where it starts inside the gutter.
    public var groupLabelExtent: CGFloat { groupGutter > 0 ? groupGutter : gutter }

    /// The label cell of a band: the gutter at the left of its first lane, or the row above its column.
    /// A board band spans up to `lastLane` (the timeline's covers its first lane only).
    public func bandLabelRect(firstLane: Int, lastLane: Int? = nil) -> CGRect {
        let a = cardRect(slot: 0, lane: firstLane)
        let b = cardRect(slot: 0, lane: lastLane ?? firstLane)
        if vertical {
            return CGRect(x: a.minX, y: Self.margin, width: b.maxX - a.minX, height: bandLabelExtent)
        }
        return CGRect(x: Self.margin, y: a.minY, width: bandLabelExtent - Self.slotGap / 2, height: b.maxY - a.minY)
    }

    /// The label cell of a board group: like a band's, but as wide as the group gutter, after the
    /// band label column when the view has both.
    public func groupLabelRect(firstLane: Int, lastLane: Int? = nil) -> CGRect {
        let a = cardRect(slot: 0, lane: firstLane)
        let b = cardRect(slot: 0, lane: lastLane ?? firstLane)
        let inset = gutter - groupLabelExtent
        if vertical {
            return CGRect(x: a.minX, y: Self.margin + inset, width: b.maxX - a.minX, height: groupLabelExtent - Self.slotGap / 2)
        }
        return CGRect(x: Self.margin + inset, y: a.minY, width: groupLabelExtent - Self.slotGap / 2, height: b.maxY - a.minY)
    }

    /// How thick a band rule is, against the group rules' 1 pt.
    public static let bandRuleThickness: CGFloat = 2

    /// The rule above a board band (left of it when vertical): the whole canvas across, through the
    /// band and group label columns.
    public func bandRuleRect(firstLane: Int) -> CGRect {
        let m = Self.margin, t = Self.bandRuleThickness
        if vertical {
            return CGRect(x: bandSeparatorX(firstLane: firstLane) - t / 2, y: m, width: t, height: canvasSize.height - 2 * m)
        }
        return CGRect(x: m, y: bandSeparatorY(firstLane: firstLane) - t / 2, width: canvasSize.width - 2 * m, height: t)
    }

    /// The rule above a group (left of it when vertical): it starts at the group label column.
    public func groupRuleRect(firstLane: Int) -> CGRect {
        let m = Self.margin, inset = gutter - groupLabelExtent
        if vertical {
            return CGRect(x: groupSeparatorX(firstLane: firstLane), y: m + inset, width: 1, height: canvasSize.height - 2 * m - inset)
        }
        return CGRect(x: m + inset, y: groupSeparatorY(firstLane: firstLane), width: canvasSize.width - 2 * m - inset, height: 1)
    }

    /// Horizontal: the y of the separator above a group, the middle of the gap above its first lane.
    public func groupSeparatorY(firstLane: Int) -> CGFloat { bandSeparatorY(firstLane: firstLane) }

    /// Vertical: the x of the separator left of a group's columns.
    public func groupSeparatorX(firstLane: Int) -> CGFloat { bandSeparatorX(firstLane: firstLane) }

    /// Horizontal: the y of the separator above a band, the middle of the gap above its first lane.
    public func bandSeparatorY(firstLane: Int) -> CGFloat { cardRect(slot: 0, lane: firstLane).minY - Self.laneGap / 2 }

    /// Vertical: the x of the separator left of a band's column.
    public func bandSeparatorX(firstLane: Int) -> CGFloat { cardRect(slot: 0, lane: firstLane).minX - Self.laneGap / 2 }

    /// Horizontal: the x of the separator between a zone and the slot before it.
    public func separatorX(beforeSlot slot: Int) -> CGFloat { cardRect(slot: slot, lane: 0).minX - Self.slotGap / 2 }

    /// Vertical: the y of that separator.
    public func separatorY(beforeSlot slot: Int) -> CGFloat { cardRect(slot: slot, lane: 0).minY - Self.slotGap / 2 }

    /// The path of an edge between the blocker `from` and the waiting task `to`: it starts at the
    /// waiting task and the arrowhead points into the blocker.
    public func edge(from: CGRect, to: CGRect, arc: Bool) -> GraphEdgePath {
        if arc {
            if vertical {
                let s = CGPoint(x: to.minX, y: to.midY), e = CGPoint(x: from.minX, y: from.midY)
                let c = CGPoint(x: min(s.x, e.x) - Self.arcRise * 2, y: (s.y + e.y) / 2)
                return arrow(start: s, end: e, control: c, heading: CGPoint(x: e.x - c.x, y: e.y - c.y))
            }
            let s = CGPoint(x: to.midX, y: to.minY), e = CGPoint(x: from.midX, y: from.minY)
            let c = CGPoint(x: (s.x + e.x) / 2, y: min(s.y, e.y) - Self.arcRise * 2)
            return arrow(start: s, end: e, control: c, heading: CGPoint(x: e.x - c.x, y: e.y - c.y))
        }
        let s: CGPoint, e: CGPoint
        // The axis the slots run along is tried first, so a facing pair joins its facing sides.
        let beforeX = from.maxX <= to.minX, afterX = to.maxX <= from.minX
        let beforeY = from.maxY <= to.minY, afterY = to.maxY <= from.minY
        if vertical && beforeY {
            s = CGPoint(x: to.midX, y: to.minY); e = CGPoint(x: from.midX, y: from.maxY)
        } else if vertical && afterY {
            s = CGPoint(x: to.midX, y: to.maxY); e = CGPoint(x: from.midX, y: from.minY)
        } else if beforeX {
            s = CGPoint(x: to.minX, y: to.midY); e = CGPoint(x: from.maxX, y: from.midY)
        } else if afterX {
            s = CGPoint(x: to.maxX, y: to.midY); e = CGPoint(x: from.minX, y: from.midY)
        } else if beforeY {
            s = CGPoint(x: to.midX, y: to.minY); e = CGPoint(x: from.midX, y: from.maxY)
        } else {
            s = CGPoint(x: to.midX, y: to.maxY); e = CGPoint(x: from.midX, y: from.minY)
        }
        return arrow(start: s, end: e, control: nil, heading: CGPoint(x: e.x - s.x, y: e.y - s.y))
    }

    private func arrow(start: CGPoint, end: CGPoint, control: CGPoint?, heading: CGPoint) -> GraphEdgePath {
        let len = max((heading.x * heading.x + heading.y * heading.y).squareRoot(), 0.0001)
        let d = CGPoint(x: heading.x / len, y: heading.y / len)
        let base = CGPoint(x: end.x - d.x * Self.arrowLength, y: end.y - d.y * Self.arrowLength)
        let n = CGPoint(x: -d.y, y: d.x)
        return GraphEdgePath(
            start: start, end: end, control: control,
            wingA: CGPoint(x: base.x + n.x * Self.arrowHalfWidth, y: base.y + n.y * Self.arrowHalfWidth),
            wingB: CGPoint(x: base.x - n.x * Self.arrowHalfWidth, y: base.y - n.y * Self.arrowHalfWidth))
    }

    /// The edges of a view that have both ends among its nodes, with the card rects they join.
    public func edges(of view: TaskGraphView) -> [GraphEdgePath] {
        var rects: [UInt64: CGRect] = [:]
        for n in view.nodes { rects[n.id] = cardRect(n) }
        return view.edges.compactMap { e in
            guard let a = rects[e.from], let b = rects[e.to] else { return nil }
            var path = edge(from: a, to: b, arc: e.arc)
            path.kind = e.kind
            return path
        }
    }
}

/// The miniature task graph on Home: the page's graph at the smallest card size, horizontal, in a
/// scroll area of a fixed height (two lanes of xs cards plus the zone headings, at text scale 1).
public enum TaskGraphMini {
    public static let size: TaskCardSize = .xs
    public static let height: CGFloat = 180
    /// Always horizontal, whatever the page's orientation setting is.
    public static let vertical = false

    public static func height(scale: Double) -> CGFloat { height * CGFloat(max(scale, 0.5)) }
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
