// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

// The red lines of a project card and what the owner can do about each (task 3293): a Fix button
// when nobody is on it, Diagnosing… while an agent works, Make fixes once its proposal waits, and
// the fix task's number while a fix is under way. The rules are here, with no window, so tests
// cover them; `ProjectsPage` and `DiagnosisPage` in MonitorUI only draw them. The Compose monitor
// follows the same rules.

/// What stands to the right of a problem line.
public enum ProblemControl: Equatable, Sendable {
    /// Nobody is on it: a Fix button.
    case fix
    /// An agent works on it. `id` is 0 until the diagnosis is stored; `elapsed` is empty when the
    /// start is not known.
    case diagnosing(id: UInt64, elapsed: String)
    /// The agent's proposal is ready: a Make fixes button.
    case makeFixes(id: UInt64)
    /// A fix is under way: its task, or (0) an automatic retry's line.
    case fixing(task: UInt64, line: String)

    /// The words on the control.
    public var label: String {
        switch self {
        case .fix: return "Fix"
        case .diagnosing(_, let e): return e.isEmpty ? "Diagnosing…" : "Diagnosing… \(e)"
        case .makeFixes: return "Make fixes"
        case .fixing(let t, let line):
            if t != 0 { return "Fixing: #\(t)" }
            return line.isEmpty ? "Fixing" : line
        }
    }

    /// Whether it is a button that starts something (Fix, Make fixes) and not a link.
    public var isButton: Bool {
        switch self {
        case .fix, .makeFixes: return true
        case .diagnosing, .fixing: return false
        }
    }
}

/// One red problem row of a project card.
public struct ProjectProblemRow: Equatable, Sendable, Identifiable {
    public var key: String
    public var kind: String
    public var line: String
    /// The `mason://` address the line opens.
    public var open: String
    public var control: ProblemControl

    public var id: String { key }

    public init(key: String, kind: String = "", line: String, open: String = "", control: ProblemControl) {
        self.key = key
        self.kind = kind
        self.line = line
        self.open = open
        self.control = control
    }

    public init(_ p: Mason_V1_ProjectProblem, now: Date = Date()) {
        key = p.key
        kind = p.kind
        line = p.line
        open = p.open
        switch p.fixState {
        case "diagnosing":
            let nowMs = UInt64(max(0, now.timeIntervalSince1970) * 1000)
            let e = p.startedMs > 0 && nowMs > p.startedMs ? Format.duration(ms: nowMs - p.startedMs) : ""
            control = .diagnosing(id: p.diagnosisID, elapsed: e)
        case "ready": control = .makeFixes(id: p.diagnosisID)
        case "fixing": control = .fixing(task: p.fixTask, line: p.fixLine)
        default: control = .fix
        }
    }

    /// Where a click on the control (a link, not a button) goes.
    public var controlAddress: String? {
        switch control {
        case .diagnosing(let id, _) where id != 0: return Page.diagnosis(String(id)).url.absoluteString
        case .fixing(let t, _) where t != 0: return Page.task(t).url.absoluteString
        default: return nil
        }
    }
}

/// The Make fixes sheet: which problem and which diagnosis holds its card.
public struct ProblemSheet: Equatable, Sendable {
    public var project: String
    public var key: String
    public var diagnosis: UInt64
    /// Why the last answer was refused; empty when none was.
    public var error = ""
    /// An answer was sent and has not come back.
    public var sending = false

    public init(project: String, key: String, diagnosis: UInt64) {
        self.project = project
        self.key = key
        self.diagnosis = diagnosis
    }
}

// MARK: the card of a problem

/// One part of a `fix` option: a change that is one task.
public struct ProblemFixPart: Equatable, Sendable {
    public var title: String
    public var plan: String
    public var files: [String]
}

/// A `fix` option's parts and the route the agent recommends.
public struct ProblemFix: Equatable, Sendable {
    public var parts: [ProblemFixPart]
    /// `tasks`, `deep` or `strong`; empty when the agent named none.
    public var routeHint: String
    public var routeWhy: String
}

/// One way to carry out a fix: its words, the model it would use (when the daemon said), and
/// whether the agent recommends it.
public struct RouteChoice: Equatable, Sendable, Identifiable {
    /// The `route` the answer posts: `tasks`, `deep` or `strong`.
    public var route: String
    public var title: String
    /// Small text under the title: where it waits, or the model it runs on.
    public var note: String
    public var recommended: Bool
    public var id: String { route }
}

public struct ProblemOption: Equatable, Sendable, Identifiable {
    /// 0-based; the answer sends `index + 1`.
    public var index: Int
    public var label: String
    public var recommended: Bool
    public var fix: ProblemFix?
    public var id: Int { index }
}

/// The card a diagnosis holds, read from `DiagnosisView.card`.
public struct ProblemCardContent: Equatable, Sendable {
    public var ask: String
    /// The plan: the agent's account of what is wrong and what to do.
    public var why: String
    public var evidence: [String]
    public var links: [String]
    public var options: [ProblemOption]
    /// What each fix-now route runs on, as the daemon words it (`deep`, `strong`).
    public var routeModels: [String: String]

    public static let tasksTitle = "File tasks"
    public static let tasksNote = "waits in the pipeline queue"
    public static let deepTitle = "Fix now: standard agents"
    public static let strongTitle = "Fix now: strongest agent"

    public init?(json: String) {
        guard !json.isEmpty, let d = json.data(using: .utf8),
              let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any],
              let ask = o["ask"] as? String
        else { return nil }
        self.ask = ask
        why = o["why"] as? String ?? ""
        evidence = (o["evidence"] as? [Any] ?? []).compactMap { $0 as? String }
        links = (o["links"] as? [Any] ?? []).compactMap { $0 as? String }
        routeModels = (o["route_models"] as? [String: Any] ?? [:]).compactMapValues { $0 as? String }
        options = (o["options"] as? [[String: Any]] ?? []).enumerated().map { i, op in
            ProblemOption(index: i, label: op["label"] as? String ?? "", recommended: op["recommended"] as? Bool ?? false,
                          fix: Self.fixOf(op["action"] as? [String: Any]))
        }
    }

    /// The `fix` action of an option's action: itself, or the one inside a compound.
    static func fixOf(_ a: [String: Any]?) -> ProblemFix? {
        guard let a else { return nil }
        var act = a
        if a["action"] as? String == "compound" {
            guard let inner = (a["actions"] as? [[String: Any]])?.first(where: { $0["action"] as? String == "fix" }) else { return nil }
            act = inner
        }
        guard act["action"] as? String == "fix" else { return nil }
        let parts = (act["parts"] as? [[String: Any]] ?? []).map {
            ProblemFixPart(title: $0["title"] as? String ?? "", plan: $0["plan"] as? String ?? "",
                           files: ($0["files"] as? [Any] ?? []).compactMap { $0 as? String })
        }
        return ProblemFix(parts: parts, routeHint: act["route_hint"] as? String ?? "", routeWhy: act["route_why"] as? String ?? "")
    }

    /// The three buttons of a fix option, the agent's recommendation marked. The model text comes
    /// from the daemon (`route_models`); this code names none.
    public func routeChoices(for fix: ProblemFix) -> [RouteChoice] {
        func model(_ r: String) -> String { routeModels[r] ?? "" }
        return [
            RouteChoice(route: "tasks", title: Self.tasksTitle, note: Self.tasksNote, recommended: fix.routeHint == "tasks"),
            RouteChoice(route: "deep", title: Self.deepTitle, note: model("deep"), recommended: fix.routeHint == "deep"),
            RouteChoice(route: "strong", title: Self.strongTitle, note: model("strong"), recommended: fix.routeHint == "strong"),
        ]
    }
}

// MARK: the model

extension MonitorModel {
    static func problemId(_ project: String, _ key: String) -> String { project + "/" + key }

    /// The control a row shows now: the daemon's, except that a Fix just pressed reads as
    /// Diagnosing… until a view says so itself.
    public func problemControl(project: String, _ row: ProjectProblemRow, now: Date = Date()) -> ProblemControl {
        guard row.control == .fix, let at = problemsStarting[Self.problemId(project, row.key)] else { return row.control }
        let ms = UInt64(max(0, now.timeIntervalSince(at) * 1000))
        return .diagnosing(id: 0, elapsed: Format.duration(ms: ms))
    }

    /// The address a row's control opens, counting the pending Fix as having none yet.
    public func problemAddress(project: String, _ row: ProjectProblemRow) -> String? {
        problemControl(project: project, row) == row.control ? row.controlAddress : nil
    }

    /// Fix: a strong-tier diagnosis of one red problem.
    public func fixProblem(project: String, key: String) {
        if readOnlyReason == nil { problemsStarting[Self.problemId(project, key)] = Date() }
        problemNotice = nil
        var c = Mason_V1_Command()
        c.id = "problem-fix:\(Self.problemId(project, key))"
        c.raw = .with { $0.method = "POST"; $0.path = Self.problemPath(project, key, "diagnose"); $0.json = "{}" }
        send(c)
    }

    static func problemPath(_ project: String, _ key: String, _ what: String) -> String {
        // Keys are `kind:project:id`: the colons stay as they are (the CLI sends them so too).
        let ok = CharacterSet.urlPathAllowed.union(CharacterSet(charactersIn: ":")).subtracting(CharacterSet(charactersIn: "/"))
        func enc(_ s: String) -> String { s.addingPercentEncoding(withAllowedCharacters: ok) ?? s }
        return "/projects/\(enc(project))/problems/\(enc(key))/\(what)"
    }

    /// Make fixes: open the sheet and ask for the diagnosis that holds the card.
    public func openProblemSheet(project: String, key: String, diagnosis: UInt64) {
        problemSheet = ProblemSheet(project: project, key: key, diagnosis: diagnosis)
        problemNotice = nil
        subscribe?()
    }

    public func closeProblemSheet() {
        problemSheet = nil
        subscribe?()
    }

    /// The sheet's choice: option `option` (1-based, as on the card) and, for a code change, the
    /// route `tasks`, `deep` or `strong`.
    public func answerProblem(project: String, key: String, option: Int, route: String?, context: String = "") {
        var body: [String: Any] = ["option": option]
        if let route { body["route"] = route }
        if !context.isEmpty { body["context"] = context }
        let json = (try? JSONSerialization.data(withJSONObject: body, options: [.sortedKeys])).flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
        if problemSheet?.key == key { problemSheet?.sending = true; problemSheet?.error = "" }
        var c = Mason_V1_Command()
        c.id = "problem-answer:\(Self.problemId(project, key))"
        c.raw = .with { $0.method = "POST"; $0.path = Self.problemPath(project, key, "answer"); $0.json = json }
        send(c)
    }

    /// The diagnosis the page or the sheet needs a view of: the page's, else the sheet's once the
    /// diagnosis is stored.
    public var diagnosisSubscription: String? {
        if case .diagnosis(let id) = page { return id }
        if let s = problemSheet, s.diagnosis != 0 { return String(s.diagnosis) }
        return nil
    }

    /// The pushed view of the diagnosis: the transcript is merged by line id, so a push of the
    /// newest lines never drops older ones; a different diagnosis starts over.
    func noteDiagnosis(_ x: Mason_V1_DiagnosisView) {
        guard diagnosisSubscription != nil else { return }
        if diagnosisView?.id != x.id { diagnosisMessages = [] }
        var merged = diagnosisMessages
        for m in x.transcript {
            let cm = ChatMessage(proto: m)
            if let i = merged.firstIndex(where: { $0.id == cm.id }) {
                if merged[i] != cm { merged[i] = cm }
            } else {
                merged.append(cm)
            }
        }
        merged.sort { $0.id < $1.id }
        if merged != diagnosisMessages { diagnosisMessages = merged }
        if diagnosisView != x { diagnosisView = x }
    }

    /// The diagnosis as the chat transcript draws it.
    public var diagnosisTranscript: OwnerSessionTranscript {
        var t = OwnerSessionTranscript()
        t.messages = diagnosisMessages
        t.working = diagnosisView?.state == "running"
        return t
    }

    /// A pushed Projects view: a Fix stops reading as pending once its row is no longer `none`
    /// (or is gone).
    func settleProblems(_ v: Mason_V1_ProjectsView) {
        if !problemsStarting.isEmpty {
            var live: Set<String> = []
            for c in v.cards where c.hasHealth {
                for p in c.health.problems where p.fixState.isEmpty || p.fixState == "none" {
                    live.insert(Self.problemId(c.project, p.key))
                }
            }
            for k in problemsStarting.keys where !live.contains(k) { problemsStarting[k] = nil }
        }
    }

    /// What the daemon said to a Fix, an answer or a chat opened from the diagnosis page.
    func handleProblems(result r: Mason_V1_CommandResult) {
        if r.id.hasPrefix("problem-fix:") {
            let k = String(r.id.dropFirst("problem-fix:".count))
            if !r.ok {
                problemsStarting[k] = nil
                problemNotice = r.error
            }
        }
        if r.id.hasPrefix("problem-answer:") {
            if r.ok {
                problemSheet = nil
                problemNotice = Self.said(r.json)
                subscribe?()
                // "Open a session": the daemon opened one, so show it.
                if let id = Self.session(r.json) { openOwnerSession(id) }
            } else {
                problemSheet?.sending = false
                problemSheet?.error = r.error
            }
        }
        if r.id.hasPrefix("diagchat:") {
            if r.ok, let o = OwnerSessionOpened(json: r.json) {
                diagnosisChatError = nil
                openSession(o.id, from: .diagnosis(String(r.id.dropFirst("diagchat:".count))), kind: o.kind,
                            seed: o.created ? o.draft : nil)
            } else if !r.ok {
                diagnosisChatError = r.error
            }
        }
    }

    static func session(_ json: String) -> UInt64? {
        guard let d = json.data(using: .utf8), let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any] else { return nil }
        return (o["session"] as? NSNumber)?.uint64Value
    }

    static func said(_ json: String) -> String {
        guard let d = json.data(using: .utf8), let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any] else { return "" }
        return o["said"] as? String ?? ""
    }

    /// Talk to it: open (or reuse) the owner chat about a diagnosis, then show it in the chat view.
    public func talkToDiagnosis(_ id: String) {
        diagnosisChatError = nil
        var c = Mason_V1_Command()
        c.id = "diagchat:\(id)"
        c.raw = .with { $0.method = "POST"; $0.path = "/diagnoses/\(id)/chat"; $0.json = "{}" }
        send(c)
    }
}
