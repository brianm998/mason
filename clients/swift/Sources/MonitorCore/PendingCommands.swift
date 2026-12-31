// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// A command the owner sent that masond has not finished with (task #522). The model records it
/// before the command is written, so the control that was pressed redraws on the same frame.
///
/// RULE (task #2580): a new daemon-backed control must record a pending command. Every command goes
/// through `MonitorModel.send`, which calls `beginPending`; a command about a task is keyed by its
/// task (`describe`), any other by a named target `kind:name` (`describeNamed`, e.g.
/// `named("provider","claude_api_key")`). Give it a verb pair in `namedVerbs` (or accept "Working
/// on it…"), and have its control read `pendingLabel(kind:name:)` and be disabled while pending.
/// `PendingControlsTests` enumerates the command-sending methods and fails when one is missing.
/// The Compose monitor mirrors the same key and verb tables.
public struct PendingCommand: Equatable, Sendable {
    public enum Stage: Equatable, Sendable {
        /// Written (or about to be); no answer yet.
        case sending
        /// masond accepted it; waiting for a view in which the task has changed.
        case accepted
        /// The connection went away before an answer.
        case notSent
    }

    /// A batch's place among the task ids a pending command is kept under: batch and task ids
    /// are both small numbers, so a batch's is lifted clear of every task's.
    public static func batchKey(_ batch: UInt64) -> UInt64 { (1 << 62) | batch }

    /// The key a command about a named target is kept under (a provider, node, project, setting).
    public static func namedKey(_ kind: String, _ name: String) -> String { kind + ":" + name }

    /// How many later sidebar or task views are waited for before the action is offered again.
    public static let viewsToWait = 3

    /// The kind of a model server's start and stop: they end on the live view, not the usage view.
    public static let serverKind = "provider-server"
    /// The body that marks a start as cancelling a waiting stop, for the control's words.
    static let keepRunningBody = "{\"keep\":true}"

    public let id: String
    /// The row's action name: "approve", "retry", "cancel", "land_now", ...
    public let action: String
    /// The task it is about.
    public let task: UInt64
    public let sent: Date
    public var stage: Stage = .sending
    /// The task's state and allowed actions when the command was sent.
    let baseline: String
    var viewsSeen = 0
    /// "kind:name" for a command that is not about a task (task #2580); nil for a task's.
    public var named: String?
    /// For a provider pause or resume: the `paused` value the card must show before it ends.
    var expectPaused: Bool?
    /// For an answer, the text sent ("1", "2", ...), so the card can tell which option row is pending.
    public var answerText = ""

    /// `answerText` of the command that drops an answer's wait.
    public static let dropWaitText = "drop_wait"

    /// How long a command may go without any result before it is given up as lost.
    public static let answerTimeout: TimeInterval = 30
    public static let timeoutMessage = "No answer from masond in 30 s; press again to resend"

    /// What the control says while this is pending.
    public var label: String {
        if answerText == PendingCommand.dropWaitText, stage == .sending { return "Dropping the wait…" }
        let v = named == nil ? Self.verbs(action) : Self.namedVerbs(action)
        switch stage {
        case .sending: return v.now
        case .accepted: return v.done + (named == nil ? ", waiting for the pipeline…" : ", waiting for the view…")
        case .notSent: return "Not sent: reconnecting"
        }
    }

    /// Where a refused command's reason is drawn: the decision card for an answer, the task page's
    /// action error for the rest, the landing page's result line for batch keys. Every action
    /// `describe` returns must have an entry (a test enumerates them).
    public static func refusalShownAt(action: String) -> String? {
        switch action {
        case "answer": return "decision card"
        case "land_now_batch": return "landing page"
        case "approve", "reject", "retry", "cancel", "explore_anyway", "diagnose", "skip_test",
             "skip_all_tests", "land_now", "force", "unblock", "block", "revive", "defer", "undefer",
             "set_placement", "set_priority":
            return "task page"
        default: return nil
        }
    }

    /// Where a refused command about a named target says why: beside the control that was pressed.
    public static func refusalShownAt(kind: String) -> String { "next to the control" }

    /// The verbs of commands about a named target. Anything without a better verb: "Working on it…".
    public static func namedVerbs(_ action: String) -> (now: String, done: String) {
        switch action {
        case "pause", "pause_provider": return ("Pausing…", "Paused")
        case "resume", "resume_provider": return ("Resuming…", "Resumed")
        case "stop_server": return ("Stopping…", "Stopped")
        case "start_server": return ("Starting…", "Started")
        case "keep_server": return ("Keeping it running…", "Kept running")
        case "order_providers": return ("Saving order…", "Order saved")
        case "close_window": return ("Closing window…", "Window closed")
        case "add_provider": return ("Adding…", "Added")
        case "remove_provider": return ("Removing…", "Removed")
        case "test_provider": return ("Testing…", "Tested")
        case "move_task": return ("Moving…", "Moved")
        case "set_routing", "set_policy", "set_limit", "set_gate", "save_settings", "save_remote", "save_review", "save_notify":
            return ("Saving…", "Saved")
        case "revoke_device": return ("Revoking…", "Revoked")
        case "set_tier_model": return ("Saving model…", "Model saved")
        case "set_provider_label": return ("Saving name…", "Name saved")
        case "add_task": return ("Filing…", "Filed")
        case "answer": return ("Sending answer…", "Answer sent")
        case "pair_code": return ("Making code…", "Code made")
        case "update": return ("Updating…", "Update started")
        default: return ("Working on it…", "Done")
        }
    }

    /// A command about a named target: its action, the target and whether a second press while it
    /// is pending is refused. nil for a read (GET, a list query) and for the announcer's claim.
    struct NamedTarget: Equatable {
        var action: String
        var kind: String
        var name: String
        var expectPaused: Bool?
        var exclusive = true
        var key: String { PendingCommand.namedKey(kind, name) }
    }

    static func describeNamed(_ c: Mason_V1_Command) -> NamedTarget? {
        switch c.body {
        case .addTask(let x)?: return NamedTarget(action: "add_task", kind: "project", name: x.project)
        case .closeWindow(let x)?: return NamedTarget(action: "close_window", kind: "close_window", name: x.project)
        case .pause(let x)?: return NamedTarget(action: "pause", kind: "work", name: x.project)
        case .resume(let x)?: return NamedTarget(action: "resume", kind: "work", name: x.project)
        case .setLimit(let x)?: return NamedTarget(action: "set_limit", kind: "limit", name: x.resource)
        case .setTierModel(let x)?:
            return NamedTarget(action: "set_tier_model", kind: "tier-model", name: MonitorModel.tierCellName(adapter: x.adapter, tier: x.tier, level: x.level))
        case .setProviderLabel(let x)?: return NamedTarget(action: "set_provider_label", kind: "provider-label", name: x.name)
        case .setGate(let x)?: return NamedTarget(action: "set_gate", kind: "gate", name: x.name)
        case .payDebt(let x)?: return NamedTarget(action: "pay_debt", kind: "debt", name: String(x.debt))
        case .waiveDebt(let x)?: return NamedTarget(action: "waive_debt", kind: "debt", name: String(x.debt))
        case .answer(let x)?: return NamedTarget(action: "answer", kind: "answer", name: String(x.task))
        case .release(let x)?:
            return NamedTarget(action: "release_" + x.action, kind: "release", name: [x.project, x.train, x.action, x.id].joined(separator: "/"))
        case .raw(let r)?:
            var n = describeRaw(method: r.method, path: r.path)
            if n?.action == "start_server" && r.json == keepRunningBody { n?.action = "keep_server" }
            return n
        default: return nil
        }
    }

    /// The path of a raw command, cut into the target it is about.
    static func describeRaw(method: String, path: String) -> NamedTarget? {
        let m = method.uppercased()
        guard m == "POST" || m == "PUT" || m == "DELETE" else { return nil }
        let seg = path.split(separator: "?").first.map(String.init)?.split(separator: "/").map(String.init) ?? []
        guard let first = seg.first else { return nil }
        // Background traffic, and chat messages that show their own working state.
        if path == "/announce/claim" { return nil }
        if first == "sessions", seg.last == "messages" { return nil }
        func t(_ action: String, _ kind: String, _ name: String, paused: Bool? = nil, exclusive: Bool = true) -> NamedTarget {
            NamedTarget(action: action, kind: kind, name: name, expectPaused: paused, exclusive: exclusive)
        }
        switch (first, seg.count) {
        case ("providers", 1): return t("add_provider", "providers", "add")
        case ("providers", 2) where seg[1] == "order": return t("order_providers", "providers", "order")
        case ("providers", 3) where seg[2] == "pause": return t("pause_provider", "provider", seg[1], paused: true)
        case ("providers", 3) where seg[2] == "resume": return t("resume_provider", "provider", seg[1], paused: false)
        case ("providers", 4) where seg[2] == "server" && (seg[3] == "stop" || seg[3] == "start"):
            return t(seg[3] + "_server", serverKind, seg[1])
        case ("providers", 3) where seg[2] == "test": return t("test_provider", "provider", seg[1])
        case ("llm", 2) where seg[1] == "routing": return t("set_routing", "setting", "routing")
        case ("llm", 2) where seg[1] == "policy": return t("set_policy", "setting", "policy")
        case ("tasks", 3) where seg[2] == "move": return t("move_task", "provider-move", seg[1])
        case ("projects", _) where seg.count >= 3 && seg[2] == "editor":
            return t("editor_" + seg[3...].joined(separator: "_"), "editor", seg[1], exclusive: false)
        case ("devices", 3) where seg[2] == "revoke": return t("revoke_device", "device", seg[1])
        case ("pair", _): return t("pair_code", "pairing", "code")
        case ("review", 1): return t("save_review", "setting", "review")
        case ("remote", 1): return t("save_remote", "setting", "remote:" + path)
        case ("notify", 2) where seg[1] == "settings": return t("save_notify", "setting", "notify")
        case ("update", _): return t("update", "update", seg.joined(separator: "/"))
        default: return t("raw_" + seg.joined(separator: "_"), seg[0], seg.joined(separator: "/"))
        }
    }

    static func verbs(_ action: String) -> (now: String, done: String) {
        switch action {
        case "approve": return ("Approving…", "Approved")
        case "reject": return ("Rejecting…", "Rejected")
        case "retry": return ("Retrying…", "Retried")
        case "cancel": return ("Cancelling…", "Cancelled")
        case "defer": return ("Deferring…", "Deferred")
        case "undefer": return ("Restoring…", "Restored")
        case "revive": return ("Reviving…", "Revived")
        case "explore_anyway": return ("Exploring…", "Asked to explore")
        case "land_now", "land_now_batch": return ("Landing…", "Landing requested")
        case "force": return ("Forcing…", "Forced")
        case "skip_test": return ("Skipping…", "Skipped")
        case "skip_all_tests": return ("Skipping all testing…", "Immune to testing")
        case "answer": return ("Sending answer…", "Answer sent")
        case "diagnose": return ("Asking…", "Diagnosis started")
        case "block": return ("Adding blocker…", "Blocker added")
        case "unblock": return ("Releasing…", "Released")
        case "pause": return ("Pausing…", "Paused")
        case "resume": return ("Resuming…", "Resumed")
        case "set_placement": return ("Changing where runs go…", "Changed")
        case "set_priority": return ("Changing priority…", "Priority changed")
        case "set_limit": return ("Saving…", "Saved")
        case "add_task": return ("Filing…", "Filed")
        default:
            let name = action.replacingOccurrences(of: "_", with: " ")
            return (name + "…", name)
        }
    }

    /// The action and task a command is about; nil for one that is not about one task (pause, limits, add task, raw), which is not tracked.
    static func describe(_ c: Mason_V1_Command) -> (action: String, task: UInt64)? {
        switch c.body {
        case .cancel(let x)?: return ("cancel", x.task)
        case .retry(let x)?: return ("retry", x.task)
        case .approve(let x)?: return ("approve", x.task)
        case .approveHold(let x)?: return ("approve", x.task)
        case .reject(let x)?: return ("reject", x.task)
        case .exploreAnyway(let x)?: return ("explore_anyway", x.task)
        case .answer(let x)?: return ("answer", x.task)
        case .diagnose(let x)?: return ("diagnose", x.task)
        case .skip(let x)?: return (x.allTests ? "skip_all_tests" : "skip_test", x.task)
        case .landNow(let x)?: return ("land_now", x.task)
        case .landNowBatch(let x)?: return ("land_now_batch", batchKey(x.batch))
        case .force(let x)?: return ("force", x.task)
        case .unblock(let x)?: return ("unblock", x.task)
        case .block(let x)?: return ("block", x.task)
        case .revive(let x)?: return ("revive", x.task)
        case .defer(let x)?: return ("defer", x.task)
        case .undefer(let x)?: return ("undefer", x.task)
        case .setTaskPriority(let x)?: return ("set_priority", x.task)
        case .setPlacement(let x)?:
            let scope: PlacementScope = x.scope == "task" ? .task(x.task) : x.scope == "project" ? .project(x.project) : .global
            return ("set_placement", placementKey(scope))
        default: return nil
        }
    }
}

extension MonitorModel {
    /// The pending command for this action on this task, if any.
    public func pendingCommand(task: UInt64, action: String) -> PendingCommand? {
        pending.values.first { $0.task == task && $0.action == action }
    }

    /// What a control for this action should say instead of its name; nil when nothing is pending.
    public func pendingLabel(task: UInt64, action: String) -> String? {
        pendingCommand(task: task, action: action)?.label
    }

    /// True while any command about this task is pending: its other controls are disabled too.
    public func isBusy(task: UInt64) -> Bool {
        pending.values.contains { $0.task == task }
    }

    /// The pending command for a named target (a provider, node, project, setting), if any.
    public func pendingNamed(_ kind: String, _ name: String) -> PendingCommand? {
        let key = PendingCommand.namedKey(kind, name)
        return pending.values.first { $0.named == key }
    }

    /// What the control for this target says while its command is pending; nil when nothing is.
    public func pendingLabel(kind: String, name: String) -> String? { pendingNamed(kind, name)?.label }

    /// True while a command about this target is pending: its control is disabled.
    public func isPending(kind: String, name: String) -> Bool { pendingNamed(kind, name) != nil }

    /// The daemon's refusal (or the timeout) of the last command about this target.
    public func namedError(kind: String, name: String) -> String? { namedErrors[PendingCommand.namedKey(kind, name)] }

    /// The pending label of the raw command to `path`, for a control that has no name of its own.
    public func pendingLabel(path: String) -> String? {
        guard let n = PendingCommand.describeRaw(method: "POST", path: path) else { return nil }
        return pendingLabel(kind: n.kind, name: n.name)
    }

    /// The provider card pending commands are checked against.
    func providerPaused(_ name: String) -> Bool? {
        usage?.providers.first { $0.name == name }.map { ProviderAvailability(rawValue: $0.availability) == .paused }
    }

    /// The server state the live view shows for an account, "" when it shows none.
    func providerServerState(_ name: String) -> String { providerLive.slot(name).row?.serverState ?? "" }

    private func serverName(_ p: PendingCommand) -> String? {
        let prefix = PendingCommand.serverKind + ":"
        guard let key = p.named, key.hasPrefix(prefix) else { return nil }
        return String(key.dropFirst(prefix.count))
    }

    /// True when the view now shows what a named command was after.
    func namedShowsChange(_ p: PendingCommand) -> Bool {
        if let name = serverName(p) { return providerServerState(name) != p.baseline }
        guard let want = p.expectPaused, let key = p.named, key.hasPrefix("provider:") else { return true }
        return providerPaused(String(key.dropFirst("provider:".count))) == want
    }

    /// The daemon's refusal of the last command about this task, shown beside its controls.
    public func actionError(task: UInt64) -> String? { actionErrors[task] }

    /// What the decision card shows as a refusal: this task's error, else the last result.
    public func cardRefusal(task: UInt64) -> String? { actionErrors[task] ?? lastResult }

    /// A command that has had no result for `answerTimeout` is lost: say so and free the control.
    /// `.accepted` and `.notSent` entries are left alone.
    func expireUnanswered(now: Date) {
        for (id, p) in pending where p.stage == .sending && now.timeIntervalSince(p.sent) >= PendingCommand.answerTimeout {
            pending[id] = nil
            if let key = p.named {
                namedErrors[key] = PendingCommand.timeoutMessage
            } else if p.task & (1 << 62) != 0 {
                lastResult = PendingCommand.timeoutMessage
            } else {
                actionErrors[p.task] = PendingCommand.timeoutMessage
            }
        }
    }

    /// The sidebar's row for a task, so its page can be drawn before masond sends the task view.
    public func sidebarRow(_ task: UInt64) -> TaskRow? {
        for s in liveSidebar?.sections ?? [] {
            if let r = s.rows.first(where: { $0.id == task }) { return r }
        }
        return nil
    }

    /// The state, allowed actions and priority the sidebar (or the open task page) shows for a task.
    func signature(task: UInt64) -> String {
        var row = sidebarRow(task)
        if row == nil, let d = taskDetail, d.hasRow, d.row.id == task { row = d.row }
        guard let r = row else { return "" }
        return r.state + "|" + r.allowedActions.joined(separator: ",") + "|" + r.priority
    }

    /// Records the command as pending. False when one for the same control is already in flight.
    func beginPending(_ c: inout Mason_V1_Command) -> Bool {
        guard c.id.isEmpty, let (action, task) = PendingCommand.describe(c) else { return beginNamedPending(&c) }
        if let other = pending.values.first(where: { $0.task == task }) {
            let msg = "Still waiting for \(other.label) on this task"
            if task & (1 << 62) != 0 { lastResult = msg } else { actionErrors[task] = msg }
            return false
        }
        nextActionId += 1
        c.id = "act:\(action):\(task):\(nextActionId)"
        actionErrors[task] = nil
        pending[c.id] = PendingCommand(id: c.id, action: action, task: task, sent: Date(), baseline: signature(task: task))
        if case .answer(let a)? = c.body { pending[c.id]?.answerText = a.cancelWait ? PendingCommand.dropWaitText : a.answer }
        return true
    }

    /// Records a command about a named target. Always true: the pressed control is disabled, not the model.
    func beginNamedPending(_ c: inout Mason_V1_Command) -> Bool {
        guard let n = PendingCommand.describeNamed(c) else { return true }
        let key = n.key
        // The control is disabled while pending, so a second press cannot normally happen; one that
        // does (another window, a script) is sent; one with a fixed id ("remote-save") replaces the earlier entry, whose answer is the same.
        nextActionId += 1
        if c.id.isEmpty { c.id = "act:\(n.action):\(key):\(nextActionId)" }
        namedErrors[key] = nil
        let baseline = n.kind == PendingCommand.serverKind ? providerServerState(n.name) : ""
        var p = PendingCommand(id: c.id, action: n.action, task: 0, sent: Date(), baseline: baseline)
        p.named = key
        p.expectPaused = n.expectPaused
        pending[c.id] = p
        return true
    }

    func settle(result r: Mason_V1_CommandResult) {
        defer { finishSkipBatch() }
        guard var p = pending[r.id] else { return }
        if let key = p.named {
            if !r.ok {
                pending[r.id] = nil
                namedErrors[key] = r.error
                return
            }
            // The live view shows the change; ask now rather than at its next turn.
            if serverName(p) != nil { askProviderLive() }
            if namedShowsChange(p) {
                pending[r.id] = nil
            } else {
                p.stage = .accepted
                pending[r.id] = p
            }
            return
        }
        if !r.ok {
            pending[r.id] = nil
            actionErrors[p.task] = r.error
        } else if p.task != 0 && signature(task: p.task) != p.baseline {
            pending[r.id] = nil
        } else {
            p.stage = .accepted
            pending[r.id] = p
        }
    }

    /// A sidebar or task view arrived: an accepted command ends when its task changed, or after
    /// `viewsToWait` views that did not change it.
    func settleAfterView(usage: Bool = false, live: Bool = false) {
        for (id, var p) in pending where p.stage == .accepted && (p.named != nil) == usage && (serverName(p) != nil) == live {
            p.viewsSeen += 1
            if p.named != nil {
                if namedShowsChange(p) || p.viewsSeen >= PendingCommand.viewsToWait { pending[id] = nil } else { pending[id] = p }
                continue
            }
            if (p.task != 0 && signature(task: p.task) != p.baseline) || p.viewsSeen >= PendingCommand.viewsToWait {
                pending[id] = nil
            } else {
                pending[id] = p
            }
        }
    }

    func markPendingNotSent() {
        for (id, var p) in pending where p.stage == .sending {
            if let key = p.named {
                // Nothing will answer it: free the control and say so beside it.
                pending[id] = nil
                namedErrors[key] = "Not sent: reconnecting; press again"
                continue
            }
            p.stage = .notSent
            pending[id] = p
        }
    }
}
