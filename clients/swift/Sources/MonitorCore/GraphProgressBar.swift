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
            switch c.state {
            case .filled: return Segment(fraction: 1, kind: .solid)
            case .part:
                switch c.fill {
                case .proportional(let f): return Segment(fraction: f, kind: .solid)
                case .typical(let f): return Segment(fraction: f, kind: .typical)
                case .outline: return Segment(fraction: 0, kind: .track)
                }
            default: return Segment(fraction: 0, kind: .track)
            }
        }
        let run = cells.first { $0.state == .part }
        countText = run?.countText ?? ""
        spoken = run?.spokenLabel ?? ""
    }
}
