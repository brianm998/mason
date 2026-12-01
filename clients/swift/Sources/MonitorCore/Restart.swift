// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Restarting a running step throws its work away, so the monitor asks first (decision 1447):
/// there is no one-click Retry on a task in a step.
public struct RestartAsk: Equatable, Sendable {
    public let task: UInt64
    public let state: String
    public let seen: UInt64

    public init(task: UInt64, state: String, seen: UInt64) {
        self.task = task
        self.state = state
        self.seen = seen
    }

    /// The states in which a retry is a restart.
    public static let runningStates: Set<String> = ["exploring", "developing", "testing", "review", "landing"]

    public static func needed(state: String) -> Bool { runningStates.contains(state) }

    public static let title = "Restart this task?"

    /// What the dialog says will be thrown away.
    public var confirmText: String {
        "#\(task) is \(state). Restarting throws away the running step: the agent's session and its progress, and any tests that are running. Commits on the task's branch are kept."
    }
}

extension MonitorModel {
    /// Retry was pressed: a running step is asked about first, anything else is retried at once.
    public func pressRetry(_ task: UInt64, state: String, seen: UInt64) {
        if RestartAsk.needed(state: state) {
            restartAsk = RestartAsk(task: task, state: state, seen: seen)
        } else {
            retry(task, seen: seen)
        }
    }

    public func cancelRestart() { restartAsk = nil }

    /// "Restart" in the dialog: the retry carries the confirmation.
    public func confirmRestart() {
        guard let ask = restartAsk else { return }
        restartAsk = nil
        retry(ask.task, seen: ask.seen, restart: true)
    }
}
