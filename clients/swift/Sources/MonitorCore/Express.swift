// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// One task in the Express dialog's Land now list.
public struct ExpressRow: Equatable, Sendable {
    public var task: UInt64
    public var key: String
    public var title: String
    /// The running batch the task belongs to; 0 for a queued task.
    public var batch: UInt64
    /// What Land now will do for it, in words (from the card, the way #2819 says it).
    public var outcome: String
    public var canLand: Bool

    public init(task: UInt64, key: String, title: String, batch: UInt64, outcome: String, canLand: Bool) {
        self.task = task; self.key = key; self.title = title; self.batch = batch
        self.outcome = outcome; self.canLand = canLand
    }
}

/// The Express dialog (#2820): one question, two choices. Land now lists the running batch's tasks
/// and the queued ones with checkboxes; Testing pause hands over to the testing pause dialog.
public struct ExpressDialog: Equatable, Sendable {
    public enum Screen: Equatable, Sendable { case choose, landNow }

    public var project: String
    public var screen: Screen = .choose
    public var rows: [ExpressRow]
    /// The running batch that offers Land now (0: none) and every task it holds.
    public var runningBatch: UInt64
    public var batchTasks: [UInt64]
    public var checked: Set<UInt64> = []
    /// A testing pause is on: the first screen offers to end it.
    public var pauseActive: Bool

    public static let question = "Land some of the current batch now, or pause testing for a larger set of tasks and test them all once they have landed?"

    public init(project: String, rows: [ExpressRow], runningBatch: UInt64, batchTasks: [UInt64], pauseActive: Bool) {
        self.project = project; self.rows = rows; self.runningBatch = runningBatch
        self.batchTasks = batchTasks; self.pauseActive = pauseActive
    }

    public var batchRows: [ExpressRow] { rows.filter { $0.batch != 0 } }
    public var queuedRows: [ExpressRow] { rows.filter { $0.batch == 0 } }
    public var landable: [UInt64] { rows.filter { $0.canLand }.map { $0.task } }

    public var allChecked: Bool { !landable.isEmpty && landable.allSatisfy { checked.contains($0) } }

    /// The Check all box.
    public mutating func setAll(_ on: Bool) { checked = on ? Set(landable) : [] }

    public mutating func toggle(_ task: UInt64) {
        guard landable.contains(task) else { return }
        if checked.contains(task) { checked.remove(task) } else { checked.insert(task) }
    }

    /// Confirm sends one `land_now_batch` when every task of the running batch is checked,
    /// otherwise one Land now per checked task (a batch's tasks included).
    public var targets: [LandNowTarget] {
        var out: [LandNowTarget] = []
        var rest = checked
        if runningBatch != 0, !batchTasks.isEmpty, batchTasks.allSatisfy({ checked.contains($0) }) {
            out.append(.batch(runningBatch))
            rest.subtract(batchTasks)
        }
        for r in rows where rest.contains(r.task) { out.append(.task(r.task)) }
        return out
    }

    public var blocker: String? { checked.isEmpty ? "Check at least one task" : nil }

    /// The outcome lines of the checked tasks, shown before confirming.
    public var outcomeLines: [String] {
        rows.filter { checked.contains($0.task) }.map { "\($0.key): \($0.outcome)" }
    }
}

extension MonitorModel {
    /// Owner devices only. The one Express button of a project's landing card.
    public func canExpress(_ c: Mason_V1_ProjectLanding) -> Bool { canAct }

    /// The buttons a project's landing card carries for going faster: exactly one, Express, for
    /// owners; none otherwise. Per-item and per-batch Land now buttons are gone (#2820).
    public func landingCardActions(_ c: Mason_V1_ProjectLanding) -> [String] {
        canExpress(c) ? ["express"] : []
    }

    /// The button is emphasised where the queue looks stuck and no pause is on.
    public func expressEmphasised(_ c: Mason_V1_ProjectLanding) -> Bool {
        canAct && c.offerTestingPause && activeTestingPause(c) == nil
    }

    /// The button's words: the banner state while a pause is on.
    public func expressLabel(_ c: Mason_V1_ProjectLanding) -> String {
        if let s = activeTestingPause(c) { return "Testing paused: \(s.landed) of \(s.setSize) landed" }
        return "Express"
    }

    /// What Land now will do for an item, in words.
    static func expressOutcome(_ i: Mason_V1_TaskLanding, card c: Mason_V1_ProjectLanding) -> String {
        if let f = c.freezes.first, f.fixTask != i.task {
            return "develop is frozen: only the fix lands"
        }
        if let b = c.batches.first(where: { $0.id == i.batch && $0.running }) {
            if b.phase == "red" || b.phase == "parked" || i.ciState == "red" {
                return "the batch is red: waits for the split"
            }
            return "leaves batch #\(b.id) and lands alone; lint and the build floor still run, its other tests run after the merge"
        }
        if i.status == "in_batch" { return "lands with its batch; remaining tests run after the merge" }
        return "lands next; lint and the build floor still run, its tests run after the merge"
    }

    /// The dialog for a project; `only` opens the list with just that task checked.
    public func expressDialog(project: String, only: UInt64? = nil) -> ExpressDialog? {
        guard let c = landingCard(project) else { return nil }
        let running = c.batches.first { $0.running && $0.allowedActions.contains("land_now") }
        var rows: [ExpressRow] = []
        func row(_ i: Mason_V1_TaskLanding, batch: UInt64) -> ExpressRow {
            ExpressRow(task: i.task, key: i.key.isEmpty ? "#\(i.task)" : i.key, title: i.title, batch: batch,
                       outcome: Self.expressOutcome(i, card: c), canLand: i.allowedActions.contains("land_now"))
        }
        if let b = c.batches.first(where: { $0.running }) {
            for t in b.tasks {
                if let i = c.items.first(where: { $0.task == t }) { rows.append(row(i, batch: b.id)) }
            }
        }
        for i in c.items where i.status != "in_batch" && !rows.contains(where: { $0.task == i.task }) {
            rows.append(row(i, batch: 0))
        }
        var d = ExpressDialog(project: project, rows: rows, runningBatch: running?.id ?? 0,
                              batchTasks: running.map { Array($0.tasks) } ?? [], pauseActive: activeTestingPause(c) != nil)
        if let only { d.screen = .landNow; d.checked = d.landable.contains(only) ? [only] : [] }
        return d
    }

    public func askExpress(project: String, only: UInt64? = nil) {
        expressAsk = expressDialog(project: project, only: only)
    }

    /// A task's own page: the Land now list with that one task checked.
    public func askExpress(task i: Mason_V1_TaskLanding) { askExpress(project: i.project, only: i.task) }

    public func cancelExpress() { expressAsk = nil }

    /// The Testing pause choice: close this dialog and open the testing pause dialog.
    public func expressChooseTestingPause() {
        guard let a = expressAsk else { return }
        expressAsk = nil
        askTestingPause(project: a.project)
    }

    public func expressChooseEndPause() {
        guard let a = expressAsk else { return }
        expressAsk = nil
        askEndTestingPause(project: a.project)
    }

    /// Confirm: send Land now for what is checked.
    public func confirmExpress() {
        guard let a = expressAsk, a.blocker == nil else { return }
        expressAsk = nil
        for t in a.targets {
            switch t {
            case .task(let n): landNow(n)
            case .batch(let n): landNowBatch(n)
            }
        }
        let n = a.checked.count
        landNotice = "Land now sent for \(n) task\(n == 1 ? "" : "s")"
    }
}
