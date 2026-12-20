// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// How the phone task page's bottom bar lays out the task's actions (task 2315).
public enum PhoneActionLayout: Equatable, Sendable {
    /// No owner, or nothing offered: no bar.
    case none
    /// Three or fewer: one button each.
    case buttons([String])
    /// More than three: one Actions menu.
    case menu([String])
}

public enum PhoneActions {
    /// Largest number of actions drawn as buttons; more collapse into a menu.
    public static let maxButtons = 3

    /// The order the bar shows actions in; others the daemon offers follow in daemon order.
    public static let priority = [
        "approve", "land_now", "retry", "skip_test", "skip_all_tests", "explore_anyway", "revive",
        "undefer", "defer", "diagnose", "open_session", "cancel", "reject", "force",
    ]

    /// Actions that ask before the command is sent.
    public static func isDestructive(_ action: String) -> Bool {
        ["cancel", "reject", "force", "skip_all_tests"].contains(action)
    }

    /// `allowed`: the daemon's actions already filtered for the platform; `hidden`: ones the page
    /// draws elsewhere (an answer card, block controls). A viewer gets no bar.
    public static func group(allowed: [String], canAct: Bool, hidden: Set<String> = []) -> PhoneActionLayout {
        guard canAct else { return .none }
        let keep = allowed.filter { !hidden.contains($0) }
        var seen = Set<String>()
        let unique = keep.filter { seen.insert($0).inserted }
        let ranked = priority.filter { unique.contains($0) } + unique.filter { !priority.contains($0) }
        if ranked.isEmpty { return .none }
        return ranked.count <= maxButtons ? .buttons(ranked) : .menu(ranked)
    }
}

/// Swipe actions on a task row in a list.
public enum PhoneSwipe {
    /// Land now and Cancel only, and only when the device can act and the daemon offers them.
    public static func items(canAct: Bool, allowedActions: [String]) -> [TaskMenuItem] {
        guard canAct else { return [] }
        return TaskMenu.items(canAct: canAct, allowedActions: allowedActions).filter { $0 == .landNow || $0 == .cancel }
    }
}

/// The tail of a log: the last lines, and whether the view follows the bottom.
public enum LogTail {
    public static let defaultLimit = 200

    public static func lines(_ all: [String], limit: Int = defaultLimit) -> [String] {
        guard limit > 0 else { return [] }
        return all.count <= limit ? all : Array(all.suffix(limit))
    }
}

/// Follows the log's bottom until the owner scrolls up: the same rule as the chat.
public typealias LogTailFollow = ChatFollow

/// A task's priority as the cards and the task page say it (task 3333).
public enum TaskPriority: String, CaseIterable, Equatable, Sendable {
    case urgent, high, normal, low

    public init?(word: String) { self.init(rawValue: word.lowercased()) }

    /// "Urgent", "High", "Normal", "Low".
    public var label: String { rawValue.prefix(1).uppercased() + rawValue.dropFirst() }

    /// The spoken label: "priority high".
    public var spoken: String { "priority \(rawValue)" }

    /// What a card of `size` says on its key line: nothing for Normal at XS and S, nothing for an
    /// unknown level, and at XS no word (the view draws a mark).
    public static func cardWord(_ priority: String, size: TaskCardSize) -> String? {
        guard let p = TaskPriority(word: priority) else { return nil }
        if size < .m && p == .normal { return nil }
        return p.label
    }

    /// Whether a card of `size` draws the word (XS draws a mark only).
    public static func cardShowsWord(size: TaskCardSize) -> Bool { size >= .s }
}

/// The task page's Priority row.
public enum PriorityRow: Equatable, Sendable {
    /// An older daemon sent no level: no row.
    case hidden
    /// Plain text: landed, canceled, or a viewer.
    case text(TaskPriority)
    /// A menu of the four levels with the current one marked.
    case menu(current: TaskPriority, levels: [TaskPriority])

    public static func make(priority: String, canSet: Bool, isOwner: Bool) -> PriorityRow {
        guard let p = TaskPriority(word: priority) else { return .hidden }
        return canSet && isOwner ? .menu(current: p, levels: TaskPriority.allCases) : .text(p)
    }
}
