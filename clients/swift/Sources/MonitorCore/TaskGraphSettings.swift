// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Task #2145: the task graph page's card size and orientation, kept in the preferences.
extension MonitorModel {
    enum GraphKeys {
        static let scale = "taskGraph.scale"
        static let vertical = "taskGraph.vertical"
    }

    /// The card size multiplier, one of `TaskGraphGeometry.scaleSteps` (1 when none was kept).
    public var taskGraphScale: Double {
        _ = prefsRevision
        return TaskGraphGeometry.nearestScale(prefs.double(GraphKeys.scale) ?? 1)
    }

    /// Whether the graph is drawn vertically (slots top to bottom).
    public var taskGraphVertical: Bool {
        _ = prefsRevision
        return prefs.bool(GraphKeys.vertical) ?? false
    }

    /// Whether "+" (`up`) or "-" has a next step.
    public func canStepTaskGraphScale(up: Bool) -> Bool {
        let s = taskGraphScale
        return TaskGraphGeometry.steppedScale(s, by: up ? 1 : -1) != s
    }

    /// Steps the card size up or down one step; nothing happens at an end.
    public func stepTaskGraphScale(up: Bool) {
        prefs.setDouble(TaskGraphGeometry.steppedScale(taskGraphScale, by: up ? 1 : -1), for: GraphKeys.scale)
        prefsRevision &+= 1
    }

    /// Switches between horizontal and vertical.
    public func toggleTaskGraphVertical() {
        prefs.setBool(!taskGraphVertical, for: GraphKeys.vertical)
        prefsRevision &+= 1
    }
}
