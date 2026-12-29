// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import Observation

/// Which connection and project the view carrying a task's cells was for: a change of it is a
/// new list, whose values no bar animates to.
public struct ProgressStamp: Equatable, Sendable {
    public var welcome: UInt64
    public var project: String
    public init(welcome: UInt64 = 0, project: String = "") {
        self.welcome = welcome
        self.project = project
    }
}

/// One task's live progress cells, observed apart from the model: a progress message for the task
/// redraws the views that watch this object and nothing else. `nil` means "no live update since
/// the last view": the view's own cells are the truth.
@MainActor
@Observable
public final class TaskProgress {
    public var cells: [ProgressCell]?
    public private(set) var stamp = ProgressStamp()
    public init() {}

    /// An equal stamp is not written, so it redraws nothing.
    func note(_ new: ProgressStamp) {
        if stamp != new { stamp = new }
    }
}

/// Live progress, keyed by task id and kept out of `sidebar` and `taskDetail`, so a StepProgress
/// message never republishes the whole sidebar. A view from the daemon replaces (clears) the
/// entries of the tasks it carries.
@MainActor
public final class ProgressStore {
    private var perTask: [UInt64: TaskProgress] = [:]
    /// The open task page's cells, apart from the sidebar's entry for the same task: each view
    /// clears only its own.
    public let detail = TaskProgress()

    /// The stamp of the sidebar on show.
    private var stamp = ProgressStamp()

    public init() {}

    /// A sidebar is shown: every row's entry takes its stamp.
    func note(_ new: ProgressStamp) {
        guard stamp != new else { return }
        stamp = new
        for e in perTask.values { e.note(new) }
    }

    /// The observable entry for a sidebar row (made on first ask).
    public func entry(_ id: UInt64) -> TaskProgress {
        if let e = perTask[id] { return e }
        let e = TaskProgress()
        e.note(stamp)
        perTask[id] = e
        return e
    }

    /// The live cells for a task, if a progress message set them since its last view.
    public func cells(_ id: UInt64) -> [ProgressCell]? { perTask[id]?.cells }

    /// A new sidebar arrived carrying these tasks: its cells are the truth, so drop live ones.
    func reset(tasks ids: [UInt64]) {
        for id in ids where perTask[id]?.cells != nil { perTask[id]?.cells = nil }
    }

    func resetAll() {
        for e in perTask.values where e.cells != nil { e.cells = nil }
    }

    func resetDetail() {
        if detail.cells != nil { detail.cells = nil }
    }

    /// Merge one step's cell into a task's cells. A step the task does not show is ignored; a
    /// finished or stopped run says what it ended as on the next view, so until then no label.
    static func merged(_ old: [ProgressCell], _ cell: ProgressCell) -> [ProgressCell]? {
        guard let i = old.firstIndex(where: { $0.step == cell.step }) else { return nil }
        var c = cell
        if c.state != .part && c.state != .hatched { c.label = "" }
        var out = old
        out[i] = c
        return out
    }
}
