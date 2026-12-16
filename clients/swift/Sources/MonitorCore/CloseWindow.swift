// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// A Close window the owner pressed: the project and how many tasks its next group holds.
public struct CloseWindowAsk: Equatable, Sendable {
    public let project: String
    public let tasks: Int

    public init(project: String, tasks: Int) {
        self.project = project
        self.tasks = tasks
    }

    /// The one-line confirm shown before anything is sent. Unlike Land now, the group keeps its
    /// tests: nothing is skipped and no debt is left.
    public var confirmText: String {
        "Start landing \(tasks == 1 ? "this task" : "these \(tasks) tasks") now, with \(tasks == 1 ? "its" : "their") tests, without waiting for the window?"
    }
}

extension MonitorModel {
    /// Close window is the owner's, on a device that can act (the rule of Land now), and only
    /// where the daemon offers it on the group.
    public func canCloseWindow(_ g: LandingCards.PlannedGroupRows) -> Bool {
        canAct && g.canCloseWindow
    }

    /// What the button says while its command is pending; nil when none is.
    public func closeWindowLabel(project: String) -> String? {
        pendingLabel(kind: "close_window", name: project)
    }

    public func askCloseWindow(project: String, tasks: Int) { closeWindowAsk = CloseWindowAsk(project: project, tasks: tasks) }

    public func cancelCloseWindow() { closeWindowAsk = nil }

    public func confirmCloseWindow() {
        guard let a = closeWindowAsk else { return }
        closeWindowAsk = nil
        closeWindow(a.project)
    }
}
