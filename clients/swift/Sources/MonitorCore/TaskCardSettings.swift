// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import Foundation

/// Task #2216: the size of the shared task card, kept in the preferences under a key per view.
extension MonitorModel {
    static func taskCardKey(_ view: String) -> String { "taskCard.size.\(view)" }

    /// The view's card size: S when none was kept; `legacyScaleKey` names an older scale preference
    /// that stands in until the new key is written.
    public func taskCardSize(view: String, legacyScaleKey: String? = nil, fallback: TaskCardSize = .s) -> TaskCardSize {
        _ = prefsRevision
        if let n = prefs.string(Self.taskCardKey(view)), let s = TaskCardSize(name: n) { return s }
        if let k = legacyScaleKey, let d = prefs.double(k) { return TaskCardSize(legacyScale: d) }
        return fallback
    }

    /// Whether "+" (`up`) or "-" has a next size in this view.
    public func canStepTaskCardSize(view: String, up: Bool, legacyScaleKey: String? = nil, fallback: TaskCardSize = .s) -> Bool {
        let s = taskCardSize(view: view, legacyScaleKey: legacyScaleKey, fallback: fallback)
        return s.stepped(by: up ? 1 : -1) != s
    }

    /// Steps the view's card size up or down one size; nothing happens at an end.
    public func stepTaskCardSize(view: String, up: Bool, legacyScaleKey: String? = nil, fallback: TaskCardSize = .s) {
        let s = taskCardSize(view: view, legacyScaleKey: legacyScaleKey, fallback: fallback)
        prefs.setString(s.stepped(by: up ? 1 : -1).name, for: Self.taskCardKey(view))
        prefsRevision &+= 1
    }
}

/// Task #2219: the card grid of the stage pages and the Landed page.
public enum TaskCardGrid {
    /// The gap between cards, both ways.
    public static let gap: CGFloat = 12
    /// The preference view key of a stage page ("cards.section.queued").
    public static func sectionView(_ name: String) -> String { "cards.section.\(name)" }
    public static let landedView = "cards.landed"
    /// The preference view key of one of Home's stage lists ("cards.home.developing").
    public static func homeView(_ state: String) -> String { "cards.home.\(state)" }
    public static let homeDefault: TaskCardSize = .s
    public static let sectionDefault: TaskCardSize = .m
    public static let landedDefault: TaskCardSize = .s

    /// How many cards of `size` fit a row of `width` points with the gap between them (at least 1).
    public static func columns(width: CGFloat, size: TaskCardSize) -> Int {
        guard width.isFinite, width > 0 else { return 1 }
        return max(1, Int(((width + gap) / (size.box.width + gap)).rounded(.down)))
    }
}
