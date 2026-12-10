// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The progress bar along the bottom of a task graph card (#2147), built apart from any view: one
/// segment per progress cell. A percentage is never estimated: a running cell with nothing to
/// measure against is only the track.
public struct GraphProgressBar: Equatable, Sendable {
    public enum Kind: Equatable, Sendable {
        /// Filled in proportion to a real total, or finished.
        case solid
        /// Filled in proportion to a total from past runs (drawn lighter).
        case typical
        /// Only the track: not started, waiting, or nothing to measure.
        case track
    }

    public struct Segment: Equatable, Sendable {
        /// 0...1, how much of the segment is filled.
        public let fraction: Double
        public let kind: Kind
        /// Hairline positions (0...1, between a develop step's todo items); empty elsewhere.
        public var ticks: [Double] = []
        /// The bright edge of a running segment's fill.
        public var tip: Tip?
    }

    /// The live tip of a running segment (#2209): at the edge of the fill (the segment's left edge
    /// when there is no total), flashing when `updatedAtMs` moves and fading over `staleAfterMs`.
    public struct Tip: Equatable, Sendable {
        public let position: Double
        public let updatedAtMs: UInt64
        public let staleAfterMs: UInt64

        /// How long the flash lasts, in ms.
        public static let flashMs: UInt64 = 600

        /// 1 at the update, falling linearly to 0 at `staleAfterMs` (0 when it never updated).
        public func opacity(nowMs: UInt64) -> Double {
            guard updatedAtMs > 0, staleAfterMs > 0 else { return 0 }
            let age = nowMs > updatedAtMs ? nowMs - updatedAtMs : 0
            return max(0, 1 - Double(age) / Double(staleAfterMs))
        }

        /// True for the moment after an update; false under Reduce Motion, where only `opacity` shows.
        public func flashing(nowMs: UInt64, reduceMotion: Bool) -> Bool {
            !reduceMotion && updatedAtMs > 0 && nowMs >= updatedAtMs && nowMs - updatedAtMs < Tip.flashMs
        }
    }

    /// A develop step's todo items split its segment into equal shares; a running check's count
    /// fills the current item's share. Never an estimate: without a count the item is empty.
    static func todoFraction(_ c: ProgressCell) -> Double? {
        let n = c.todo.count
        guard c.step == "develop", n > 0 else { return nil }
        let done = c.todo.filter { $0.status == "done" }.count
        var share = 0.0
        if c.checks.last(where: { $0.result.isEmpty }) != nil, c.todo.contains(where: { $0.status != "done" }),
           let sub = c.subs.first(where: { $0.total > 0 }) {
            share = min(1, Double(sub.done) / Double(sub.total))
        }
        return min(1, (Double(done) + share) / Double(n))
    }

    public let segments: [Segment]
    /// The running cell's count ("212 of 340 tests"), empty when it has none.
    public let countText: String
    /// "develop, running, 3 of 7 plan steps", empty when no cell is running.
    public let spoken: String

    /// Height of the bar and the gap between segments, in points at scale 1.
    public static let height: CGFloat = 4
    public static let gap: CGFloat = 1
    /// From this card scale the running cell's count is written above the bar.
    public static let countFromScale = 1.5

    /// `nil` when the card has no bar: no cells, or a task that is landed, failed or canceled.
    public init?(cells: [ProgressCell], status: String) {
        let tone = GraphTone(status: status)
        guard !cells.isEmpty, tone == .running || tone == .waiting else { return nil }
        segments = cells.map { c in
            var seg: Segment
            switch c.state {
            case .filled: seg = Segment(fraction: 1, kind: .solid)
            case .part:
                switch c.fill {
                case .proportional(let f): seg = Segment(fraction: f, kind: .solid)
                case .typical(let f): seg = Segment(fraction: f, kind: .typical)
                case .outline: seg = Segment(fraction: 0, kind: .track)
                }
                if let f = GraphProgressBar.todoFraction(c) {
                    seg = Segment(fraction: f, kind: .solid)
                    let n = c.todo.count
                    seg.ticks = n > 1 ? (1..<n).map { Double($0) / Double(n) } : []
                }
                if c.updatedAtMs > 0 { seg.tip = Tip(position: seg.kind == .track ? 0 : seg.fraction,
                              updatedAtMs: c.updatedAtMs, staleAfterMs: c.staleAfterMs) }
            default: seg = Segment(fraction: 0, kind: .track)
            }
            return seg
        }
        let run = cells.first { $0.state == .part }
        countText = run?.countText ?? ""
        spoken = run?.spokenLabel ?? ""
    }
}
