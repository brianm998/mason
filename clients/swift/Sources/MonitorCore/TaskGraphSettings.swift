// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Task #2145: the task graph page's card size and orientation, kept in the preferences.
extension MonitorModel {
    public enum GraphKeys {
        /// The older card scale; read until the card size is first changed.
        public static let scale = "taskGraph.scale"
        public static let vertical = "taskGraph.vertical"
    }

    /// The graph's card size (S when none was kept; an old `taskGraph.scale` maps to the nearest size).
    public var taskGraphSize: TaskCardSize {
        taskCardSize(view: "graph", legacyScaleKey: GraphKeys.scale)
    }

    /// Whether the graph is drawn vertically (slots top to bottom).
    public var taskGraphVertical: Bool {
        _ = prefsRevision
        return prefs.bool(GraphKeys.vertical) ?? false
    }

    /// Switches between horizontal and vertical.
    public func toggleTaskGraphVertical() {
        prefs.setBool(!taskGraphVertical, for: GraphKeys.vertical)
        prefsRevision &+= 1
    }
}
