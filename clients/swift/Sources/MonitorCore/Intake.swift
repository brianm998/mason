// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The Intake page (#1752): every issue that reaches the owner from a tracker, in one list,
/// grouped by what it needs next. Built from the header's candidates and not-imported list and
/// the sidebar's imported proposals with their refine state, so it follows the project filter
/// the daemon already applied.
public enum IntakeGroup: String, CaseIterable, Sendable {
    case new, proposed, refining, needsYou, waiting, ready, split, blocked

    public var title: String {
        switch self {
        case .new: return "New"
        case .proposed: return "Proposed"
        case .refining: return "Refining"
        case .needsYou: return "Needs you"
        case .waiting: return "Waiting on reporter"
        case .ready: return "Ready"
        case .split: return "Split proposed"
        case .blocked: return "Blocked"
        }
    }
}

/// One line of the Intake page.
public struct IntakeEntry: Identifiable, Equatable, Sendable {
    public var id: String { "intake:\(project):\(number)" }
    public var group: IntakeGroup
    public var project: String
    public var number: UInt64
    public var title: String
    /// The imported task, 0 for a candidate or a not-imported issue (nothing to approve yet).
    public var task: UInt64
    /// The brief's one line once refined; for a candidate or a blocked issue, why it is listed.
    public var summary: String
    public var author: String
    public var outsider: Bool
    public var createdMs: UInt64
    public var labels: [String]
    public var url: String
    public var brief: Mason_V1_IntakeRefine?
    /// The issue's text as imported; untrusted, shown as plain text.
    public var body = ""

    public static func == (a: IntakeEntry, b: IntakeEntry) -> Bool {
        a.id == b.id && a.group == b.group && a.task == b.task && a.summary == b.summary
            && a.title == b.title && a.brief == b.brief
    }
}

extension MonitorModel {
    /// The group a proposed import belongs to, from its refine state.
    public static func intakeGroup(_ r: Mason_V1_IntakeRefine) -> IntakeGroup {
        if r.marker == "refining" { return .refining }
        switch r.verdict {
        case "needs_owner": return .needsYou
        case "split": return .split
        case "ready": return .ready
        default: return .proposed
        }
    }

    /// Every entry, in group order (see `IntakeGroup`), and within a group by project then issue
    /// number. A group with no entries is absent (Waiting on reporter stays hidden until the
    /// daemon sends that state).
    public func intakeEntries() -> [IntakeEntry] {
        var out: [IntakeEntry] = []
        for c in header?.candidates ?? [] {
            out.append(IntakeEntry(group: .new, project: c.project, number: c.number, title: c.title, task: 0,
                                   summary: c.reason, author: c.author, outsider: c.outsider, createdMs: c.createdMs,
                                   labels: c.labels, url: c.url, brief: nil))
        }
        for r in sectionSidebar("proposed_imports")?.rows ?? [] where r.issue != 0 {
            let brief: Mason_V1_IntakeRefine? = r.hasRefine ? r.refine : nil
            let group = brief.map(MonitorModel.intakeGroup) ?? .proposed
            out.append(IntakeEntry(group: group, project: r.project, number: r.issue, title: r.title, task: r.id,
                                   summary: brief?.summary ?? "", author: "", outsider: false,
                                   createdMs: r.enqueuedMs, labels: [], url: r.issueURL, brief: brief, body: r.body))
        }
        for p in header?.pendingIssues ?? [] {
            out.append(IntakeEntry(group: .blocked, project: p.project, number: p.number, title: p.title, task: 0,
                                   summary: p.reason, author: "", outsider: false, createdMs: 0, labels: [],
                                   url: p.url, brief: nil))
        }
        let order = IntakeGroup.allCases
        return out.enumerated().sorted { a, b in
            let (x, y) = (order.firstIndex(of: a.element.group)!, order.firstIndex(of: b.element.group)!)
            if x != y { return x < y }
            if a.element.project != b.element.project { return a.element.project < b.element.project }
            if a.element.number != b.element.number { return a.element.number < b.element.number }
            return a.offset < b.offset
        }.map(\.element)
    }

    /// The groups that have entries, in order.
    public func intakeGroups() -> [(group: IntakeGroup, entries: [IntakeEntry])] {
        let all = intakeEntries()
        return IntakeGroup.allCases.compactMap { g in
            let es = all.filter { $0.group == g }
            return es.isEmpty ? nil : (g, es)
        }
    }

    /// The Intake tile's count: everything waiting on the owner or about to be (all but
    /// Refining), so a quiet funnel shows nothing.
    public var intakeCount: Int { intakeEntries().filter { $0.group != .refining }.count }

    /// Issues that need the owner to answer (`needs_owner`): counted with the attention total on
    /// the page's own header.
    public var intakeNeedsYouCount: Int { intakeEntries().filter { $0.group == .needsYou }.count }

    // MARK: actions (owner only; each is one request the daemon checks again)

    private func intakeJSON(_ d: [String: Any]) -> String {
        guard let data = try? JSONSerialization.data(withJSONObject: d, options: [.sortedKeys]),
              let s = String(data: data, encoding: .utf8) else { return "{}" }
        return s
    }

    /// Take a candidate: `queued` enqueues it, otherwise it is proposed.
    public func intakeTake(project: String, number: UInt64, queued: Bool) {
        raw("POST", "/intake/\(project)/\(number)/take", json: intakeJSON(["as": queued ? "queued" : "proposed"]))
    }

    public func intakeDismiss(project: String, number: UInt64, reason: String) {
        raw("POST", "/intake/\(project)/\(number)/dismiss", json: intakeJSON(["reason": reason]))
    }

    /// Run refine again, with an owner note when there is one.
    public func intakeRefine(task: UInt64, note: String = "") {
        let n = note.trimmingCharacters(in: .whitespacesAndNewlines)
        raw("POST", "/tasks/\(task)/refine", json: intakeJSON(n.isEmpty ? [:] : ["note": n]))
    }

    /// An owner note on the task. `post` also writes it to the issue: the caller confirms first.
    public func intakeNote(task: UInt64, text: String, post: Bool) {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty else { return }
        raw("POST", "/tasks/\(task)/notes", json: intakeJSON(["text": t, "post": post]))
    }

    /// Approve: a ready brief skips explore; `explore` keeps it.
    public func intakeApprove(task: UInt64, explore: Bool) {
        raw("POST", "/tasks/\(task)/approve", json: intakeJSON(explore ? ["explore": true] : [:]))
    }

    /// Approve the split the brief proposes (the daemon refuses it before it supports it).
    public func intakeApproveSplit(task: UInt64) {
        raw("POST", "/tasks/\(task)/approve", json: intakeJSON(["split": true]))
    }

    /// Keep edited parts; a part with `drop` set goes. Order is the array's order.
    public func intakeSaveSplit(task: UInt64, parts: [IntakePartEdit]) {
        let ps: [[String: Any]] = parts.map {
            var p: [String: Any] = ["title": $0.title, "body": $0.body, "priority": $0.priority,
                                    "exit_test": $0.exitTest, "after": $0.after.map { Int($0) }]
            if $0.drop { p["drop"] = true }
            return p
        }
        raw("POST", "/tasks/\(task)/split", json: intakeJSON(["parts": ps]))
    }

    /// What Ask reporter starts from: the brief's questions for the reporter, one per line.
    public static func askReporterText(_ b: Mason_V1_IntakeRefine) -> String {
        b.questionsForReporter.map { "- \($0)" }.joined(separator: "\n")
    }

    /// The buttons the detail shows for an entry, by verdict (ids are what the views draw).
    public static func intakeButtons(_ e: IntakeEntry, splitSupported: Bool) -> [String] {
        switch e.group {
        case .new: return ["Enqueue", "Propose", "Dismiss", "Open issue"]
        case .needsYou: return ["Answer", "Ask reporter", "Approve anyway", "Dismiss"]
        case .ready: return ["Approve", "Approve and explore", "Ask reporter", "Reject"]
        case .split:
            return (splitSupported ? ["Approve split"] : []) + ["Approve as one", "Reject"]
        case .proposed, .waiting: return ["Enqueue", "Refine", "Add note", "Dismiss", "Open issue"]
        case .refining: return ["Add note", "Open issue"]
        case .blocked: return ["Open issue"]
        }
    }
}

/// One part of a split in the editor.
public struct IntakePartEdit: Equatable, Sendable {
    public var title: String
    public var body: String
    public var priority: String
    public var exitTest: String
    public var after: [UInt32]
    public var drop = false

    public init(_ p: Mason_V1_IntakeSplitPart) {
        title = p.title; body = p.body; priority = p.priority; exitTest = p.exitTest; after = p.after
    }
}
