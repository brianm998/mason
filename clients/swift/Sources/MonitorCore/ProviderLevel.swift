// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The colour family of an account card in the top bar (task 2188). The view picks the theme's
/// colour for it: `ok` green, `caution` yellow (the theme's slow amber), `error` red (the
/// theme's attention red), `neutral` grey (muted).
public enum ProviderTone: String, Equatable, Sendable {
    case ok, caution, error, neutral
}

/// The daemon's card `level` for an account (task 2186), with what the clients draw for it.
/// An unknown or empty word is `.unknown`, so a newer daemon never leaves a card blank.
public enum ProviderLevel: String, Equatable, Sendable, CaseIterable {
    case ok, low, extra, full, waiting, paused, down
    case notLoggedIn = "not_logged_in"
    case unknown

    public init(word: String) { self = ProviderLevel(rawValue: word) ?? .unknown }

    /// The SF Symbol drawn on the card.
    public var symbol: String {
        switch self {
        case .ok: return "checkmark.circle.fill"
        case .low: return "minus.circle.fill"
        case .extra: return "dollarsign.circle.fill"
        case .full: return "gauge.with.dots.needle.100percent"
        case .waiting: return "clock.fill"
        case .paused: return "pause.circle.fill"
        case .down: return "icloud.slash.fill"
        case .notLoggedIn: return "lock.fill"
        case .unknown: return "questionmark.circle"
        }
    }

    /// The same symbol as one text glyph (the sketch in the task, logs, text-only places).
    public var glyph: String {
        switch self {
        case .ok: return "✓"
        case .low: return "−"
        case .extra: return "$"
        case .full: return "▮"
        case .waiting: return "◷"
        case .paused: return "⏸"
        case .down: return "⚡"
        case .notLoggedIn: return "🔒"
        case .unknown: return "?"
        }
    }

    public var tone: ProviderTone {
        switch self {
        case .ok: return .ok
        case .low, .extra: return .caution
        case .full, .waiting, .paused, .down, .notLoggedIn: return .error
        case .unknown: return .neutral
        }
    }
}

/// One card of the top bar's "LLM providers:" row: the account's label and its level.
public struct ProviderChip: Equatable, Sendable, Identifiable {
    public var id: String { name }
    public var name: String
    public var label: String
    public var level: ProviderLevel
    /// The daemon's sentence for hover; a fallback when it sent none.
    public var levelText: String

    public init(_ p: Mason_V1_ProviderStatus) {
        name = p.name
        label = p.label.isEmpty ? p.name : p.label
        level = ProviderLevel(word: p.level)
        levelText = p.levelText.isEmpty ? Self.fallbackText(level) : p.levelText
    }

    /// "Claude: Can take work: 5-hour 41%, weekly 22%".
    public var accessibilityLabel: String { "\(label): \(levelText)" }

    static func fallbackText(_ l: ProviderLevel) -> String {
        switch l {
        case .ok: return "Can take work."
        case .low: return "Running low."
        case .extra: return "Can take work, but bills extra now."
        case .full: return "Full: all sessions in use."
        case .waiting: return "Waiting for a limit to reset."
        case .paused: return "Paused. Resume it on the LLM Providers page."
        case .down: return "Down: provider not answering."
        case .notLoggedIn: return "Not logged in."
        case .unknown: return "Status unknown: no report from this account yet."
        }
    }

    /// The top bar's cards in the owner's priority order (the same order as the providers page).
    public static func ordered(_ ps: [Mason_V1_ProviderStatus]) -> [ProviderChip] {
        let byName = Dictionary(ps.map { ($0.name, $0) }, uniquingKeysWith: { a, _ in a })
        return ProviderCards.ordered(ps).compactMap { byName[$0.name].map(ProviderChip.init) }
    }
}
