// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The layout picker's values; the raw value is what `Subscribe.graph_layout` carries.
public enum TaskGraphLayoutChoice: String, CaseIterable, Sendable {
    case auto, timeline, board

    public var title: String { rawValue.prefix(1).uppercased() + rawValue.dropFirst() }
}

/// Task #2145: the task graph page's card size and orientation, kept in the preferences.
extension MonitorModel {
    public enum GraphKeys {
        /// The older card scale; read until the card size is first changed.
        public static let scale = "taskGraph.scale"
        public static let vertical = "taskGraph.vertical"
        /// The layout choice (#2756): `auto`, `timeline` or `board`.
        public static let layout = "taskGraph.layout"
    }

    /// The layout the page asks the daemon for; `auto` when none was kept or the value is unknown.
    public var taskGraphLayout: TaskGraphLayoutChoice {
        _ = prefsRevision
        return TaskGraphLayoutChoice(rawValue: prefs.string(GraphKeys.layout) ?? "") ?? .auto
    }

    /// Keeps the choice and sends the subscription again, so the daemon lays the graph out anew.
    public func setTaskGraphLayout(_ choice: TaskGraphLayoutChoice) {
        guard choice != taskGraphLayout else { return }
        prefs.setString(choice.rawValue, for: GraphKeys.layout)
        prefsRevision &+= 1
        subscribe?()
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
