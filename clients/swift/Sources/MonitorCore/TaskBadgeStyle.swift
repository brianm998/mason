// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// How a task health badge (#2206) is drawn, apart from any view: which icon, which colour class,
/// and what is spoken. `nil` when the daemon sent no badge.
public struct TaskBadgeStyle: Equatable, Sendable {
    public enum Level: Equatable, Sendable {
        /// Amber.
        case warn
        /// Red.
        case act
        /// Gray; also what an unknown level is, so a held task is never drawn as a warning.
        case info
    }

    /// SF Symbol name (the Compose client copies the choice).
    public let symbol: String
    public let level: Level
    /// The number of problems when there is more than one (the badge shows it instead of the icon).
    public let count: Int?
    public let text: String
    public let detail: String

    public init?(_ b: Mason_V1_TaskBadge?) {
        guard let b, !b.kind.isEmpty else { return nil }
        symbol = TaskBadgeStyle.symbol(kind: b.kind)
        level = TaskBadgeStyle.level(b.level)
        count = b.also.isEmpty ? nil : b.also.count + 1
        text = b.text
        detail = b.detail
    }

    public static func symbol(kind: String) -> String {
        switch kind {
        case "quiet": return "zzz"
        case "waiting_long": return "hourglass"
        case "slow": return "clock"
        case "circling": return "repeat"
        case "needs_you": return "questionmark.bubble"
        case "held": return "pause"
        default: return "exclamationmark"
        }
    }

    public static func level(_ s: String) -> Level {
        switch s {
        case "warn": return .warn
        case "act": return .act
        default: return .info
        }
    }

    /// Diameter and overlap at card scale 1, in points: the circle sits half outside the corner.
    public static let diameter: CGFloat = 12

    /// Appended to a card's or row's accessibility label; empty when there is no badge.
    public var spoken: String { detail.isEmpty ? text : "\(text). \(detail)" }

    /// The hover panel's lead lines: text, then detail when there is some.
    public var hoverLines: [String] { detail.isEmpty ? [text] : [text, detail] }
}
