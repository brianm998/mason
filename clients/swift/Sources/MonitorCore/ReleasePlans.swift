// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// What the plan picker holds while it is open.
public struct ReleasePlanState: Equatable, Sendable {
    public var project: String
    public var train: String
    public var selected: [UInt64]
    /// `start` or `ask`.
    public var action = "start"
    /// The plans the daemon lists for the train: one line each.
    public var plans: [String] = []
    public var error: String?
    public var busy = false

    public init(project: String, train: String, selected: [UInt64]) {
        self.project = project; self.train = train; self.selected = selected
    }
}

/// The pure rules of the release-plan picker (#1701). Same wording in `ReleasePlans.kt`.
public enum ReleasePlans {
    public static let actions = ["start", "ask"]

    /// What happens when every task of the plan has landed.
    public static func completionSentence(_ action: String) -> String {
        action == "ask"
            ? "When these land, you are asked whether to build."
            : "When these land, a private build starts by itself."
    }

    public static func actionLabel(_ action: String) -> String {
        action == "ask" ? "Ask me" : "Build"
    }

    public static func toggled(_ selected: [UInt64], _ task: UInt64) -> [UInt64] {
        selected.contains(task) ? selected.filter { $0 != task } : selected + [task]
    }

    public static func canCreate(_ s: ReleasePlanState, canAct: Bool) -> Bool {
        canAct && !s.busy && !s.selected.isEmpty
    }

    public static func disabledReason(canAct: Bool) -> String? {
        canAct ? nil : "Only the owner on a connected monitor can make a release plan."
    }

    /// "Plan 4: 2 of 3 landed, building when they land", one line per plan of `plan-list`.
    public static func planLines(json: String) -> [String] {
        guard let o = ReleaseJSON.object(json), let ps = o["plans"] as? [[String: Any]] else { return [] }
        return ps.compactMap { p in
            let phase = p["phase"] as? String ?? ""
            guard phase != "closed" else { return nil }
            let pr = p["progress"] as? [String: Any]
            let landed = (pr?["landed"] as? NSNumber)?.intValue ?? 0
            let total = (pr?["total"] as? NSNumber)?.intValue ?? 0
            let id = (p["id"] as? NSNumber)?.stringValue ?? "?"
            let then = (p["action"] as? String) == "ask" ? "asking you" : "building"
            return "Plan \(id): \(landed) of \(total) landed, \(then) when they land"
        }
    }

    /// "Plan so far: build 14 of 22 steps" or the daemon's own label.
    public static func progressLine(_ p: Mason_V1_PlanProgress) -> String? {
        if !p.label.isEmpty { return p.label }
        return p.total > 0 ? "build \(p.done) of \(p.total) steps" : nil
    }

    public static let listId = "release-plan-list"
    public static let createId = "release-plan-create"
}

extension MonitorModel {
    /// Tasks a plan may wait for: any task in the sidebar that has not landed, failed or been canceled.
    public func releasePlanCandidates() -> [UInt64] {
        let rows = (sidebar?.sections ?? []).flatMap(\.rows).filter { !["landed", "canceled", "failed"].contains($0.state) }
        return Array(Set(rows.map(\.id))).sorted()
    }

    /// Open the picker for the selected project's train, with `tasks` ticked.
    public func openReleasePlan(train: String, tasks: [UInt64] = []) {
        guard !project.isEmpty else { return }
        releasePlan = ReleasePlanState(project: project, train: train, selected: tasks)
        if canAct { raw("GET", "/releases/plans?project=\(project)&train=\(train)", id: ReleasePlans.listId) }
    }

    public func closeReleasePlan() { releasePlan = nil }

    public func toggleReleasePlanTask(_ t: UInt64) {
        guard let s = releasePlan else { return }
        releasePlan?.selected = ReleasePlans.toggled(s.selected, t)
    }

    public func setReleasePlanAction(_ a: String) { releasePlan?.action = a }

    public func createReleasePlan() {
        guard canAct, let s = releasePlan, ReleasePlans.canCreate(s, canAct: canAct) else { return }
        var c = Mason_V1_Command()
        c.id = ReleasePlans.createId
        c.release = .with {
            $0.action = "plan-create"; $0.project = s.project; $0.train = s.train
            $0.tasks = s.selected; $0.planAction = s.action
        }
        releasePlan?.busy = true
        releasePlan?.error = nil
        send(c)
    }

    func handleReleasePlans(_ r: Mason_V1_CommandResult) {
        if r.id == ReleasePlans.listId {
            if r.ok { releasePlan?.plans = ReleasePlans.planLines(json: r.json) }
        } else if r.id == ReleasePlans.createId {
            releasePlan?.busy = false
            if r.ok { releasePlan = nil } else { releasePlan?.error = r.error }
        }
    }
}
