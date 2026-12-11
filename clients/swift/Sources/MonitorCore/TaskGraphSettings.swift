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

/// The phone graph's pinch: a finished pinch steps the card size once (never continuously).
public enum TaskGraphPinch {
    /// +1 for a pinch out past 1.25x, -1 for a pinch in below 0.8x, else 0.
    public static func steps(scale: Double) -> Int {
        guard scale.isFinite, scale > 0 else { return 0 }
        if scale > 1.25 { return 1 }
        if scale < 0.8 { return -1 }
        return 0
    }
}
