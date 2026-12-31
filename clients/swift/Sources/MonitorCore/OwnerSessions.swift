// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The owner's chat with an agent (s364) as the dialog shows it, and the sidebar's panel of
/// the open ones (s432). The daemon does the work; this reads what it says (s1661: every message
/// kind, the live text and the session's provider, model and access).
public struct OwnerSessionTranscript: Equatable, Sendable {
    public typealias Message = ChatMessage

    /// What the session's adapter can do (`caps` of `GET /sessions/{id}`).
    public struct Caps: Equatable, Sendable {
        public var textDeltas = false
        public var resume = false
        public var planReports = false
        public var readOnly = true
        public var modelOnResume = false
        public init() {}
    }

    public var id: UInt64 = 0
    public var task: UInt64?
    public var kind = ""
    public var state = ""
    public var working = false
    /// "Claude" or "Codex" while the session is handed off to that app; "" otherwise.
    public var handoffApp = ""
    public var account = ""
    public var provider = ""
    public var model = ""
    public var effort = ""
    /// `read_only` or `write`.
    public var access = "read_only"
    public var caps = Caps()
    /// The agent's text so far in the turn ("" when none).
    public var partial = ""
    public var messages: [ChatMessage] = []

    public init() {}

    /// From the body of `GET /sessions/{id}` (or the `session` of an open or settings answer).
    public init(json: String) {
        self.init()
        guard let d = json.data(using: .utf8),
              let o = (try? JSONSerialization.jsonObject(with: d) as? [String: Any])?["session"] as? [String: Any]
        else { return }
        read(o)
    }

    mutating func read(_ o: [String: Any]) {
        id = (o["id"] as? NSNumber)?.uint64Value ?? 0
        task = (o["task"] as? NSNumber)?.uint64Value
        kind = o["kind"] as? String ?? ""
        state = o["state"] as? String ?? ""
        working = o["working"] as? Bool ?? false
        account = o["account"] as? String ?? ""
        provider = o["provider"] as? String ?? ""
        model = o["model"] as? String ?? ""
        effort = o["effort"] as? String ?? ""
        access = (o["access"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "read_only"
        partial = o["partial"] as? String ?? ""
        handoffApp = (o["handoff"] as? [String: Any])?["app"] as? String ?? ""
        if let c = o["caps"] as? [String: Any] {
            caps.textDeltas = c["text_deltas"] as? Bool ?? false
            caps.resume = c["resume"] as? Bool ?? false
            caps.planReports = c["plan_reports"] as? Bool ?? false
            caps.readOnly = c["read_only"] as? Bool ?? true
            caps.modelOnResume = c["model_on_resume"] as? Bool ?? false
        }
        messages = (o["messages"] as? [[String: Any]] ?? []).map(ChatMessage.init(object:))
    }

    public var ended: Bool { state == "ended" }

    /// The newest row's id the transcript has (0 when none).
    public var newestId: UInt64 { messages.map(\.id).max() ?? 0 }

    /// This fetched transcript with what the pushed updates said to `shown` since the fetch was asked:
    /// their rows, the live text and whether a turn runs. An ended session stays ended.
    func keepingUpdates(of shown: OwnerSessionTranscript) -> OwnerSessionTranscript {
        var t = self
        let known = Set(shown.messages.map(\.id))
        t.messages = (messages.filter { !known.contains($0.id) } + shown.messages).sorted { $0.id < $1.id }
        guard !ended else { return t }
        t.partial = shown.partial
        t.working = shown.working
        if state == "open" || state == "working" { t.state = shown.working ? "working" : "open" }
        return t
    }

    /// Apply a pushed `SessionUpdate` (rows by id: a stored row replaces the one it changes, a new
    /// one is added). Returns false when rows between what the transcript has and what the update
    /// follows are missing: the caller fetches the session again.
    @discardableResult
    public mutating func apply(update u: Mason_V1_SessionUpdate) -> Bool {
        guard id != 0, u.session == id else { return true }
        let gap = !u.messages.isEmpty && u.after > newestId
        for m in u.messages {
            let row = ChatMessage(proto: m)
            if let i = messages.firstIndex(where: { $0.id == row.id }) { messages[i] = row }
            else { messages.append(row); messages.sort { $0.id < $1.id } }
        }
        partial = u.partial
        working = u.working
        if u.working { if state == "open" { state = "working" } }
        else if state == "working" { state = "open" }
        return !gap
    }

    /// The newest `status` row's figures, if any turn reported them.
    public var latestStatus: ChatStatus? { messages.last(where: { $0.kind == "status" })?.status }

    /// The newest `plan` row's items: shown as one checklist, the rows before it are stale.
    public var latestPlan: ChatMessage? { messages.last(where: { $0.kind == "plan" }) }
}

public enum ActiveSessions {
    /// The panel's title; nil when no session is open (the panel is hidden).
    public static func title(_ sessions: [Mason_V1_ActiveSession]) -> String? {
        sessions.isEmpty ? nil : "Active sessions (\(sessions.count))"
    }

    /// The marker beside a session: replying, waiting for the owner, or none.
    public static func marker(_ s: Mason_V1_ActiveSession) -> String {
        if !s.handoffApp.isEmpty { return "open in \(s.handoffApp)" }
        return s.working ? "replying" : (s.waiting ? "waiting for you" : "")
    }
}

/// The answer of opening (or reopening) a session: its id, the drafted first message and whether
/// the session is new.
public struct OwnerSessionOpened: Equatable, Sendable {
    public var id: UInt64
    public var draft: String
    public var created: Bool
    public var kind = ""

    public init?(json: String) {
        guard let d = json.data(using: .utf8),
              let o = (try? JSONSerialization.jsonObject(with: d) as? [String: Any])?["session"] as? [String: Any],
              let id = (o["id"] as? NSNumber)?.uint64Value
        else { return nil }
        self.id = id
        draft = o["draft"] as? String ?? ""
        created = o["created"] as? Bool ?? false
        kind = o["kind"] as? String ?? ""
    }
}
