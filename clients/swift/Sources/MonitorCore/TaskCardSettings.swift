// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Task #2216: the size of the shared task card, kept in the preferences under a key per view.
extension MonitorModel {
    static func taskCardKey(_ view: String) -> String { "taskCard.size.\(view)" }

    /// The view's card size: S when none was kept; `legacyScaleKey` names an older scale preference
    /// that stands in until the new key is written.
    public func taskCardSize(view: String, legacyScaleKey: String? = nil) -> TaskCardSize {
        _ = prefsRevision
        if let n = prefs.string(Self.taskCardKey(view)), let s = TaskCardSize(name: n) { return s }
        if let k = legacyScaleKey, let d = prefs.double(k) { return TaskCardSize(legacyScale: d) }
        return .s
    }

    /// Whether "+" (`up`) or "-" has a next size in this view.
    public func canStepTaskCardSize(view: String, up: Bool, legacyScaleKey: String? = nil) -> Bool {
        let s = taskCardSize(view: view, legacyScaleKey: legacyScaleKey)
        return s.stepped(by: up ? 1 : -1) != s
    }

    /// Steps the view's card size up or down one size; nothing happens at an end.
    public func stepTaskCardSize(view: String, up: Bool, legacyScaleKey: String? = nil) {
        let s = taskCardSize(view: view, legacyScaleKey: legacyScaleKey)
        prefs.setString(s.stepped(by: up ? 1 : -1).name, for: Self.taskCardKey(view))
        prefsRevision &+= 1
    }
}
