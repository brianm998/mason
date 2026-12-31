// SPDX-License-Identifier: GPL-3.0-or-later

/// Horizontal placement of the pipeline graph: how wide the canvas is and how far to shift
/// the drawing right so back-edge curves and their labels are never clipped on the left and
/// the graph is centered when the viewport is wider than it. View-only: layout coordinates
/// (and the Move op) never include this offset.
public enum GraphLayout {
    public static let nodeW = 170.0
    public static let labelReach = 100.0
    public static let bulge = 70.0
    public static let pad = 60.0
    public static let minWidth = 700.0

    public struct BackEdge: Equatable {
        public var fromX: Double
        public var toX: Double
        public var labeled: Bool
        public init(fromX: Double, toX: Double, labeled: Bool) { self.fromX = fromX; self.toX = toX; self.labeled = labeled }
    }

    public struct Horizontal: Equatable {
        public var width: Double
        public var dx: Double
        public var left: Double
        public var right: Double
    }

    public static func horizontal(nodeXs: [Double], backEdges: [BackEdge], viewport: Double) -> Horizontal {
        var left = nodeXs.min() ?? 0
        var right = (nodeXs.max() ?? 0) + nodeW
        for b in backEdges {
            left = min(left, b.fromX - bulge, b.toX - bulge)
            if b.labeled { left = min(left, b.fromX - labelReach) }
        }
        right = max(right, left)
        let width = max(minWidth, viewport, right - left + 2 * pad)
        let dx = max(pad - left, (width - (right + left)) / 2)
        return Horizontal(width: width, dx: dx, left: left, right: right)
    }

    public struct Point: Equatable {
        public var x: Double
        public var y: Double
        public init(x: Double, y: Double) { self.x = x; self.y = y }
    }

    /// A sparkline's points in a `width` x `height` box: x spread evenly, y scaled by the largest value
    /// (0 at the bottom), a flat baseline when every value is 0. Fewer than 2 values: none.
    public static func sparkline(_ values: [UInt32], width: Double, height: Double) -> [Point] {
        guard values.count > 1 else { return [] }
        let top = Double(values.max() ?? 0)
        let step = width / Double(values.count - 1)
        return values.enumerated().map { i, v in
            Point(x: step * Double(i), y: top == 0 ? height : height * (1 - Double(v) / top))
        }
    }

    /// The points of a graph with a fixed scale in a `width` x `height` box: each sample's x is a
    /// place from 0 to 1 across the width, its y a value from 0 (the bottom) to `top` (the top),
    /// clamped to that range. Unlike `sparkline`, a small value stays small.
    public static func fixedScale(_ samples: [Point], top: Double, width: Double, height: Double) -> [Point] {
        guard top > 0 else { return [] }
        return samples.map {
            Point(x: width * min(max($0.x, 0), 1), y: height * (1 - min(max($0.y, 0), top) / top))
        }
    }
}
