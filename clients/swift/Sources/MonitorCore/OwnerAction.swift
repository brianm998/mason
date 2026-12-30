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
        /// Undo is offered when the daemon says the tick can be taken back (#2328).
        public var canUndo: Bool = false
        /// 1-based position in the checklist.
        public var number: Int = 0
        /// The instructions as typed blocks, ready to draw (#2327).
        public var blocks: [Block] = []
    }

    /// A run of text: plain, or an inline `code` span.
    public enum Run: Equatable, Sendable {
        case plain(String)
        case code(String)
    }

    /// One typed part of an item's instructions, as the card draws it.
    public enum Block: Equatable, Sendable {
        case text([Run])
        /// A command to run; `caption` names host and dir ("on marmot in ~/x"), empty when neither.
        case command(run: String, caption: String)
        /// A file edit: the path, the action in words, the content.
        case edit(file: String, action: String, content: String)
        case content(label: String, text: String)
    }

    /// Splits text into plain and `code` runs. An unmatched backtick and an empty span stay plain.
    public static func inlineRuns(_ s: String) -> [Run] {
        var out: [Run] = []
        var plain = ""
        func flush() { if !plain.isEmpty { out.append(.plain(plain)); plain = "" } }
        let chars = Array(s)
        var i = 0
        while i < chars.count {
            if chars[i] == "`", i + 1 < chars.count, let j = chars[(i + 1)...].firstIndex(of: "`"), j > i + 1 {
                flush()
                out.append(.code(String(chars[(i + 1)..<j])))
                i = j + 1
            } else {
                plain.append(chars[i])
                i += 1
            }
        }
        flush()
        return out
    }

    public static func caption(host: String, dir: String) -> String {
        switch (host.isEmpty, dir.isEmpty) {
        case (true, true): return ""
        case (false, true): return "on \(host)"
        case (true, false): return "in \(dir)"
        case (false, false): return "on \(host) in \(dir)"
        }
    }

    public static func block(_ b: Mason_V1_OwnerActionBlock) -> Block {
        switch b.kind {
        case "command": return .command(run: b.run, caption: caption(host: b.host, dir: b.dir))
        case "edit":
            return .edit(file: b.file, action: b.action == "replace" ? "replace the file with" : "add these lines",
                         content: b.text)
        case "content": return .content(label: b.label, text: b.text)
        default: return .text(inlineRuns(b.text))
        }
    }

    /// A done card shows only its header unless the owner opened it.
    public static func isCollapsed(_ r: Row, expanded: Bool) -> Bool { r.done && !expanded }

    /// "All done: closes in 12 s" while the close grace runs; nil when there is none.
    public static func closingText(closesAtMs: UInt64, nowMs: UInt64) -> String? {
        guard closesAtMs > 0 else { return nil }
        let left = closesAtMs > nowMs ? (closesAtMs - nowMs + 999) / 1000 : 0
        return "All done: closes in \(left) s"
    }

    /// The progress line: the closing text during the grace, else "N of M done".
    public static func progressLine(_ d: Mason_V1_TaskDetailView, nowMs: UInt64) -> String {
        closingText(closesAtMs: d.ownerActionClosesAtMs, nowMs: nowMs) ?? progressLine(d)
    }

    /// What the page's "Task" section shows: an owner-action task shows the filer's summary only.
    public static func taskText(_ d: Mason_V1_TaskDetailView) -> String {
        isOwnerAction(d) ? d.ownerActionSummary : d.body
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
        d.ownerAction.enumerated().map { n, i in
            let done = isDone(i)
            return Row(
                name: i.name, kind: kind(scope: i.scope), how: i.how,
                encoding: i.encode.isEmpty ? "" : "Encoding: \(i.encode)",
                verify: i.verify, chip: chip(i), done: done, canTick: !done,
                canUndo: i.canUntick, number: n + 1, blocks: i.blocks.map(block))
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

    /// Undo: takes a tick back. Its result id is a tick's, so a refusal shows on the same card.
    public static func untickRequest(task: UInt64, item: String) -> (method: String, path: String, json: String, id: String) {
        ("POST", "/tasks/\(task)/untick", "{\"item\":\(json(item))}", "oa-tick:\(task):\(item)")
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

    /// Undo on one item: take its tick back.
    public func untickOwnerItem(task: UInt64, item: String) {
        ownerActionErrors[OwnerAction.errorKey(task: task, item: item)] = nil
        let r = OwnerAction.untickRequest(task: task, item: item)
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
                openSession(o.id, from: .help(UInt64(r.id.dropFirst("oa-help:".count)) ?? 0), kind: o.kind,
                            seed: o.created ? o.draft : nil)
            } else if !r.ok {
                chatOpenError = r.error
            }
        }
    }
}
