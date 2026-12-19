// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

// The New Project wizard's logic (#2118), with no window: what the daemon's `/newproject`
// endpoints and the session's notice rows say, the rules for when Create is allowed, and the words
// the window uses (the Compose wizard copies `NewProjectWords`). `NewProjectWindow` in MonitorUI
// only draws these.

private func jsonObject(_ s: String) -> [String: Any]? {
    guard let d = s.data(using: .utf8) else { return nil }
    return (try? JSONSerialization.jsonObject(with: d)) as? [String: Any]
}

private func uint(_ v: Any?) -> UInt64? { (v as? NSNumber)?.uint64Value }

/// The words of the wizard, in one place.
public enum NewProjectWords {
    /// Create's reason while the brief waits for the owner's yes (the agent calls `ready_to_create` only after it).
    public static let confirmBrief = "Waiting for you to confirm the brief in the chat."
    public static let title = "New Project"
    public static let menuItem = "New Project…"
    /// The two top-bar buttons; the File menu says the same.
    public static let addExistingButton = "Add Existing Project"
    public static let newProjectButton = "New Project"
    public static let brief = "Brief"
    public static let machines = "Machines"
    public static let setup = "Setup"
    public static let starterTasks = "Starter tasks"
    public static let create = "Create"
    public static let recheck = "Re-check"
    public static let approveAll = "Approve all"
    public static let approveSelected = "Approve selected"
    public static let openProject = "Open project"
    public static let intro = "Tell the agent what you want to build. It asks what it needs, checks that your machines can build it, and creates the repository when you press Create."
    public static let secretNote = "Never type a secret here: a token step says which file to create, and the check confirms it."

    // The start choice (design or skeleton).
    public static let startQuestion = "How do you want to start?"
    public static let designChoice = "Design it now and start building"
    public static let designChoiceNote = "A design chat writes a detailed STARTUP.md with you. Once you approve it, MASON creates the project and files the work."
    public static let skeletonChoice = "Just create a skeleton"
    public static let skeletonChoiceNote = "The setup interview, then Create. File tasks into the project later."
    public static let descriptionHint = "Describe the problem, how you want to solve it, and any open questions"
    public static let loadFromFile = "Load from file…"
    public static let start = "Start"
    // The Specification section.
    public static let specification = "Specification"
    public static let approveSpec = "Approve spec"
    public static let fallBack = "Fall back to skeleton"
    public static let fallBackConfirm = "Keep the brief and finish as a skeleton? STARTUP.md stays as a draft file."
    public static let cancelProject = "Cancel project"
    public static let cancelProjectConfirm = "Cancel this project? The session ends and the window closes. Nothing has been created."
    public static let approveSpecFirst = "Approve the specification first"
    public static let specNoProblems = "No problems found yet."
    // The Plan section.
    public static let plan = "Plan"
    public static let planning = "Planning from STARTUP.md…"
    public static let openPlanningChat = "Open the planning chat"
    public static let retryPlanning = "Retry planning"
    public static let planNoTasks = "No tasks filed yet."

    public static func specState(_ s: NewProjectSpec.State) -> String {
        switch s {
        case .draft: return "Draft"
        case .proposed: return "Ready for your review"
        case .approved: return "Approved"
        case .blocked: return "Stuck"
        }
    }

    public static func milestone(_ n: UInt64) -> String { "Milestone \(n)" }

    /// "Milestone 1: 2 of 5 landed".
    public static func milestoneLanded(_ n: UInt64, landed: Int, of total: Int) -> String {
        "Milestone \(n): \(landed) of \(total) landed"
    }

    public static func steps(_ n: Int) -> String { "\(n) step\(n == 1 ? "" : "s") for you" }

    /// The Setup label: the open steps, or that all are done.
    public static func stepsLabel(total: Int, open: Int) -> String {
        if open > 0 { return steps(open) }
        return total == 1 ? "Step done" : "All \(total) steps done"
    }

    public static func checks(passed: Int, failed: Int) -> String {
        failed > 0 ? "\(passed) passed, \(failed) failed" : "\(passed) passed"
    }

    /// The composer text a field's pencil puts in.
    public static func change(_ field: String) -> String { "Change \(field) to " }

    /// The suggested message a brief field's pencil puts in the composer: the owner finishes the
    /// sentence and sends it, and the agent updates the brief (the daemon has no direct setter).
    public static func change(field label: String, from value: String) -> String {
        let v = value.trimmingCharacters(in: .whitespacesAndNewlines)
        let l = label.lowercased()
        return v.isEmpty ? "Set the \(l) to " : "Change the \(l) from \"\(v)\" to "
    }

    public static func verdict(_ v: MachineVerdict) -> String {
        switch v {
        case .buildsAndTests: return "builds and tests"
        case .buildsOnly: return "builds only"
        case .cannot: return "cannot"
        }
    }
}

// MARK: the brief

public struct BriefField: Equatable, Sendable, Identifiable {
    public var key: String
    public var label: String
    public var value: String
    public var id: String { key }
}

public struct NewProjectBrief: Equatable, Sendable {
    public var fields: [BriefField] = []
    public init() {}

    private static let known: [(String, String)] = [
        ("name", "Name"), ("summary", "What it is"), ("platforms", "Platforms"), ("host", "Where it lives"),
        ("private", "Private"), ("root", "Folder"), ("base", "Base branch"), ("test", "Test command"),
    ]

    /// From the daemon's `brief` object; the agent's own bookkeeping (keys beginning `_`) is left out.
    public init(object o: [String: Any]) {
        func text(_ v: Any) -> String {
            if let l = v as? [Any] { return l.map { "\($0)" }.joined(separator: ", ") }
            if let b = v as? Bool { return b ? "yes" : "no" }
            return "\(v)"
        }
        var seen = Set<String>()
        for (k, label) in Self.known {
            if let v = o[k] { fields.append(BriefField(key: k, label: label, value: text(v))); seen.insert(k) }
        }
        for k in o.keys.sorted() where !seen.contains(k) && !k.hasPrefix("_") {
            fields.append(BriefField(key: k, label: k.replacingOccurrences(of: "_", with: " ").capitalized, value: text(o[k]!)))
        }
    }
}

// MARK: the assessment

public enum MachineVerdict: String, Equatable, Sendable {
    case buildsAndTests = "can_build_and_test"
    case buildsOnly = "can_build"
    case cannot
}

public struct MissingItem: Equatable, Sendable {
    public var what: String
    public var how: String
}

public struct MachineAssessment: Equatable, Sendable, Identifiable {
    public var machine: String
    public var verdict: MachineVerdict
    public var why: String
    public var missing: [MissingItem]
    public var id: String { machine }

    public init(machine: String, verdict: MachineVerdict, why: String, missing: [MissingItem] = []) {
        self.machine = machine; self.verdict = verdict; self.why = why; self.missing = missing
    }
}

public struct NewProjectAssessment: Equatable, Sendable {
    public var machines: [MachineAssessment] = []
    public var placement = ""
    public var blocking = false

    public init() {}

    public init(object o: [String: Any]) {
        placement = o["placement"] as? String ?? ""
        blocking = o["blocking"] as? Bool ?? false
        machines = (o["machines"] as? [[String: Any]] ?? []).map { m in
            MachineAssessment(
                machine: m["machine"] as? String ?? "?",
                verdict: MachineVerdict(rawValue: m["verdict"] as? String ?? "") ?? .cannot,
                why: m["why"] as? String ?? "",
                missing: (m["missing"] as? [[String: Any]] ?? []).map {
                    MissingItem(what: $0["what"] as? String ?? "", how: $0["how"] as? String ?? "")
                })
        }
    }
}

// MARK: setup steps

/// One setup step of the session, as `GET /newproject/{id}/steps` gives it.
public struct NewProjectStep: Equatable, Sendable, Identifiable {
    public var n: Int
    public var host = ""
    public var dir = ""
    public var run = ""
    public var why = ""
    public var expect = ""
    public var url = ""
    public var check = ""
    /// `pending`, `done`, `skipped` or `changed`.
    public var state = "pending"
    public var note = ""
    public var passed = false
    /// `ok`, `failed`, `unknown`, or "" when there was no check run.
    public var checkStatus = ""
    public var checkText = ""
    public var id: Int { n }

    public init(n: Int) { self.n = n }

    public var hasCheck: Bool { !check.isEmpty }

    /// What the step's last check said, in words.
    public var checkWords: String? {
        switch checkStatus {
        case "ok": return "passed" + (checkText.isEmpty ? "" : ": \(checkText)")
        case "failed": return "failed: \(checkText)"
        case "unknown": return "can't verify" + (checkText.isEmpty ? "" : ": \(checkText)")
        default: return nil
        }
    }
}

public struct NewProjectSteps: Equatable, Sendable {
    public var version = 0
    public var why = ""
    public var steps: [NewProjectStep] = []

    public init() {}

    public init?(json: String) {
        guard let o = jsonObject(json) else { return nil }
        version = (o["version"] as? NSNumber)?.intValue ?? 0
        why = o["why"] as? String ?? ""
        steps = (o["steps"] as? [[String: Any]] ?? []).map { v in
            var s = NewProjectStep(n: (v["n"] as? NSNumber)?.intValue ?? 0)
            let d = v["step"] as? [String: Any] ?? [:]
            s.host = d["host"] as? String ?? ""
            s.dir = d["dir"] as? String ?? ""
            s.run = d["run"] as? String ?? ""
            s.why = d["why"] as? String ?? ""
            s.expect = d["expect"] as? String ?? ""
            s.url = d["url"] as? String ?? ""
            s.check = d["check"] as? String ?? ""
            s.state = v["state"] as? String ?? "pending"
            s.note = v["note"] as? String ?? ""
            s.passed = v["passed"] as? Bool ?? false
            if let c = v["check"] as? [String: Any] {
                s.checkStatus = c["status"] as? String ?? ""
                s.checkText = c["text"] as? String ?? ""
            }
            return s
        }
    }

    public var failed: Int { steps.filter { $0.checkStatus == "failed" }.count }
    /// Steps that are settled: passed, or skipped.
    public var passedCount: Int { steps.filter { $0.passed }.count }
    /// Steps still open: not passed and not skipped.
    public var openCount: Int { steps.filter { !$0.passed }.count }
    /// The Setup label for these steps.
    public var label: String { NewProjectWords.stepsLabel(total: steps.count, open: openCount) }
    /// The steps with a check that keep Create from going ahead.
    public var blocking: [NewProjectStep] { steps.filter { $0.hasCheck && !$0.passed } }
}

// MARK: starter tasks

public struct StarterTask: Equatable, Sendable, Identifiable {
    public var key: String
    public var title: String
    public var body: String
    public var after: [String]
    public var priority: String
    /// The task id once it is filed.
    public var filed: UInt64?
    public var id: String { key }
}

public struct NewProjectTasks: Equatable, Sendable {
    public var version = 0
    public var tasks: [StarterTask] = []
    public var project: String?
    public var proofTask: UInt64?

    public init() {}

    public init?(json: String) {
        guard let o = jsonObject(json) else { return nil }
        version = (o["version"] as? NSNumber)?.intValue ?? 0
        project = o["project"] as? String
        proofTask = uint(o["proof_task"])
        tasks = (o["tasks"] as? [[String: Any]] ?? []).map {
            StarterTask(
                key: $0["key"] as? String ?? "", title: $0["title"] as? String ?? "", body: $0["body"] as? String ?? "",
                after: $0["after"] as? [String] ?? [], priority: $0["priority"] as? String ?? "normal", filed: uint($0["filed"]))
        }
    }

    /// How far each task is indented: one level more than the deepest task it waits for.
    public func depth(of t: StarterTask) -> Int { depth(of: t, seen: []) }

    private func depth(of t: StarterTask, seen: Set<String>) -> Int {
        guard !seen.contains(t.key) else { return 0 }
        let d = t.after.compactMap { k in tasks.first { $0.key == k } }.map { depth(of: $0, seen: seen.union([t.key])) + 1 }
        return d.max() ?? 0
    }

    public var allFiled: Bool { !tasks.isEmpty && tasks.allSatisfy { $0.filed != nil } }
}

// MARK: design mode

/// How a session starts: a design chat that writes STARTUP.md, or just a skeleton.
public enum NewProjectMode: String, Equatable, Sendable {
    case design
    case skeleton
}

/// The design-mode specification (STARTUP.md) as `GET /newproject/{id}/spec` says it.
public struct NewProjectSpec: Equatable, Sendable {
    public enum State: String, Sendable { case draft, proposed, approved, blocked }
    public var state: State = .draft
    public var text: String?
    public var problems: [String] = []
    /// The agent's reason when it called `spec_blocked`.
    public var why: String?

    public init() {}

    public init(object o: [String: Any]) {
        state = State(rawValue: o["state"] as? String ?? "") ?? .draft
        text = o["text"] as? String
        problems = o["problems"] as? [String] ?? []
        why = (o["why"] as? String).flatMap { $0.isEmpty ? nil : $0 }
    }

    public init?(json: String) {
        guard let o = jsonObject(json) else { return nil }
        self.init(object: o)
    }

    public var approved: Bool { state == .approved }
    /// Approve is offered only for a proposed spec.
    public var canApprove: Bool { state == .proposed }
    /// The checker's problems are shown while the spec is a draft.
    public var shownProblems: [String] { state == .draft ? problems : [] }
}

/// One task the planning session filed.
public struct PlanTaskRow: Equatable, Sendable, Identifiable {
    public var id: UInt64
    public var title: String
    public var milestone: UInt64
    /// The task's state (`landed`, `developing`, ...); nil until the daemon says.
    public var state: String?
}

public struct PlanMilestone: Equatable, Sendable, Identifiable {
    public var number: UInt64
    public var tasks: [PlanTaskRow]
    public var id: UInt64 { number }
    public var landed: Int { tasks.filter { $0.state == "landed" }.count }
    public var label: String { NewProjectWords.milestoneLanded(number, landed: landed, of: tasks.count) }
}

/// The planning session's plan: `planning`, `filed` or `failed`.
public struct NewProjectPlan: Equatable, Sendable {
    public var session: UInt64?
    public var state = "planning"
    public var why: String?
    public var tasks: [PlanTaskRow] = []

    public init() {}

    public init(object o: [String: Any]) {
        session = uint(o["session"])
        state = o["state"] as? String ?? "planning"
        why = (o["why"] as? String).flatMap { $0.isEmpty ? nil : $0 }
        tasks = (o["tasks"] as? [[String: Any]] ?? []).compactMap { t in
            guard let id = uint(t["id"]) else { return nil }
            return PlanTaskRow(id: id, title: t["title"] as? String ?? "", milestone: uint(t["milestone"]) ?? 1, state: t["state"] as? String)
        }
    }

    public init?(json: String) {
        guard let o = jsonObject(json) else { return nil }
        self.init(object: o)
    }

    public var failed: Bool { state == "failed" }
    public var planning: Bool { state == "planning" }

    /// The tasks grouped by milestone, in milestone order, each group in the order they were filed.
    public var milestones: [PlanMilestone] {
        Dictionary(grouping: tasks, by: \.milestone).keys.sorted().map { n in
            PlanMilestone(number: n, tasks: tasks.filter { $0.milestone == n })
        }
    }

    /// The first iteration: Milestone 1's count, once there are tasks.
    public var firstIteration: PlanMilestone? { milestones.first }
}

// MARK: Create

/// What Create answered.
public struct NewProjectCreated: Equatable, Sendable {
    public var project = ""
    public var dir = ""
    public var url: String?
    public var warnings: [String] = []
    public var proofTask: UInt64?

    public init?(json: String) {
        guard let o = jsonObject(json), let p = o["project"] as? String else { return nil }
        project = p
        dir = o["dir"] as? String ?? ""
        url = o["url"] as? String
        warnings = o["warnings"] as? [String] ?? []
        proofTask = uint(o["proof_task"])
    }
}

public enum NewProjectRules {
    /// Create is allowed once the agent called `ready_to_create`, the assessment does not block, and
    /// every step with a check has passed or been skipped. Not while it runs or after it is done.
    public static func canCreate(ready: Bool, blocked: Bool, steps: [NewProjectStep], creating: Bool = false, created: Bool = false, spec: NewProjectSpec? = nil) -> Bool {
        whyNotCreate(ready: ready, blocked: blocked, steps: steps, creating: creating, created: created, spec: spec) == nil
    }

    /// Start is allowed for a skeleton, and for a design only once it has a description.
    public static func canStart(mode: NewProjectMode, prompt: String) -> Bool {
        mode == .skeleton || !prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// Why Create is disabled, in words; nil when it is enabled.
    /// `spec` is the design-mode specification; nil in skeleton mode.
    public static func whyNotCreate(ready: Bool, blocked: Bool, steps: [NewProjectStep], creating: Bool = false, created: Bool = false, spec: NewProjectSpec? = nil) -> String? {
        if created { return "The project is created." }
        if creating { return "Creating…" }
        if let spec, !spec.approved { return NewProjectWords.approveSpecFirst }
        if blocked { return "No machine can test this project yet." }
        let open = steps.filter { $0.hasCheck && !$0.passed }
        if !open.isEmpty {
            let list = open.map { String($0.n) }.joined(separator: ", ")
            return "Setup step\(open.count == 1 ? "" : "s") \(list) still to pass or skip."
        }
        if !ready { return NewProjectWords.confirmBrief }
        return nil
    }

    /// True when the reason Create is disabled is something the owner must do (shown in the attention colour).
    public static func createReasonNeedsOwner(ready: Bool, blocked: Bool, steps: [NewProjectStep], creating: Bool = false, created: Bool = false) -> Bool {
        if created || creating || blocked { return false }
        return whyNotCreate(ready: ready, blocked: blocked, steps: steps) != nil
    }
}

// MARK: the window's state

/// What a notice row asks the model to fetch again.
public struct NewProjectRefresh: OptionSet, Sendable {
    public let rawValue: Int
    public init(rawValue: Int) { self.rawValue = rawValue }
    public static let steps = NewProjectRefresh(rawValue: 1)
    public static let tasks = NewProjectRefresh(rawValue: 2)
    public static let show = NewProjectRefresh(rawValue: 4)
    public static let spec = NewProjectRefresh(rawValue: 8)
    public static let plan = NewProjectRefresh(rawValue: 16)
}

public struct NewProjectState: Equatable, Sendable {
    public var session: UInt64?
    /// The Start button was pressed and the session is not open yet.
    public var starting = false
    public var brief = NewProjectBrief()
    public var ready = false
    public var assessment: NewProjectAssessment?
    public var assessing = false
    /// Why the daemon says no machine can test it (the red line).
    public var blockedReason: String?
    public var steps = NewProjectSteps()
    /// Steps were revised after the owner first saw a list.
    public var stepsRevised = false
    public var tasks = NewProjectTasks()
    public var creating = false
    public var created: NewProjectCreated?
    /// Progress notices shown beside Create.
    public var progress: [String] = []
    public var error: String?
    public var selectedTasks: Set<String> = []
    public var expandedTasks: Set<String> = []
    public var approved: [UInt64] = []
    public var approving = false
    /// What the owner chose at the start; the daemon's `mode` replaces it.
    public var mode = NewProjectMode.skeleton
    /// The specification, in design mode only.
    public var spec: NewProjectSpec?
    public var plan: NewProjectPlan?
    public var specApproving = false
    public var planRetrying = false

    public init() {}

    public var isDesign: Bool { mode == .design }
    /// The spec Create waits for: only in design mode.
    var gateSpec: NewProjectSpec? { isDesign ? (spec ?? NewProjectSpec()) : nil }
    /// Fall back and Cancel are offered in design mode until Create.
    public var canFallBack: Bool { session != nil && isDesign && created == nil && !creating }
    public var canCancel: Bool { session != nil && isDesign && created == nil && !creating }
    public var canApproveSpec: Bool { session != nil && isDesign && spec?.canApprove == true && !specApproving && created == nil }
    /// The Plan section shows after Create in design mode.
    public var showsPlan: Bool { isDesign && created != nil }
    public var canRetryPlan: Bool { plan?.failed == true && !planRetrying }

    public var blocked: Bool { blockedReason != nil || assessment?.blocking == true }

    public var canCreate: Bool {
        session != nil && NewProjectRules.canCreate(ready: ready, blocked: blocked, steps: steps.steps, creating: creating, created: created != nil, spec: gateSpec)
    }

    public var createDisabledReason: String? {
        NewProjectRules.whyNotCreate(ready: ready, blocked: blocked, steps: steps.steps, creating: creating, created: created != nil, spec: gateSpec)
    }

    public var createReasonNeedsOwner: Bool {
        NewProjectRules.createReasonNeedsOwner(ready: ready, blocked: blocked, steps: steps.steps, creating: creating, created: created != nil)
    }

    /// Tasks Approve acts on: the selected ones, or all that are not filed yet.
    public var canApprove: Bool {
        created != nil && !approving && tasks.tasks.contains { $0.filed == nil }
    }

    /// `GET /newproject/{id}`: the brief, readiness, assessment and the blocking reason.
    public mutating func apply(show json: String) {
        guard let o = jsonObject(json) else { return }
        if let id = uint((o["session"] as? [String: Any])?["id"]) { session = id }
        brief = NewProjectBrief(object: o["brief"] as? [String: Any] ?? [:])
        ready = o["ready"] as? Bool ?? false
        assessment = (o["assessment"] as? [String: Any]).map(NewProjectAssessment.init(object:))
        blockedReason = o["blocked"] as? String
        mode = NewProjectMode(rawValue: o["mode"] as? String ?? "") ?? .skeleton
        if mode == .design {
            // The summary has no text: keep the text already fetched while the state agrees.
            if let sp = o["spec"] as? [String: Any] {
                var n = NewProjectSpec(object: sp)
                if let old = spec, old.state == n.state { n.text = old.text }
                spec = n
            }
        } else { spec = nil }
        plan = (o["plan"] as? [String: Any]).map { p in
            var n = NewProjectPlan(object: p)
            if let old = plan, old.tasks.map(\.id) == n.tasks.map(\.id) {
                for i in n.tasks.indices { n.tasks[i].state = old.tasks[i].state }
            }
            return n
        }
    }

    public mutating func apply(spec json: String) {
        specApproving = false
        if let s = NewProjectSpec(json: json) { spec = s }
    }

    /// `GET /projects/{name}/plan`: the same plan with each task's state.
    public mutating func apply(plan json: String) {
        planRetrying = false
        if let p = NewProjectPlan(json: json) { plan = p }
    }

    public mutating func apply(steps new: NewProjectSteps) {
        if steps.version > 0, new.version > steps.version { stepsRevised = true }
        steps = new
    }

    public mutating func apply(tasks new: NewProjectTasks) {
        tasks = new
        let keys = Set(new.tasks.map(\.key))
        selectedTasks.formIntersection(keys)
        expandedTasks.formIntersection(keys)
    }

    /// The notice rows of the session: each says one thing happened. Returns what to fetch again.
    @discardableResult
    public mutating func apply(notices rows: [ChatMessage]) -> NewProjectRefresh {
        var refresh: NewProjectRefresh = []
        for m in rows where m.kind == "notice" {
            let meta = jsonObject(m.metaJSON) ?? [:]
            switch m.what {
            case "brief":
                brief = NewProjectBrief(object: meta["brief"] as? [String: Any] ?? [:])
                ready = meta["ready"] as? Bool ?? false
            case "ready":
                if let b = meta["brief"] as? [String: Any] { brief = NewProjectBrief(object: b) }
                ready = true
            case "assessment":
                assessing = false
                assessment = (meta["assessment"] as? [String: Any]).map(NewProjectAssessment.init(object:))
                blockedReason = meta["reason"] as? String
            case "steps", "step_check_failed": refresh.insert(.steps)
            case "tasks", "tasks_approved": refresh.insert(.tasks)
            case "spec", "spec_blocked", "spec_approved": refresh.formUnion([.show, .spec])
            case "fallback":
                mode = .skeleton
                spec = nil
                refresh.insert(.show)
            case "plan_started", "plan_filed", "plan_failed": refresh.formUnion([.show, .plan])
            case "registered" where isDesign: refresh.formUnion([.show, .plan]); if !m.text.isEmpty { progress.append(m.text) }
            case "creating_repo", "repo_created", "repo_reused", "repo_local", "registered", "proof_filed", "progress":
                if !m.text.isEmpty { progress.append(m.text) }
            case "create_failed":
                creating = false
                error = meta["error"] as? String ?? m.text
            default: break
            }
        }
        return refresh
    }

    public mutating func apply(created json: String) {
        creating = false
        if let c = NewProjectCreated(json: json) {
            created = c
            error = nil
        } else { error = "The daemon's answer had no project." }
    }

    public mutating func apply(approved json: String) {
        approving = false
        guard let o = jsonObject(json) else { return }
        let filed = (o["filed"] as? [[String: Any]] ?? []).compactMap { uint($0["task"]) }
        approved.append(contentsOf: filed)
        selectedTasks = []
    }

    public mutating func toggleSelected(_ key: String) {
        if selectedTasks.contains(key) { selectedTasks.remove(key) } else { selectedTasks.insert(key) }
    }

    public mutating func toggleExpanded(_ key: String) {
        if expandedTasks.contains(key) { expandedTasks.remove(key) } else { expandedTasks.insert(key) }
    }

    /// The body of the approve call: the selected tasks, or none (all).
    public var approveBody: String {
        guard !selectedTasks.isEmpty else { return "{}" }
        let keys = tasks.tasks.map(\.key).filter { selectedTasks.contains($0) }
        let d = (try? JSONSerialization.data(withJSONObject: ["keys": keys])) ?? Data("{}".utf8)
        return String(decoding: d, as: UTF8.self)
    }
}

// MARK: the model's calls

extension MonitorModel {
    /// File > New Project… and the picker's "+" menu: owner only, like Add Project.
    public var canStartNewProject: Bool { canAct }

    /// Start a session (the agent's first message is `prompt`, or the daemon's default).
    public func startNewProject(prompt: String = "", mode: NewProjectMode = .skeleton) {
        guard canStartNewProject, newProject == nil || newProject?.session == nil, newProject?.starting != true else { return }
        guard NewProjectRules.canStart(mode: mode, prompt: prompt) else { return }
        var s = NewProjectState()
        s.starting = true
        s.mode = mode
        newProject = s
        let p = prompt.trimmingCharacters(in: .whitespacesAndNewlines)
        let body = (p.isEmpty ? "{" : "{\"prompt\":\(Self.jsonString(p)),") + "\"mode\":\"\(mode.rawValue)\"}"
        raw("POST", "/newproject", json: body, id: "np-open")
    }

    /// A brief field's pencil: suggest the change in the window's own composer (the one bound to the
    /// New Project session), focused so the owner edits the sentence and sends it.
    public func editNewProjectField(_ f: BriefField) {
        chatComposer.suggest(NewProjectWords.change(field: f.label, from: f.value))
    }

    /// Approve the proposed STARTUP.md.
    public func approveNewProjectSpec() {
        guard let id = newProject?.session, newProject?.canApproveSpec == true else { return }
        newProject?.specApproving = true
        raw("POST", "/newproject/\(id)/spec/approve", json: "{}", id: "np-spec-approve")
    }

    /// Keep the brief and finish as a skeleton.
    public func fallBackNewProject() {
        guard let id = newProject?.session, newProject?.canFallBack == true else { return }
        raw("POST", "/newproject/\(id)/fallback", json: "{}", id: "np-fallback")
    }

    /// End the session and forget the window's state; the view closes the window.
    public func cancelNewProject() {
        guard let id = newProject?.session, newProject?.canCancel == true else { return }
        raw("POST", "/sessions/\(id)/end", json: "{}", id: "np-cancel")
        dismissNewProject()
    }

    public func retryNewProjectPlan() {
        guard let id = newProject?.session, newProject?.canRetryPlan == true else { return }
        newProject?.planRetrying = true
        raw("POST", "/newproject/\(id)/plan/retry", json: "{}", id: "np-plan-retry")
    }

    /// Show the planning session's chat in the window's chat pane.
    public func openNewProjectPlanChat() {
        guard let id = newProject?.plan?.session else { return }
        openOwnerSession(id)
    }

    func fetchNewProjectSpec() {
        guard let id = newProject?.session, newProject?.isDesign == true else { return }
        raw("GET", "/newproject/\(id)/spec", id: "np-spec")
    }

    func fetchNewProjectPlan() {
        guard let p = newProject?.created?.project, newProject?.isDesign == true else { return }
        raw("GET", "/projects/\(p)/plan", id: "np-plan")
    }

    /// Show a New Project session that is already open (the Active sessions panel's entry, after a
    /// restart of the monitor).
    public func resumeNewProject(_ id: UInt64) {
        guard canStartNewProject else { return }
        if newProject?.session == id { return }
        var s = NewProjectState()
        s.session = id
        newProject = s
        attachNewProject(id)
    }

    /// Forget the window's state once the owner is done (the session itself is not ended).
    public func dismissNewProject() {
        newProject = nil
        if ownerSessionDialog != nil { closeOwnerSession() }
    }

    public func attachNewProject(_ id: UInt64) {
        if ownerSessionDialog != id { openOwnerSession(id) }
        refreshNewProject()
    }

    /// Fetch the brief, the steps and the tasks.
    public func refreshNewProject() {
        guard let id = newProject?.session else { return }
        raw("GET", "/newproject/\(id)", id: "np-show")
        raw("GET", "/newproject/\(id)/steps", id: "np-steps")
        raw("GET", "/newproject/\(id)/tasks", id: "np-tasks")
    }

    /// Re-check: ask the daemon for the machines' inventory; the agent judges it.
    public func assessNewProject() {
        guard let id = newProject?.session else { return }
        newProject?.assessing = true
        raw("POST", "/newproject/\(id)/assess", json: "{}", id: "np-assess")
    }

    public func createNewProject() {
        guard let id = newProject?.session, newProject?.canCreate == true else { return }
        newProject?.creating = true
        newProject?.error = nil
        newProject?.progress = []
        raw("POST", "/newproject/\(id)/create", json: "{}", id: "np-create")
    }

    /// Tick step `n` done, skipped or changed; the daemon runs its check.
    public func markNewProjectStep(_ n: Int, state: String, note: String = "") {
        guard let id = newProject?.session else { return }
        let body = note.isEmpty ? "{\"state\":\"\(state)\"}" : "{\"state\":\"\(state)\",\"note\":\(Self.jsonString(note))}"
        raw("POST", "/newproject/\(id)/steps/\(n)", json: body, id: "np-step:\(n)")
    }

    public func removeStarterTask(_ n: Int) {
        guard let id = newProject?.session else { return }
        raw("POST", "/newproject/\(id)/tasks/\(n)", json: "{\"remove\":true}", id: "np-task:\(n)")
    }

    public func editStarterTask(_ n: Int, title: String, body: String) {
        guard let id = newProject?.session else { return }
        let o: [String: String] = ["title": title, "body": body]
        let d = (try? JSONSerialization.data(withJSONObject: o)) ?? Data("{}".utf8)
        raw("POST", "/newproject/\(id)/tasks/\(n)", json: String(decoding: d, as: UTF8.self), id: "np-task:\(n)")
    }

    public func approveStarterTasks() {
        guard let id = newProject?.session, let s = newProject, s.canApprove else { return }
        newProject?.approving = true
        raw("POST", "/newproject/\(id)/tasks/approve", json: s.approveBody, id: "np-approve")
    }

    /// Open the created project's page: home filtered to it.
    public func openNewProject() {
        guard let c = newProject?.created else { return }
        project = c.project
        subscribe?()
        goHome()
    }

    /// A pushed update of the session the window follows.
    func newProjectObserve(update u: Mason_V1_SessionUpdate) {
        guard newProject?.session == u.session else { return }
        let rows = u.messages.map(ChatMessage.init(proto:))
        applyNewProject(notices: rows)
    }

    func applyNewProject(notices rows: [ChatMessage]) {
        guard let r = newProject?.apply(notices: rows) else { return }
        if r.contains(.steps), let id = newProject?.session { raw("GET", "/newproject/\(id)/steps", id: "np-steps") }
        if r.contains(.tasks), let id = newProject?.session { raw("GET", "/newproject/\(id)/tasks", id: "np-tasks") }
        if r.contains(.show), let id = newProject?.session { raw("GET", "/newproject/\(id)", id: "np-show") }
        if r.contains(.spec) { fetchNewProjectSpec() }
        if r.contains(.plan) { fetchNewProjectPlan() }
    }

    func handleNewProject(result r: Mason_V1_CommandResult) {
        guard newProject != nil else { return }
        let fail = { (m: String) in self.newProject?.error = m }
        switch r.id {
        case "np-open":
            newProject?.starting = false
            if r.ok, let o = OwnerSessionOpened(json: r.json) {
                newProject?.session = o.id
                attachNewProject(o.id)
            } else { newProject = nil; ownerSessionError = r.ok ? "The daemon's answer had no session." : r.error }
        case "np-show":
            if r.ok {
                newProject?.apply(show: r.json)
                if newProject?.isDesign == true { fetchNewProjectSpec(); fetchNewProjectPlan() }
            } else { fail(r.error) }
        case "np-spec": if r.ok { newProject?.apply(spec: r.json) }
        case "np-plan": if r.ok { newProject?.apply(plan: r.json) }
        case "np-spec-approve":
            if r.ok { fetchNewProjectSpec(); newProject?.error = nil }
            else { newProject?.specApproving = false; fail(Self.newProjectError(r.json, fallback: r.error)) }
        case "np-fallback":
            if r.ok { newProject?.mode = .skeleton; newProject?.spec = nil; newProject?.error = nil; refreshNewProject() }
            else { fail(Self.newProjectError(r.json, fallback: r.error)) }
        case "np-plan-retry":
            if r.ok { newProject?.planRetrying = false; newProject?.error = nil; refreshNewProject() }
            else { newProject?.planRetrying = false; fail(Self.newProjectError(r.json, fallback: r.error)) }
        case "np-steps": if r.ok, let s = NewProjectSteps(json: r.json) { newProject?.apply(steps: s) }
        case "np-tasks": if r.ok, let t = NewProjectTasks(json: r.json) { newProject?.apply(tasks: t) }
        case "np-assess":
            if !r.ok { newProject?.assessing = false; fail(r.error) }
        case "np-create":
            if r.ok { newProject?.apply(created: r.json); refreshNewProject(); fetchNewProjectPlan() }
            else { newProject?.creating = false; fail(Self.newProjectError(r.json, fallback: r.error)) }
        case "np-approve":
            if r.ok { newProject?.apply(approved: r.json); raw("GET", "/newproject/\(newProject?.session ?? 0)/tasks", id: "np-tasks") }
            else { newProject?.approving = false; fail(Self.newProjectError(r.json, fallback: r.error)) }
        default:
            if r.id.hasPrefix("np-step:") {
                if r.ok, let s = NewProjectSteps(json: r.json) { newProject?.apply(steps: s); newProject?.error = nil } else if !r.ok { fail(r.error) }
            } else if r.id.hasPrefix("np-task:") {
                if r.ok, let t = NewProjectTasks(json: r.json) { newProject?.apply(tasks: t); newProject?.error = nil } else if !r.ok { fail(r.error) }
            }
        }
    }

    /// The daemon's `error` text (and a partial answer's words) when the call was refused.
    static func newProjectError(_ json: String, fallback: String) -> String {
        if let o = jsonObject(json), let e = o["error"] as? String, !e.isEmpty { return e }
        return fallback
    }
}
