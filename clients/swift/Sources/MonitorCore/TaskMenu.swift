// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The context menu of a task card or sidebar row, as pure data.
public enum TaskMenuItem: Equatable, Sendable {
    case open, landNow, cancel, copyId, copyLink
    public var title: String {
        switch self {
        case .open: return "Open"
        case .landNow: return "Land now"
        case .cancel: return "Cancel"
        case .copyId: return "Copy id"
        case .copyLink: return "Copy link"
        }
    }
}

public enum TaskMenu {
    /// Open and the two copies always; Land now and Cancel only when the device can act and the
    /// daemon offers the action on this task.
    public static func items(canAct: Bool, allowedActions: [String]) -> [TaskMenuItem] {
        var out: [TaskMenuItem] = [.open]
        if canAct && allowedActions.contains("land_now") { out.append(.landNow) }
        if canAct && allowedActions.contains("cancel") { out.append(.cancel) }
        out += [.copyId, .copyLink]
        return out
    }

    public static func link(id: UInt64) -> String { "mason://task/\(id)" }
}

extension MonitorModel {
    /// Runs a menu item for a task. Land now asks first, like its button.
    public func perform(_ item: TaskMenuItem, task id: UInt64) {
        switch item {
        case .open: go(.task(id))
        case .landNow:
            // The task's own Land now opens the Express list with only that task checked (#2820).
            if let c = landing?.cards.first(where: { $0.items.contains { $0.task == id } }), canExpress(c) {
                askExpress(project: c.project, only: id)
            } else {
                askLandNow(.task(id))
            }
        case .cancel: cancel(id)
        case .copyId: CommandPasteboard.copy(String(id))
        case .copyLink: CommandPasteboard.copy(TaskMenu.link(id: id))
        }
    }
}
