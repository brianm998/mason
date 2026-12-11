// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The page of an owner-action task (#2251): a checklist the owner works through, a Done button
/// on each item not done, and Get help. The view only draws what this decides.
public enum OwnerAction {
    /// The wait reason the daemon shows for such a task.
    public static let waitText = "owner action"

    /// One row of the checklist.
    public struct Row: Equatable, Sendable {
        public var name: String
        /// "secret", "variable" or "step".
        public var kind: String
        public var how: String
        /// "Encoding: base64", or empty when the value is plain.
        public var encoding: String
        public var verify: String
        /// "Done", "Present", "Missing" or "Can't verify: tick when done".
        public var chip: String
        public var done: Bool
        /// A Done button is offered only while the item is not done.
        public var canTick: Bool
    }

    public static func isOwnerAction(_ d: Mason_V1_TaskDetailView) -> Bool { !d.ownerAction.isEmpty }

    public static func kind(scope: String) -> String {
        switch scope {
        case "manual": return "step"
        case "var": return "variable"
        default: return "secret"
        }
    }

    /// An item is done when the owner ticked it or the daemon found the value present.
    public static func isDone(_ i: Mason_V1_OwnerActionItem) -> Bool {
        i.ticked || i.status == "ticked" || i.status == "present"
    }

    public static func chip(_ i: Mason_V1_OwnerActionItem) -> String {
        if i.ticked || i.status == "ticked" { return "Done" }
        switch i.status {
        case "present": return "Present"
        case "missing": return "Missing"
        case "cant_verify": return "Can't verify: tick when done"
        default: return i.statusText.isEmpty ? "Missing" : i.statusText
        }
    }

    public static func rows(_ d: Mason_V1_TaskDetailView) -> [Row] {
        d.ownerAction.map { i in
            let done = isDone(i)
            return Row(
                name: i.name, kind: kind(scope: i.scope), how: i.how,
                encoding: i.encode.isEmpty ? "" : "Encoding: \(i.encode)",
                verify: i.verify, chip: chip(i), done: done, canTick: !done)
        }
    }

    public static func doneCount(_ d: Mason_V1_TaskDetailView) -> Int { d.ownerAction.filter(isDone).count }

    /// "4 of 13 done".
    public static func progressLine(_ d: Mason_V1_TaskDetailView) -> String {
        "\(doneCount(d)) of \(d.ownerAction.count) done"
    }

    /// The summary line's wait text: "owner action" becomes "owner action: 4 of 13 done".
    public static func summaryText(_ why: String, detail d: Mason_V1_TaskDetailView) -> String {
        guard isOwnerAction(d), why == waitText else { return why }
        return "\(waitText): \(progressLine(d))"
    }

    /// What the page keeps or drops. A code task keeps everything.
    public struct Controls: Equatable, Sendable {
        public var skipAllTesting: Bool
        public var runsOn: Bool
        public var cpu: Bool
        public var steps: Bool
        public var stepSquares: Bool
        public var cancel: Bool
        public var addBlocker: Bool
    }

    public static func controls(_ d: Mason_V1_TaskDetailView) -> Controls {
        let code = !isOwnerAction(d)
        return Controls(skipAllTesting: code, runsOn: code, cpu: code, steps: code, stepSquares: code,
                        cancel: true, addBlocker: true)
    }

    // MARK: commands

    static func json(_ s: String) -> String {
        guard let d = try? JSONSerialization.data(withJSONObject: [s]), let t = String(data: d, encoding: .utf8) else { return "\"\"" }
        return String(t.dropFirst().dropLast())
    }

    public static func tickRequest(task: UInt64, item: String) -> (method: String, path: String, json: String, id: String) {
        ("POST", "/tasks/\(task)/tick", "{\"item\":\(json(item))}", "oa-tick:\(task):\(item)")
    }

    public static func helpRequest(task: UInt64, item: String? = nil) -> (method: String, path: String, json: String, id: String) {
        let body = item.map { "{\"item\":\(json($0))}" } ?? "{}"
        return ("POST", "/tasks/\(task)/help", body, "oa-help:\(task)")
    }

    /// The key of a row's inline refusal.
    public static func errorKey(task: UInt64, item: String) -> String { "\(task):\(item)" }

    /// The (task, item) a tick result id is about.
    public static func parseTickId(_ id: String) -> (task: UInt64, item: String)? {
        guard id.hasPrefix("oa-tick:") else { return nil }
        let rest = id.dropFirst("oa-tick:".count)
        guard let c = rest.firstIndex(of: ":"), let t = UInt64(rest[..<c]) else { return nil }
        return (t, String(rest[rest.index(after: c)...]))
    }
}

extension MonitorModel {
    /// Done on one item: tick it. The daemon's refusal shows on that row.
    public func tickOwnerItem(task: UInt64, item: String) {
        ownerActionErrors[OwnerAction.errorKey(task: task, item: item)] = nil
        let r = OwnerAction.tickRequest(task: task, item: item)
        raw(r.method, r.path, json: r.json, id: r.id)
    }

    /// Get help: open the help chat (of one item, or of the whole task) in the chat dialog.
    public func openOwnerActionHelp(task: UInt64, item: String? = nil) {
        chatOpenError = nil
        let r = OwnerAction.helpRequest(task: task, item: item)
        raw(r.method, r.path, json: r.json, id: r.id)
    }

    func handleOwnerAction(result r: Mason_V1_CommandResult) {
        if let (t, item) = OwnerAction.parseTickId(r.id) {
            ownerActionErrors[OwnerAction.errorKey(task: t, item: item)] = r.ok ? nil : r.error
        }
        if r.id.hasPrefix("oa-help:") {
            if r.ok, let o = OwnerSessionOpened(json: r.json) {
                openOwnerSession(o.id, seed: o.created ? o.draft : nil)
            } else if !r.ok {
                chatOpenError = r.error
            }
        }
    }
}
