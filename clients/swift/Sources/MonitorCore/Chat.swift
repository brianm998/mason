// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

// The owner chat's logic (s1661), with no window: the message model of #1620, the markdown the
// transcript draws, the composer's rules, the header line and the picker. `ChatView` in MonitorUI
// only draws what these say, so tests cover every rule without a screen.

// MARK: messages

public struct ChatTool: Equatable, Sendable {
    public var name: String
    public var input: String
}

public struct ChatEdit: Equatable, Sendable {
    public var path: String
    public var tool: String
    /// nil for a Write (a new file).
    public var old: String?
    public var new: String
    public var truncated: Bool
}

public struct ChatPlanItem: Equatable, Sendable {
    public var text: String
    /// `pending`, `doing` or `done`.
    public var status: String
}

public struct ChatStatus: Equatable, Sendable {
    public var account = ""
    public var provider = ""
    public var model = ""
    public var contextUsed: Double?
    public var contextWindow: Double?
    public var inputTokens: Double?
    public var outputTokens: Double?
    public var costUSD: Double?

    /// Used / window, 0...1, nil when either is unknown.
    public var contextFill: Double? {
        guard let u = contextUsed, let w = contextWindow, w > 0 else { return nil }
        return min(1, max(0, u / w))
    }
}

/// A `choices` row: the agent's question with a few options (`offer_choices`).
public struct ChatQuestion: Equatable, Sendable {
    public struct Option: Equatable, Sendable {
        public var label: String
        public var detail: String

        public init(label: String, detail: String = "") {
            self.label = label
            self.detail = detail
        }
    }

    public var question: String
    public var options: [Option]
    /// The recommended option's index (the daemon defaults it to 0).
    public var recommended: Int
    public var multiSelect: Bool

    public init(question: String, options: [Option], recommended: Int, multiSelect: Bool) {
        self.question = question
        self.options = options
        self.recommended = recommended
        self.multiSelect = multiSelect
    }
}

/// One stored message of the chat, whatever the provider: `kind` is `owner`, `agent`, `tool`,
/// `edit`, `plan`, `status` or `notice`; the typed field of its kind carries the `meta`.
public struct ChatMessage: Equatable, Sendable, Identifiable {
    public var id: UInt64
    /// The older field: `owner`, `agent`, or `tool` for every other kind.
    public var role: String
    public var kind: String
    public var text: String
    public var atMs: UInt64 = 0
    public var tool: ChatTool?
    public var edit: ChatEdit?
    public var plan: [ChatPlanItem] = []
    public var status: ChatStatus?
    /// A `choices` row's question and options.
    public var choices: ChatQuestion?
    /// A `suggestion` row's text: the agent's likely next reply for the owner.
    public var suggestion: String?
    /// A notice's `what`: `stopped`, `ended`, `retry`, `interrupted`, `failed`, `settings`, `reopened`.
    public var what = ""
    /// The row's `meta` as JSON text, for the kinds whose fields a feature reads itself (the New
    /// Project notices).
    public var metaJSON = ""

    public init(id: UInt64, role: String, kind: String? = nil, text: String) {
        self.id = id
        self.role = role
        self.kind = kind ?? role
        self.text = text
    }

    init(object o: [String: Any]) {
        let role = o["role"] as? String ?? ""
        let kind = (o["kind"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? role
        self.init(id: (o["id"] as? NSNumber)?.uint64Value ?? 0, role: role, kind: kind, text: o["text"] as? String ?? "")
        atMs = (o["at_ms"] as? NSNumber)?.uint64Value ?? 0
        let meta = o["meta"] as? [String: Any] ?? [:]
        if !meta.isEmpty, let d = try? JSONSerialization.data(withJSONObject: meta) { metaJSON = String(decoding: d, as: UTF8.self) }
        readMeta(meta)
    }

    /// From a pushed `OwnerMessage`, whose `meta` is a JSON string.
    public init(proto m: Mason_V1_OwnerMessage) {
        self.init(id: m.id, role: m.role, kind: m.kind.isEmpty ? m.role : m.kind, text: m.text)
        atMs = m.atMs
        metaJSON = m.meta
        let meta = (m.meta.data(using: .utf8).flatMap { try? JSONSerialization.jsonObject(with: $0) } as? [String: Any]) ?? [:]
        readMeta(meta)
    }

    private mutating func readMeta(_ m: [String: Any]) {
        func num(_ v: Any?) -> Double? { (v as? NSNumber)?.doubleValue }
        switch kind {
        case "tool":
            tool = ChatTool(name: m["name"] as? String ?? "", input: m["input"] as? String ?? "")
        case "edit":
            edit = ChatEdit(
                path: m["path"] as? String ?? "", tool: m["tool"] as? String ?? "",
                old: m["old"] as? String, new: m["new"] as? String ?? "",
                truncated: m["truncated"] as? Bool ?? false)
        case "plan":
            plan = (m["items"] as? [[String: Any]] ?? []).map {
                ChatPlanItem(text: $0["text"] as? String ?? "", status: $0["status"] as? String ?? "pending")
            }
        case "status":
            var s = ChatStatus()
            s.account = m["account"] as? String ?? ""
            s.provider = m["provider"] as? String ?? ""
            s.model = m["model"] as? String ?? ""
            let c = m["context"] as? [String: Any] ?? [:]
            s.contextUsed = num(c["used"])
            s.contextWindow = num(c["window"])
            let t = m["tokens"] as? [String: Any] ?? [:]
            s.inputTokens = num(t["input"])
            s.outputTokens = num(t["output"])
            s.costUSD = num(t["cost_usd"])
            status = s
        case "choices":
            let opts = (m["options"] as? [[String: Any]] ?? []).map {
                ChatQuestion.Option(label: $0["label"] as? String ?? "", detail: $0["detail"] as? String ?? "")
            }
            choices = ChatQuestion(
                question: m["question"] as? String ?? text, options: opts,
                recommended: (m["recommended"] as? NSNumber)?.intValue ?? 0,
                multiSelect: m["multi_select"] as? Bool ?? false)
        case "suggestion":
            suggestion = m["text"] as? String ?? text
        case "notice":
            what = m["what"] as? String ?? ""
        default:
            break
        }
    }

    /// `tool` and `edit` rows are drawn as one line; the rest as a bubble, a checklist or a note.
    public var isOwner: Bool { kind == "owner" }
    public var isAgent: Bool { kind == "agent" }
}

/// What the transcript draws, in order: stale `plan` rows and every `status` row are not rows
/// (the header and the checklist show them), an `edit` folds into the `tool` row before it.
public enum ChatRows {
    public enum Row: Equatable, Sendable, Identifiable {
        case owner(ChatMessage)
        case agent(ChatMessage)
        /// A tool call, with the edit it made if one follows.
        case tool(ChatMessage, edit: ChatMessage?)
        case edit(ChatMessage)
        case plan(ChatMessage)
        /// A question card; `answered` is the first owner row after it.
        case choices(ChatMessage, answered: ChatMessage?)
        case notice(ChatMessage)

        public var id: UInt64 {
            switch self {
            case .owner(let m), .agent(let m), .tool(let m, _), .edit(let m), .plan(let m), .choices(let m, _), .notice(let m): return m.id
            }
        }
    }

    public static func rows(_ messages: [ChatMessage]) -> [Row] {
        var latestPlan: UInt64?
        var nextOwner: ChatMessage?
        var out: [Row] = []
        for m in messages.reversed() {
            switch m.kind {
            case "choices":
                out.append(.choices(m, answered: nextOwner))
            case "suggestion": break
            case "owner":
                nextOwner = m
                out.append(.owner(m))
            case "agent": out.append(.agent(m))
            case "tool":
                // In reverse order the next visible row is already at the tail.
                if case .edit(let edit)? = out.last {
                    out[out.count - 1] = .tool(m, edit: edit)
                } else {
                    out.append(.tool(m, edit: nil))
                }
            case "edit": out.append(.edit(m))
            case "plan":
                if latestPlan == nil { latestPlan = m.id }
                if m.id == latestPlan { out.append(.plan(m)) }
            case "status": break
            default: out.append(.notice(m))
            }
        }
        out.reverse()
        return out
    }

    /// One line for a collapsed `tool` row: "Edit · Sources/App.swift" or "Bash · cargo test".
    public static func toolLine(_ m: ChatMessage) -> String {
        guard let t = m.tool else { return m.text }
        let input = t.input.split(separator: "\n", maxSplits: 1, omittingEmptySubsequences: true).first.map(String.init) ?? ""
        let clipped = input.count > 100 ? String(input.prefix(100)) + "…" : input
        return clipped.isEmpty ? t.name : "\(t.name) · \(clipped)"
    }
}

// MARK: diff

public struct DiffLine: Equatable, Sendable {
    public enum Kind: Sendable { case context, removed, added }
    public var kind: Kind
    public var text: String
}

public enum ChatDiff {
    /// A compact diff of an edit: the lines both sides share at the start and end are cut to one
    /// line of context, the middle is the old lines removed and the new ones added. At most
    /// `limit` lines; `more` says how many were left out.
    public static func lines(old: String?, new: String, limit: Int = 14) -> (lines: [DiffLine], more: Int) {
        let n = new.components(separatedBy: "\n")
        let o = old.map { $0.components(separatedBy: "\n") } ?? []
        var head = 0
        while old != nil, head < o.count, head < n.count, o[head] == n[head] { head += 1 }
        var tail = 0
        while old != nil, tail < o.count - head, tail < n.count - head, o[o.count - 1 - tail] == n[n.count - 1 - tail] { tail += 1 }
        var all: [DiffLine] = []
        if head > 0 { all.append(DiffLine(kind: .context, text: o[head - 1])) }
        all += o[head..<(o.count - tail)].map { DiffLine(kind: .removed, text: $0) }
        all += n[head..<(n.count - tail)].map { DiffLine(kind: .added, text: $0) }
        if tail > 0 { all.append(DiffLine(kind: .context, text: o[o.count - tail])) }
        if all.count <= limit { return (all, 0) }
        return (Array(all.prefix(limit)), all.count - limit)
    }
}

// MARK: markdown

public enum ChatBlock: Equatable, Sendable {
    case heading(level: Int, text: String)
    case paragraph(String)
    case list(ordered: Bool, items: [String])
    /// A fenced block: shown in monospace with a Copy button.
    case code(language: String, text: String)
}

public enum ChatMarkdown {
    /// Split a message into headings, paragraphs, lists and fenced code. Inline markup (bold,
    /// italic, inline code, links) stays in the text for the view to style. An unclosed fence
    /// (the agent is still writing) is a code block up to the end.
    public static func blocks(_ text: String) -> [ChatBlock] {
        var out: [ChatBlock] = []
        var para: [String] = []
        var list: (ordered: Bool, items: [String])?
        func flushPara() { if !para.isEmpty { out.append(.paragraph(para.joined(separator: "\n"))); para = [] } }
        func flushList() { if let l = list { out.append(.list(ordered: l.ordered, items: l.items)); list = nil } }

        let lines = text.components(separatedBy: "\n")
        var i = 0
        while i < lines.count {
            let line = lines[i]
            let t = line.trimmingCharacters(in: .whitespaces)
            if t.hasPrefix("```") {
                flushPara(); flushList()
                let lang = String(t.dropFirst(3)).trimmingCharacters(in: .whitespaces)
                var body: [String] = []
                i += 1
                while i < lines.count, !lines[i].trimmingCharacters(in: .whitespaces).hasPrefix("```") {
                    body.append(lines[i]); i += 1
                }
                out.append(.code(language: lang, text: body.joined(separator: "\n")))
                i += 1
                continue
            }
            if t.isEmpty {
                flushPara(); flushList()
            } else if let h = heading(t) {
                flushPara(); flushList()
                out.append(.heading(level: h.level, text: h.text))
            } else if let item = listItem(t) {
                flushPara()
                if let l = list, l.ordered != item.ordered { flushList() }
                if list == nil { list = (item.ordered, []) }
                list?.items.append(item.text)
            } else if list != nil, line.first?.isWhitespace == true {
                // A wrapped line of the item above.
                if var l = list, !l.items.isEmpty { l.items[l.items.count - 1] += " " + t; list = l }
            } else {
                flushList()
                para.append(line)
            }
            i += 1
        }
        flushPara(); flushList()
        return out
    }

    private static func heading(_ t: String) -> (level: Int, text: String)? {
        let hashes = t.prefix(while: { $0 == "#" }).count
        guard (1...6).contains(hashes), t.dropFirst(hashes).first == " " else { return nil }
        return (hashes, String(t.dropFirst(hashes + 1)).trimmingCharacters(in: .whitespaces))
    }

    private static func listItem(_ t: String) -> (ordered: Bool, text: String)? {
        for m in ["- ", "* ", "+ "] where t.hasPrefix(m) { return (false, String(t.dropFirst(2))) }
        let digits = t.prefix(while: { $0.isNumber })
        guard !digits.isEmpty, digits.count <= 9 else { return nil }
        let rest = t.dropFirst(digits.count)
        if rest.hasPrefix(". ") || rest.hasPrefix(") ") { return (true, String(rest.dropFirst(2))) }
        return nil
    }
}

// MARK: following the transcript

/// Whether the transcript follows new content (s2294). It follows while the owner is at the
/// bottom; only a scroll the owner makes up, away from the bottom, stops it, and a change in the
/// content's size never does. While it does not follow, new content shows a Jump to latest button.
/// The view reports what it measures; this decides, so the rule needs no screen to test.
public struct ChatFollow: Equatable, Sendable {
    /// How near the bottom (pt) still counts as at the bottom.
    public static let threshold: Double = 24

    public private(set) var pinned = true
    /// New content arrived while the owner was scrolled up.
    public private(set) var showsJump = false
    private var lastOffset: Double?
    private var lastContent: Double?

    public init() {}

    /// The scroll view measured `offset` (from the content's top), the content's height and the
    /// viewport's. A report whose content height changed is the content moving, not the owner, so
    /// it decides nothing; so is one that moved down (a scroll to the bottom). Only moving up out
    /// of the threshold unpins, and coming back within it pins again.
    public mutating func scrolled(offset: Double, content: Double, viewport: Double) {
        defer { lastOffset = offset; lastContent = content }
        guard let lo = lastOffset, let lc = lastContent, lc == content, lo != offset else { return }
        let fromBottom = content - viewport - offset
        if fromBottom <= Self.threshold {
            pinned = true
            showsJump = false
        } else if offset < lo {
            pinned = false
        }
    }

    /// Content changed (messages, live text, the working indicator, the queue, a row that grew).
    /// `scroll`: go to the bottom now. `showJump`: the owner is scrolled up, offer the button.
    @discardableResult
    public mutating func contentChanged() -> (scroll: Bool, showJump: Bool) {
        if pinned { return (true, false) }
        showsJump = true
        return (false, true)
    }

    /// The owner sent (or queued) a message: always go to the bottom and follow. True: scroll.
    @discardableResult
    public mutating func sent() -> Bool {
        pinned = true
        showsJump = false
        return true
    }

    /// Jump to latest was pressed: the same as sending.
    @discardableResult
    public mutating func jumped() -> Bool { sent() }
}

// MARK: composer

/// The text field's rules: queued messages, the paste-to-fence rule, Up/Down history.
public struct ChatComposer: Equatable, Sendable {
    public struct Queued: Equatable, Sendable, Identifiable {
        public var id: UInt64
        public var text: String
        /// The `choices` row this answers, if it does.
        public var answers: UInt64?
    }

    public var draft = ""
    /// Bumped by `suggest`; the composer view takes the keyboard focus (cursor at the end) on each.
    public private(set) var focusRequest = 0
    private var suggested: String?
    public private(set) var queued: [Queued] = []
    /// How many messages the owner has sent or queued since the dialog opened (the transcript
    /// jumps to the bottom on each).
    public private(set) var submitted = 0
    /// The draft as it was before the last paste was fenced, while the owner can undo it.
    public private(set) var unfenced: String?
    /// Where Up/Down stand in the history, and the entry they put in the draft.
    private var historyIndex: Int?
    private var recalled: String?
    private var nextId: UInt64 = 1
    /// The draft holds text put back after a failed send; it outlives the dialog.
    private(set) var holdsReturned = false

    public init() {}

    public var canSend: Bool { !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    /// Return was pressed. The text to send now, or nil: nothing to send, or a turn is in flight
    /// and the message waits in the queue.
    public mutating func submit(working: Bool) -> String? {
        let t = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty else { return nil }
        draft = ""
        holdsReturned = false
        return send(t, answers: nil, working: working)
    }

    /// Where the text put back ends, so that a later return goes after it and before the rest.
    private var returned = ""

    /// Put messages that did not go back in the draft, before what was typed since.
    mutating func giveBack(_ texts: [String]) {
        let t = texts.joined(separator: "\n\n")
        guard !t.isEmpty else { return }
        if holdsReturned, !returned.isEmpty, draft.hasPrefix(returned) {
            let rest = draft.dropFirst(returned.count)
            returned += "\n\n" + t
            draft = returned + rest
        } else {
            draft = draft.isEmpty ? t : t + "\n\n" + draft
            returned = t
        }
        holdsReturned = true
        unfenced = nil
        historyIndex = nil
        recalled = nil
    }

    /// Queue a message there is no connection to send.
    mutating func queue(_ text: String, answers: UInt64?) {
        _ = send(text, answers: answers, working: true)
    }

    /// Empty the queue, handing back its texts in order.
    mutating func takeQueued() -> [String] {
        defer { queued = [] }
        return queued.map(\.text)
    }

    /// An answer to a choices card (a click, or Other's text): sent now, or queued while a turn is
    /// in flight, as a typed message is. The draft is left alone.
    public mutating func submitAnswer(_ text: String, to card: UInt64, working: Bool) -> String? {
        let t = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !t.isEmpty else { return nil }
        return send(t, answers: card, working: working)
    }

    private mutating func send(_ t: String, answers: UInt64?, working: Bool) -> String? {
        unfenced = nil
        historyIndex = nil
        recalled = nil
        submitted += 1
        if working {
            queued.append(Queued(id: nextId, text: t, answers: answers))
            nextId += 1
            return nil
        }
        return t
    }

    /// The turn ended: the next queued message to send, if any.
    public mutating func turnEnded() -> String? { turnEndedMessage()?.text }

    /// The same, with the card it answers.
    public mutating func turnEndedMessage() -> Queued? {
        queued.isEmpty ? nil : queued.removeFirst()
    }

    /// Tab: in an empty draft with a suggestion, fill the draft with it (unsent). False otherwise,
    /// and Tab keeps its normal focus behaviour.
    @discardableResult
    public mutating func useSuggestion(_ suggestion: String?) -> Bool {
        guard draft.isEmpty, let s = suggestion, !s.isEmpty else { return false }
        historyIndex = nil
        recalled = nil
        draft = s
        return true
    }

    public mutating func removeQueued(_ id: UInt64) { queued.removeAll { $0.id == id } }
    public mutating func clearQueue() { queued = [] }

    /// What Up walks through, newest first: the session's `owner` messages (from the transcript,
    /// so a reopened dialog has them) and then the messages still queued, with consecutive
    /// duplicates removed.
    public func history(_ messages: [ChatMessage]) -> [String] {
        let all = messages.filter(\.isOwner).map(\.text) + queued.map(\.text)
        var out: [String] = []
        for t in all.reversed() where !t.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            if out.last != t { out.append(t) }
        }
        return out
    }

    /// Whether the draft is an entry Up or Down put there and the owner has not edited.
    private var onRecalled: Bool { historyIndex != nil && recalled == draft }

    /// Up: in an empty draft, or one still holding an unedited recalled entry, the next older
    /// entry. True when it moved (the key is handled); false leaves the cursor to move.
    @discardableResult
    public mutating func historyUp(_ messages: [ChatMessage]) -> Bool {
        let h = history(messages)
        let next: Int
        if onRecalled, let i = historyIndex {
            next = i + 1
        } else if draft.isEmpty {
            next = 0
        } else {
            return false
        }
        guard next < h.count else { return onRecalled }
        historyIndex = next
        recalled = h[next]
        draft = h[next]
        return true
    }

    /// Down: the next newer entry; past the newest, an empty draft. Only on an unedited recalled
    /// entry; otherwise false, and the cursor moves.
    @discardableResult
    public mutating func historyDown(_ messages: [ChatMessage]) -> Bool {
        guard onRecalled, let i = historyIndex else { return false }
        let h = history(messages)
        if i == 0 || h.isEmpty {
            historyIndex = nil
            recalled = nil
            draft = ""
            return true
        }
        let next = min(i - 1, h.count - 1)
        historyIndex = next
        recalled = h[next]
        draft = h[next]
        return true
    }

    /// Put a suggested message in the draft for the owner to edit and send, and ask the composer
    /// to take focus. An empty draft, or the previous suggestion untouched, is replaced; anything
    /// the owner typed is kept and the suggestion goes on a new line after it.
    public mutating func suggest(_ text: String) {
        if draft.isEmpty || draft == suggested { draft = text }
        else { draft += (draft.hasSuffix("\n") ? "" : "\n") + text }
        suggested = draft
        focusRequest += 1
    }

    /// Place a drafted first message for the owner to edit; never over what they have typed.
    public mutating func seed(_ text: String) {
        if draft.isEmpty { draft = text }
    }

    /// The field changed from `old` to `new`. A paste (a multi-line insert) that looks like
    /// terminal output is wrapped in a code fence; `undoFence` takes it back.
    public mutating func draftChanged(old: String, new: String) {
        let o = Array(old), n = Array(new)
        var p = 0
        while p < o.count, p < n.count, o[p] == n[p] { p += 1 }
        var s = 0
        while s < o.count - p, s < n.count - p, o[o.count - 1 - s] == n[n.count - 1 - s] { s += 1 }
        let inserted = String(n[p..<(n.count - s)])
        guard inserted.contains("\n"), ChatPaste.looksLikeTerminalOutput(inserted) else {
            if new != draft { unfenced = nil }
            draft = new
            return
        }
        let before = String(n[..<p]), after = String(n[(n.count - s)...])
        unfenced = new
        draft = before + (before.isEmpty || before.hasSuffix("\n") ? "" : "\n") + ChatPaste.fence(inserted)
            + (after.isEmpty ? "" : (after.hasPrefix("\n") ? "" : "\n") + after)
    }

    public var canUndoFence: Bool { unfenced != nil }

    public mutating func undoFence() {
        if let u = unfenced { draft = u; unfenced = nil }
    }
}

public enum ChatPaste {
    public static func fence(_ text: String) -> String {
        var t = text
        while let last = t.last, last.isWhitespace { t.removeLast() }
        return "```\n\(t)\n```\n"
    }

    /// Whether pasted text reads as terminal output rather than prose: at least two lines, no
    /// fence of its own, and a prompt line first or at least half of its lines look like output
    /// (indented, `file:line:` references, build and test words, escape codes).
    public static func looksLikeTerminalOutput(_ text: String) -> Bool {
        guard !text.contains("```") else { return false }
        let lines = text.components(separatedBy: "\n").filter { !$0.trimmingCharacters(in: .whitespaces).isEmpty }
        guard lines.count >= 2 else { return false }
        if isPrompt(lines[0]) { return true }
        let hits = lines.filter(outputLine).count
        return hits * 2 >= lines.count
    }

    private static func isPrompt(_ l: String) -> Bool {
        ["$ ", "% ", "❯ ", "➜ "].contains { l.hasPrefix($0) }
    }

    private static let words = [
        "error", "warning", "Compiling ", "Running ", "Finished ", "Traceback", "thread '", "FAIL", "PASS",
        "test ", "===", "---", "at ", "Exception", "panicked", "npm ", "Build ", "ok ",
    ]

    private static func outputLine(_ l: String) -> Bool {
        if l.hasPrefix("    ") || l.hasPrefix("\t") || l.contains("\u{1B}[") { return true }
        if isPrompt(l) { return true }
        if words.contains(where: { l.hasPrefix($0) || l.lowercased().hasPrefix($0.lowercased()) && $0.count > 4 }) { return true }
        // `path/to/file.rs:12:5:` or `file.swift:12:`
        if l.range(of: #"^\S+:\d+(:\d+)?[:\s]"#, options: .regularExpression) != nil { return true }
        return false
    }
}

// MARK: controls and header

public enum ChatControls {
    /// The card that takes clicks: the newest `choices` row, if no owner row follows it and the
    /// session is open. Every other card is read-only.
    public static func openCard(_ s: OwnerSessionTranscript) -> ChatMessage? {
        guard !s.ended, s.id != 0, let i = s.messages.lastIndex(where: { $0.kind == "choices" }),
              !s.messages[(i + 1)...].contains(where: \.isOwner)
        else { return nil }
        return s.messages[i]
    }

    /// What Tab puts in an empty composer: the newest `suggestion` row's text, or else the open
    /// card's recommended label. Only while no owner row came after it and no turn is in flight.
    public static func currentSuggestion(_ s: OwnerSessionTranscript) -> String? {
        guard !s.working, !s.ended else { return nil }
        let ms = s.messages
        guard let i = ms.lastIndex(where: { $0.kind == "suggestion" || $0.kind == "choices" }) else { return nil }
        if ms[(i + 1)...].contains(where: \.isOwner) { return nil }
        // The newest of the two kinds decides: a suggestion row after a card wins, a card after a suggestion wins.
        let m = ms[i]
        if let t = m.suggestion?.trimmingCharacters(in: .whitespacesAndNewlines), m.kind == "suggestion" {
            return t.isEmpty ? nil : t
        }
        guard let c = m.choices, !c.multiSelect, c.options.indices.contains(c.recommended) else { return nil }
        let l = c.options[c.recommended].label
        return l.isEmpty ? nil : l
    }

    /// Stop (and Esc) are offered while a turn is in flight in a session that is still open.
    public static func canStop(_ s: OwnerSessionTranscript) -> Bool { s.working && !s.ended }

    /// Esc stops a turn when one is in flight; otherwise it closes the dialog.
    public static func escapeStops(_ s: OwnerSessionTranscript) -> Bool { canStop(s) }

    /// The owner can write (a message sent now is queued while a turn is in flight).
    public static func canWrite(_ s: OwnerSessionTranscript) -> Bool { !s.ended && s.id != 0 && s.handoffApp.isEmpty }

    /// End session is for an open session, working or not.
    public static func canEnd(_ s: OwnerSessionTranscript) -> Bool { !s.ended && s.id != 0 }

    /// Account, model, effort and access change between turns only.
    public static func canChangeSettings(_ s: OwnerSessionTranscript) -> Bool { !s.ended && !s.working && s.id != 0 && s.handoffApp.isEmpty }

    /// The agent's partial text is drawn as its bubble while there is some.
    public static func showsPartial(_ s: OwnerSessionTranscript) -> Bool { s.working && !s.partial.isEmpty }

    /// A working indicator: while the turn runs and no partial text shows, which is always the
    /// case for an adapter without deltas.
    public static func showsWorking(_ s: OwnerSessionTranscript) -> Bool {
        s.working && (s.partial.isEmpty || !s.caps.textDeltas)
    }
}

public enum ChatHeader {
    public static func accessLabel(_ access: String) -> String { access == "write" ? "can edit" : "read-only" }

    /// "#12 Fix it · claude · sonnet · read-only · 42% context". `title` is the task's title (the
    /// view looks it up); a health session reads "Pipeline health".
    public static func line(_ s: OwnerSessionTranscript, title: String = "") -> String {
        var parts: [String] = []
        if s.kind == "health" { parts.append("Pipeline health") }
        else if s.kind == "review" { parts.append("Pipeline review") }
        else if let t = s.task { parts.append(title.isEmpty ? "#\(t)" : "#\(t) \(title)") }
        else { parts.append("Session") }
        if !s.provider.isEmpty { parts.append(s.provider) }
        let st = s.latestStatus
        let model = [st?.model ?? "", s.model].first(where: { !$0.isEmpty }) ?? ""
        if !model.isEmpty { parts.append(model) }
        parts.append(accessLabel(s.access))
        if let f = st?.contextFill { parts.append("\(Int((f * 100).rounded()))% context") }
        return parts.joined(separator: " · ")
    }
}

// MARK: picker

/// `GET /sessions/choices`: what the header's picker offers.
public struct ChatChoices: Equatable, Sendable {
    public struct Account: Equatable, Sendable, Identifiable {
        public var name: String
        public var provider: String
        public var billing: String
        public var defaultModel: String
        public var models: [String]
        public var effortLevels: [String]
        public var readOnly: Bool
        public var id: String { name }
        /// "work (claude)".
        public var label: String { provider.isEmpty ? name : "\(name) (\(provider))" }
    }

    public var accounts: [Account] = []
    public var defaultAccess = "read_only"

    public init() {}

    public init(json: String) {
        guard let d = json.data(using: .utf8), let o = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return }
        defaultAccess = o["default_access"] as? String ?? "read_only"
        accounts = (o["accounts"] as? [[String: Any]] ?? []).map {
            Account(
                name: $0["account"] as? String ?? "", provider: $0["provider"] as? String ?? "",
                billing: $0["billing"] as? String ?? "", defaultModel: $0["default_model"] as? String ?? "",
                models: $0["models"] as? [String] ?? [], effortLevels: $0["effort_levels"] as? [String] ?? [],
                readOnly: $0["read_only"] as? Bool ?? true)
        }
    }

    public func account(_ name: String) -> Account? { accounts.first { $0.name == name } }

    /// The models of the session's account; "" (the account's default) first.
    public func models(for account: String) -> [String] {
        [""] + (self.account(account)?.models ?? [])
    }

    public func effortLevels(for account: String) -> [String] {
        [""] + (self.account(account)?.effortLevels ?? [])
    }

    /// `read_only` is offered only where the adapter has such a mode.
    public func accessOptions(for account: String) -> [(value: String, label: String, enabled: Bool)] {
        let ro = self.account(account)?.readOnly ?? true
        return [("read_only", ChatHeader.accessLabel("read_only"), ro), ("write", ChatHeader.accessLabel("write"), true)]
    }

    public static func modelLabel(_ m: String, defaultModel: String) -> String {
        m.isEmpty ? (defaultModel.isEmpty ? "default model" : "default (\(defaultModel))") : m
    }

    /// The body of `POST /sessions/{id}/settings`: only the keys given. A model or effort of ""
    /// goes back to the default.
    public static func settingsBody(account: String? = nil, model: String? = nil, effort: String? = nil, access: String? = nil) -> String {
        var o: [String: String] = [:]
        if let account { o["account"] = account }
        if let model { o["model"] = model }
        if let effort { o["effort"] = effort }
        if let access { o["access"] = access }
        let d = (try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys])) ?? Data("{}".utf8)
        return String(decoding: d, as: UTF8.self)
    }
}

// MARK: history

/// An entry of `GET /sessions?state=all`.
public struct SessionHistoryEntry: Equatable, Sendable, Identifiable {
    public var id: UInt64
    public var task: UInt64?
    public var kind: String
    public var state: String
    public var provider: String
    public var model: String
    public var endedMs: UInt64
    public var lastMs: UInt64

    public var ended: Bool { state == "ended" }

    public var label: String {
        let what = kind == "health" ? "Pipeline health" : kind == "review" ? "Pipeline review" : (task.map { "#\($0)" } ?? "Session")
        let via = [provider, model].filter { !$0.isEmpty }.joined(separator: " ")
        return via.isEmpty ? what : "\(what) · \(via)"
    }

    /// Entries of a `{"sessions": [...]}` answer, newest activity first.
    public static func list(json: String) -> [SessionHistoryEntry] {
        guard let d = json.data(using: .utf8),
              let rows = (try? JSONSerialization.jsonObject(with: d) as? [String: Any])?["sessions"] as? [[String: Any]]
        else { return [] }
        func n(_ v: Any?) -> UInt64 { (v as? NSNumber)?.uint64Value ?? 0 }
        return rows.map {
            SessionHistoryEntry(
                id: n($0["id"]), task: ($0["task"] as? NSNumber)?.uint64Value, kind: $0["kind"] as? String ?? "",
                state: $0["state"] as? String ?? "", provider: $0["provider"] as? String ?? "",
                model: $0["model"] as? String ?? "", endedMs: n($0["ended_ms"]), lastMs: n($0["last_activity_ms"]))
        }.sorted { $0.lastMs > $1.lastMs }
    }

    /// Only the ended ones: the open ones are in the Active sessions panel.
    public static func ended(json: String) -> [SessionHistoryEntry] { list(json: json).filter(\.ended) }
}
