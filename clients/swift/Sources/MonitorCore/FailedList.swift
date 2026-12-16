// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The Failed page's list (#2986): one item per failed task, with what the task page would show
/// first for it. The Compose client has the same rules (`FailedList.kt`).
extension MonitorModel {
    /// The failed tasks on the Failed page, in the daemon's order. A task drops out once the
    /// daemon stops listing it (it left Failed).
    public var failedItems: [Mason_V1_AttentionItem] { home?.failed ?? [] }
}

public enum FailedItemPage {
    /// What the page shows for one failed task: the same choice as the task page.
    public static func choose(_ item: Mason_V1_AttentionItem) -> FailedPage {
        FailedPage.choose(hasCard: item.hasCard, diagnosing: item.diagnosing, actions: item.task.allowedActions)
    }

    /// "failed 3 min ago".
    public static func ago(_ item: Mason_V1_AttentionItem, now: UInt64) -> String {
        "failed \(Format.duration(ms: item.task.inState(now: now))) ago"
    }
}
