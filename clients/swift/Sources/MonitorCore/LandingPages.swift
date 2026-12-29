// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import SwiftProtobuf

/// The pure rules of the three Landing detail pages (#1571): the batch view, the batch history
/// and the debt page. The daemon's answers are decoded here, laid out here and tested here; the
/// views only draw what these return.
public enum LandingPages {
    /// What the debt list says after "Pay now": the daemon queues the payment and answers at once.
    public static func payNotice(_ json: String) -> String {
        guard let d = json.data(using: .utf8), let o = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return "Asked." }
        let detail = o["detail"] as? String ?? ""
        if o["queued"] as? Bool == true {
            if o["running"] as? Bool == true { return "Queued: being paid now." }
            return "Queued: \(o["ahead"] as? Int ?? 0) ahead."
        }
        return ((o["paid"] as? Bool == true ? "Paid. " : "Not paid. ") + detail).trimmingCharacters(in: .whitespaces)
    }

    /// Decodes a daemon answer (proto3 JSON, unknown fields ignored); nil when it is not one.
    public static func decode<M: Message>(_ type: M.Type, _ json: String) -> M? {
        var o = JSONDecodingOptions()
        o.ignoreUnknownFields = true
        return try? M(jsonString: json, options: o)
    }

    // MARK: history

    /// How many batches one request asks for.
    public static let historyPageSize: UInt32 = 20

    /// "landed", "parked", "failed", "abandoned" or "running": what the number's colour says.
    public static func outcome(_ h: Mason_V1_BatchHistoryLine) -> String {
        h.finished ? h.phase : "running"
    }

    /// The colour class of a batch number: "good", "bad" or "neutral".
    public static func outcomeClass(_ h: Mason_V1_BatchHistoryLine) -> String {
        switch outcome(h) {
        case "landed": return "good"
        case "parked", "failed", "abandoned": return "bad"
        default: return "neutral"
        }
    }

    /// "#7 landed": the row's heading.
    public static func historyHead(_ h: Mason_V1_BatchHistoryLine) -> String { "#\(h.id) \(outcome(h))" }

    public static func loadingText(_ id: UInt64) -> String { "Loading batch #\(id)…" }

    /// "5 tasks, landed 4, parked 1".
    public static func countsText(_ h: Mason_V1_BatchHistoryLine) -> String {
        var t = "\(h.taskCount) task\(h.taskCount == 1 ? "" : "s")"
        if h.landedCount > 0 { t += ", landed \(h.landedCount)" }
        if h.parkedCount > 0 { t += ", parked \(h.parkedCount)" }
        return t
    }

    /// "12 min" for a finished batch, "running 3 min" for a live one.
    public static func durationText(_ h: Mason_V1_BatchHistoryLine, now: UInt64) -> String {
        if h.finished && h.finishedMs >= h.startedMs { return Format.duration(ms: h.finishedMs - h.startedMs) }
        return "running " + Format.duration(ms: now > h.startedMs ? now - h.startedMs : 0)
    }

    /// One row of the history in words (the number and its colour are drawn apart).
    public static func historyRow(_ h: Mason_V1_BatchHistoryLine, now: UInt64) -> String {
        "#\(h.id) \(outcome(h)), \(countsText(h)), started \(Format.duration(ms: now > h.startedMs ? now - h.startedMs : 0)) ago, \(durationText(h, now: now))"
    }

    // MARK: debts

    /// "owed, never tried" / "tried 2 times, last red 3 h ago".
    public static func serviced(_ d: Mason_V1_DebtLine, now: UInt64) -> String {
        if d.attempts == 0 && d.lastAttemptMs == 0 { return "never tried" }
        var t = "tried \(d.attempts) time\(d.attempts == 1 ? "" : "s")"
        if d.lastAttemptMs > 0 {
            let ago = Format.duration(ms: now > d.lastAttemptMs ? now - d.lastAttemptMs : 0)
            t += ", last \(d.lastResult.isEmpty ? "result unknown" : d.lastResult) \(ago) ago"
        }
        return t
    }

    /// The one-line text of a debt row: id, task, scope, reason, age, state, servicing.
    public static func debtRow(_ d: Mason_V1_DebtLine, now: UInt64) -> String {
        let age = d.createdMs > 0 ? "\(Format.duration(ms: now > d.createdMs ? now - d.createdMs : 0)) old" : "age unknown"
        let state = d.state.isEmpty ? (d.deferred ? "deferred" : "owed") : d.state
        var t = "Debt #\(d.id) for task #\(d.task), \(d.scope): \(d.reason). \(age), \(state)"
        if !d.stateWhy.isEmpty { t += " (\(d.stateWhy))" }
        return t + ", " + serviced(d, now: now)
    }

    /// Unresolved debts only, oldest first; a paid or waived one is dropped.
    public static func unresolved(_ ds: [Mason_V1_DebtLine]) -> [Mason_V1_DebtLine] {
        ds.filter { $0.status.isEmpty || $0.status == "open" }.sorted { ($0.createdMs, $0.id) < ($1.createdMs, $1.id) }
    }

    /// What the page says when nothing is owed.
    public static func nothingOwed(_ project: String) -> String { "Nothing is owed for \(project)." }

    /// The buttons a debt row shows: Pay now to any device that can act, Waive only to the owner.
    public static func debtActions(canAct: Bool, isOwner: Bool) -> [String] {
        guard canAct else { return [] }
        return isOwner ? ["pay", "waive"] : ["pay"]
    }

    /// The confirm shown before a waiver is sent; empty when the reason is blank (nothing is sent).
    public static func waiveConfirm(_ d: Mason_V1_DebtLine, reason: String) -> String {
        reason.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            ? "" : "Waive debt #\(d.id) (\(d.scope) for task #\(d.task))? It will never be run."
    }

    // MARK: split tree

    /// One run of the split search, placed in the tree.
    public struct SplitRow: Equatable, Sendable {
        public let index: Int
        public let depth: Int
        public let text: String
    }

    /// The split search as an indented tree, parents before their halves, halves in run order.
    /// A run whose parent is absent or out of range is shown at the top.
    public static func splitTree(_ splits: [Mason_V1_SplitNode]) -> [SplitRow] {
        var kids: [Int: [Int]] = [:]
        for (i, s) in splits.enumerated() {
            let p = Int(s.parent)
            kids[(p >= 0 && p < splits.count && p != i) ? p : -1, default: []].append(i)
        }
        var out: [SplitRow] = []
        var seen = Set<Int>()
        func walk(_ i: Int, _ depth: Int) {
            guard seen.insert(i).inserted else { return }
            out.append(SplitRow(index: i, depth: depth, text: splitText(splits[i], half: depth > 0)))
            for k in kids[i] ?? [] { walk(k, depth + 1) }
        }
        for r in kids[-1] ?? [] { walk(r, 0) }
        // A cycle in a bad answer would hide runs; show them at the top rather than lose them.
        for i in splits.indices where !seen.contains(i) { walk(i, 0) }
        return out
    }

    /// "round 1: #1 #2 #3 #4, red: lint failed" / "round 2 (half): #1 #2, green".
    public static func splitText(_ s: Mason_V1_SplitNode, half: Bool) -> String {
        var t = "Round \(s.round)\(half ? " (half)" : ""): " + s.tasks.map { "#\($0)" }.joined(separator: " ")
        t += s.red ? ", red" : ", green"
        if !s.why.isEmpty { t += ": \(s.why)" }
        return t
    }

    // MARK: batch view

    /// "Batch #7 · mason · 5 tasks": the page's title.
    public static func headline(_ d: Mason_V1_BatchDetail) -> String {
        let b = d.batch
        return ["Batch #\(b.id)", b.project, LandingCardText.batchSizeText(b, rows: d.members.count)]
            .filter { !$0.isEmpty }.joined(separator: " · ")
    }

    // MARK: batch page layout (#4281)

    /// The page's sections, in the order they are read.
    public enum BatchSection: Int, Equatable, Sendable, CaseIterable {
        case header, steps, happening, tasks, redTests, repairs, stepTimes, suiteRuns, split, why, links
    }

    /// The sections that have something to say, in order.
    public static func batchSections(_ d: Mason_V1_BatchDetail) -> [BatchSection] {
        BatchSection.allCases.filter { s in
            switch s {
            case .header: return true
            case .steps: return d.batch.running
            case .happening: return d.batch.running && (!d.batch.suites.isEmpty || !happeningLines(d).isEmpty)
            case .tasks: return !d.members.isEmpty || !d.batch.tasks.isEmpty
            case .redTests: return !d.redTests.isEmpty
            case .repairs: return d.hasFixLive || !d.fixResults.isEmpty || !d.rungs.isEmpty
            case .stepTimes: return !d.steps.isEmpty
            case .suiteRuns: return !d.suiteRuns.isEmpty
            case .split: return !d.splits.isEmpty
            case .why:
                return !LandingCards.batchBadges(d.batch).isEmpty || !ConflictPlan.batchLines(d.batch).isEmpty
                    || !d.resolverRuns.isEmpty
            case .links:
                return (d.batch.hasCi && !d.batch.ci.workflows.isEmpty) || !githubLinks(d).isEmpty
                    || !noteText(d).isEmpty || !d.baseTip.isEmpty || !d.head.isEmpty
            }
        }
    }

    /// The narrowest page that puts two columns side by side.
    public static let batchPageWideWidth = 800.0

    /// Never on a phone.
    public static func isWideBatchPage(width: Double, compact: Bool) -> Bool { !compact && width >= batchPageWideWidth }

    /// The columns under the header and steps: what is going on (sections 3 to 5) and the record
    /// (6 to 8). One column, `right` empty, when narrow or when either side has nothing.
    public static func batchColumns(_ sections: [BatchSection], wide: Bool) -> (left: [BatchSection], right: [BatchSection]) {
        let left = sections.filter { [.happening, .tasks, .redTests, .repairs].contains($0) }
        let right = sections.filter { [.stepTimes, .suiteRuns, .split, .why, .links].contains($0) }
        if wide && !left.isEmpty && !right.isEmpty { return (left, right) }
        return (left + right, [])
    }

    public struct BatchHeader: Equatable, Sendable {
        public let title: String
        /// The daemon's card line; an older daemon's state in words.
        public let text: String
        /// 0...1; nil draws no bar.
        public let progress: Double?
        public let eta: String
        /// "stuck: …" / "warn: …", empty when the batch is neither.
        public let reason: String
    }

    public static func batchHeader(_ d: Mason_V1_BatchDetail) -> BatchHeader {
        let b = d.batch
        let older = b.cardText.isEmpty
        let text = older ? (b.stateText.isEmpty ? b.phase : b.stateText) : b.cardText
        let progress: Double? = !older && b.hasCardProgress && b.cardProgress.isFinite
            ? min(1, max(0, b.cardProgress)) : nil
        let warned = (b.severity == "stuck" || b.severity == "warn") && !b.severityReason.isEmpty
        return BatchHeader(title: headline(d), text: text, progress: progress, eta: LandingCardText.etaText(b),
                           reason: warned ? "\(b.severity): \(b.severityReason)" : "")
    }

    /// The lines of "Happening now" under the suites in flight: what it waits for, the round and
    /// how long nothing has been reported.
    public static func happeningLines(_ d: Mason_V1_BatchDetail) -> [String] {
        let b = d.batch
        var out: [String] = []
        let w = waiting(d)
        if !w.isEmpty { out.append(w) }
        if b.verifyRound > 0 {
            out.append(b.roundLimit > 0 ? "Round \(b.verifyRound) of at most \(b.roundLimit)" : "Round \(b.verifyRound)")
        }
        if b.lastProgressMs > 0 { out.append("Nothing reported for \(LandingCardText.duration(b.lastProgressMs))") }
        return out
    }

    // MARK: batch page tasks

    public struct BatchTaskGroup: Equatable {
        /// "Landed", "Parked", "Sent back", "Still verifying (round 2)"; empty before a split.
        public let label: String
        /// "landed", "parked", "held", "verifying", "pushing" or empty.
        public let kind: String
        public let items: [Mason_V1_TaskLanding]
    }

    /// The batch's tasks as Landing page cards, grouped once the batch has split. `landing` are
    /// the project's items in the landing view; a task that is not in this batch there (a finished
    /// batch) gets an item of its number, title and standing.
    public static func batchTasks(_ d: Mason_V1_BatchDetail, landing: [Mason_V1_TaskLanding]) -> [BatchTaskGroup] {
        let b = d.batch
        var all = b.tasks
        if all.isEmpty { all = d.members.map(\.task) }
        func item(_ task: UInt64) -> Mason_V1_TaskLanding {
            let member = d.members.first { $0.task == task }
            let standing = member?.standing ?? b.members.first { $0.task == task }?.standing ?? ""
            if b.running, var i = landing.first(where: { $0.task == task && $0.batch == b.id && $0.status == "in_batch" }) {
                if !standing.isEmpty { i.standing = standing }
                return i
            }
            var i = Mason_V1_TaskLanding()
            i.task = task; i.key = "#\(task)"; i.project = b.project; i.title = member?.title ?? ""
            i.batch = b.id; i.standing = standing
            i.status = b.running ? "in_batch" : "finished"
            return i
        }
        let split = LandingCards.splitBranches(b)
        if split.isEmpty { return all.isEmpty ? [] : [BatchTaskGroup(label: "", kind: "", items: all.map(item))] }
        return split.map { br in
            let over = !b.running && (br.kind == "verifying" || br.kind == "pushing")
            return BatchTaskGroup(label: over ? "Not landed" : br.label, kind: br.kind, items: br.tasks.map(item))
        }
    }

    // MARK: batch page repairs and conflicts

    /// The repair running now: what, for how long, how many turns, and what it is doing.
    public static func liveRepairLines(_ f: Mason_V1_FixLive) -> [String] {
        let kind = f.kind.isEmpty ? "repair session" : f.kind
        var head = "\(kind.prefix(1).uppercased())\(kind.dropFirst()) running for \(LandingCardText.duration(f.elapsedMs))"
        if f.turns > 0 { head += ", \(f.turns) turn\(f.turns == 1 ? "" : "s")" }
        return f.lastTool.isEmpty ? [head] : [head, "Now \(f.lastTool)"]
    }

    /// A finished repair: round, attempt and outcome, the files it changed, its summary.
    public static func repairLines(_ r: Mason_V1_FixResult) -> [String] {
        var out = ["Repair, round \(r.round), attempt \(r.attempt): \(r.outcome.isEmpty ? "no outcome" : r.outcome)"]
        if !r.files.isEmpty { out.append("Files: \(r.files.joined(separator: ", "))") }
        if !r.summary.isEmpty { out.append(r.summary) }
        return out
    }

    /// "Round 1, bisect (#1 #2): red".
    public static func rungText(_ r: Mason_V1_RungDetail) -> String {
        let name: String
        switch r.name {
        case "rerun-failed": name = "rerun of the failed tests"
        case "fix-base": name = "check of the base"
        case "fix-forward": name = "repair"
        default: name = r.name
        }
        let members = r.members.isEmpty ? "" : " (" + r.members.map { "#\($0)" }.joined(separator: " ") + ")"
        let verdict = r.verdict.isEmpty ? "no verdict yet" : r.verdict == "warn" ? "warning" : r.verdict
        return "Round \(r.round), \(name)\(members): \(verdict)"
    }

    /// "Conflict resolver on #12: resolved, a.rs, b.rs, 3 min".
    public static func resolverText(_ r: Mason_V1_ResolverRunDetail) -> String {
        var parts = [r.outcome.isEmpty ? "no outcome" : r.outcome]
        parts += r.files
        parts.append(LandingCardText.duration(r.ms))
        return "Conflict resolver on #\(r.task): " + parts.joined(separator: ", ") + (r.parallel ? " (in parallel)" : "")
    }

    // MARK: batch page links

    /// The live GitHub links the detail lists, else the batch line's; the pull request once.
    public static func githubLinks(_ d: Mason_V1_BatchDetail) -> [GithubLink] {
        var out = GithubLinks.all(Array(d.githubLinks))
        if out.isEmpty { out = GithubLinks.batch(d.batch) }
        if let p = GithubLinks.pullRequest(d.batch), !out.contains(where: { $0.url == p.url }) { out.append(p) }
        return out
    }

    public static func noteText(_ d: Mason_V1_BatchDetail) -> String { d.note.isEmpty ? d.batch.note : d.note }

    /// What the batch waits for: "waiting for a runner for 4 min"; empty when it waits for nothing.
    public static func waiting(_ d: Mason_V1_BatchDetail) -> String {
        d.waitingOn.isEmpty ? "" : "Waiting for \(d.waitingOn) for \(LandingCardText.duration(d.waitingMs))"
    }

    /// One phase row: "running suites: 12 min".
    public static func phaseText(_ p: Mason_V1_PhaseTiming) -> String {
        p.durationMs > 0 ? "\(p.phase): \(LandingCardText.duration(p.durationMs))" : p.phase
    }

    /// "#12 Title: parked by blame".
    public static func memberText(_ m: Mason_V1_BatchMemberDetail) -> String {
        "#\(m.task) \(m.title): \(m.standing)"
    }

    /// Whether the page keeps refreshing: only while the batch is live.
    public static func isLive(_ d: Mason_V1_BatchDetail?) -> Bool {
        guard let d, d.found else { return true }  // not loaded yet: keep asking
        return d.batch.running || (d.finishedMs == 0 && !["landed", "parked", "failed", "abandoned"].contains(d.batch.phase))
    }
}

/// The pages' loaded data, kept on the model and fed by the daemon's answers.
public struct LandingPagesState {
    public var detail: Mason_V1_BatchDetail?
    /// Which connection `detail` came over (#3771).
    public internal(set) var detailEpoch: UInt64 = 0
    public var detailError: String?
    public private(set) var historyProject = ""
    public private(set) var history: [Mason_V1_BatchHistoryLine] = []
    /// The cursor of the next (older) page; 0 when there is no more.
    public private(set) var nextBefore: UInt64 = 0
    public private(set) var historyLoaded = false
    public private(set) var historyLoading = false
    public var historyError: String?
    public var debts: [Mason_V1_DebtLine]?
    public var debtProject = ""
    public var debtNotice: String?
    /// The debt the owner pressed Waive on, and the reason typed so far.
    public var waiveAsk: UInt64?
    public var waiveReason = ""

    public init() {}

    public var canLoadMore: Bool { historyLoaded && nextBefore != 0 && !historyLoading }

    /// Start (or restart) the history of a project; returns the request for its first page.
    public mutating func beginHistory(_ project: String) -> Mason_V1_BatchHistoryRequest {
        historyProject = project; history = []; nextBefore = 0; historyLoaded = false; historyLoading = true; historyError = nil
        return request(before: 0)
    }

    /// The request for the next older page; nil when there is none or one is in flight.
    public mutating func beginMore() -> Mason_V1_BatchHistoryRequest? {
        guard canLoadMore else { return nil }
        historyLoading = true
        return request(before: nextBefore)
    }

    private func request(before: UInt64) -> Mason_V1_BatchHistoryRequest {
        .with { $0.project = historyProject; $0.before = before; $0.limit = LandingPages.historyPageSize }
    }

    /// A page arrived. Pages for another project, or ones already held, are dropped.
    public mutating func apply(_ page: Mason_V1_BatchHistory) {
        guard page.project.isEmpty || page.project == historyProject else { return }
        let have = Set(history.map(\.id))
        history += page.batches.filter { !have.contains($0.id) }
        nextBefore = page.nextBefore
        historyLoaded = true; historyLoading = false
    }

    public mutating func historyFailed(_ why: String) { historyError = why; historyLoading = false; historyLoaded = true }

    /// A paid or waived debt disappears at once; the list is asked again after.
    public mutating func drop(debt id: UInt64) { debts?.removeAll { $0.id == id } }

    public mutating func setDebts(_ list: [Mason_V1_DebtLine]) { debts = LandingPages.unresolved(list) }
}

extension MonitorModel {
    public func loadBatch(_ id: UInt64) {
        if landingPages.detail?.batch.id != id { landingPages.detail = nil }
        landingPages.detailError = nil
        send(.with { $0.id = "batch:\(id)"; $0.batchDetail = .with { $0.batch = id } })
    }

    public func loadHistory(_ project: String) {
        let r = landingPages.beginHistory(project)
        send(.with { $0.id = "history:\(project)"; $0.batchHistory = r })
    }

    public func loadMoreHistory() {
        guard let r = landingPages.beginMore() else { return }
        send(.with { $0.id = "history:\(r.project)"; $0.batchHistory = r })
    }

    public func loadDebts(_ project: String) {
        if landingPages.debtProject != project { landingPages.debts = nil; landingPages.debtProject = project }
        send(.with { $0.id = "debts:\(project)"; $0.listDebts = .with { $0.project = project } })
    }

    public func payDebt(_ id: UInt64) {
        landingPages.debtNotice = nil
        send(.with { $0.id = "debt-pay:\(id)"; $0.payDebt = .with { $0.debt = id } })
    }

    public func waiveDebt(_ id: UInt64, reason: String) {
        let r = reason.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !r.isEmpty else { return }
        landingPages.waiveAsk = nil; landingPages.waiveReason = ""; landingPages.debtNotice = nil
        send(.with { $0.id = "debt-waive:\(id)"; $0.reason = r; $0.waiveDebt = .with { $0.debt = id } })
    }

    /// The daemon's answers to the three pages' requests.
    func handleLanding(result r: Mason_V1_CommandResult) {
        if r.id.hasPrefix("batch:") {
            if r.ok, let d = LandingPages.decode(Mason_V1_BatchDetail.self, r.json), d.found {
                landingPages.detailEpoch = welcomes
                landingPages.detail = d
                landingPages.detailError = nil
            } else if !r.ok { landingPages.detailError = r.error }
        }
        if r.id.hasPrefix("history:") {
            if r.ok, let h = LandingPages.decode(Mason_V1_BatchHistory.self, r.json) { landingPages.apply(h) }
            else if !r.ok { landingPages.historyFailed(r.error) }
        }
        if r.id.hasPrefix("debts:") {
            if r.ok, let l = LandingPages.decode(Mason_V1_DebtList.self, r.json), r.id == "debts:\(landingPages.debtProject)" {
                landingPages.setDebts(l.debts)
            } else if !r.ok { landingPages.debtNotice = r.error }
        }
        if r.id.hasPrefix("debt-pay:") || r.id.hasPrefix("debt-waive:") {
            let waived = r.id.hasPrefix("debt-waive:")
            if r.ok {
                if waived, let id = UInt64(r.id.dropFirst("debt-waive:".count)) { landingPages.drop(debt: id) }
                landingPages.debtNotice = waived ? "Waived." : LandingPages.payNotice(r.json)
                loadDebts(landingPages.debtProject)
            } else { landingPages.debtNotice = r.error }
        }
    }
}
