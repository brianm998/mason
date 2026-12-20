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
