// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import MasonTokens

/// The pure layout rules of the Landing page's cards (#1569): which projects get a card, in
/// what order, which are only named on the idle line, how wide a card is, and how the
/// queued tasks are grouped under the daemon's planned groups. No views.
public enum LandingCards {
    /// Tasks in a running batch.
    public static func landingCount(_ c: Mason_V1_ProjectLanding) -> Int {
        c.items.filter { $0.status == "in_batch" }.count
    }

    /// Tasks waiting in the queue.
    public static func queuedCount(_ c: Mason_V1_ProjectLanding) -> Int {
        c.items.filter { $0.status != "in_batch" }.count
    }

    /// The amount of content: landing tasks + queued tasks + unresolved debts.
    public static func weight(_ c: Mason_V1_ProjectLanding) -> Int {
        landingCount(c) + queuedCount(c) + c.debts.count
    }

    /// Nothing landing, nothing queued, no debt: the project is only named on the idle line.
    /// A freeze keeps its own card: the owner has to see why landing stopped.
    public static func isIdle(_ c: Mason_V1_ProjectLanding) -> Bool { weight(c) == 0 && c.freezes.isEmpty }

    /// The lines under a freeze on a card: what the fix task is doing (or what lifts the freeze),
    /// what is running on the base since, and the failing run. The daemon words them (#2050).
    public static func freezeLines(_ f: Mason_V1_FreezeLine) -> [String] {
        var out = [f.fixNote, f.lifting]
        if !f.runURL.isEmpty { out.append("failing run: \(f.runURL)") }
        return out.filter { !$0.isEmpty }
    }

    /// Approve is offered when the fix task waits for the owner (proposed or deferred).
    public static func canApproveFix(_ f: Mason_V1_FreezeLine) -> Bool { f.fixNeedsApproval && f.fixTask > 0 }

    /// Every reason landing is held for the project, as the daemon lists them.
    public static func holdLines(_ c: Mason_V1_ProjectLanding) -> [String] { c.holds.filter { !$0.isEmpty } }

    /// The cards to draw, most content first (ties by name, so the order is stable), and the
    /// names of the idle projects (by name) for the idle line.
    public static func layout(_ cards: [Mason_V1_ProjectLanding]) -> (cards: [Mason_V1_ProjectLanding], waiting: [String]) {
        let busy = cards.filter { !isIdle($0) }.sorted {
            let (a, b) = (weight($0), weight($1))
            return a != b ? a > b : $0.project < $1.project
        }
        let waiting = cards.filter(isIdle).map(\.project).sorted()
        return (busy, waiting)
    }

    /// "develop red at 0123456789: 2 tests (fix #7, #9)" (#3572), or nil when nothing is known red.
    public static func developRed(_ c: Mason_V1_ProjectLanding) -> String? {
        c.developRed.isEmpty ? nil : c.developRed
    }

    /// "2 fixed tests being confirmed on develop (#7 17/20, #9 1/20)" (#4728), or nil when none is.
    public static func developConfirming(_ c: Mason_V1_ProjectLanding) -> String? {
        c.developConfirming.isEmpty ? nil : c.developConfirming
    }

    /// The base's flaky tests (#4842), or nil when there are none (or an older daemon).
    public static func developFlaky(_ c: Mason_V1_ProjectLanding) -> Mason_V1_FlakyTests? {
        c.hasDevelopFlaky && !c.developFlaky.line.isEmpty ? c.developFlaky : nil
    }

    /// "Idle: disk_free, djukebox": the line under the cards; nil when no project is idle.
    public static func idleLine(_ names: [String]) -> String? {
        names.isEmpty ? nil : "Idle: " + names.joined(separator: ", ")
    }

    // MARK: a project's problems (#4284)

    /// One thing wrong (or being confirmed) with a project: its card says it on one line, cut
    /// where it does not fit, and its queue page says all of it.
    public struct Problem: Equatable, Sendable, Identifiable {
        public enum Kind: String, Equatable, Sendable {
            case drain, developRed, developFlaky, developConfirming, freeze, hold, settings
        }
        public let kind: Kind
        /// Stable within one card.
        public let id: String
        /// All of it, possibly several lines.
        public let full: String
        /// The tests of a flaky line; empty for every other kind.
        public var tests: [Mason_V1_FlakyTest] = []
        /// The card's line: the whole text with its line breaks taken out.
        public var line: String {
            full.split(whereSeparator: \.isNewline).joined(separator: " · ")
        }
        /// Drawn in the attention colour; flaky tests are a warning and a confirmation only news.
        public var attention: Bool { kind != .developConfirming && !warning }
        /// Drawn in the warning colour, with a warning symbol.
        public var warning: Bool { kind == .developFlaky }
    }

    /// The project's problems, in the order they are drawn. A hold that only repeats a freeze
    /// is left out.
    public static func problems(_ c: Mason_V1_ProjectLanding) -> [Problem] {
        var out: [Problem] = []
        func add(_ kind: Problem.Kind, _ full: String?, _ n: Int = 0) {
            if let full { out.append(Problem(kind: kind, id: "\(kind.rawValue):\(n)", full: full)) }
        }
        add(.drain, drainHold(c))
        add(.developRed, developRed(c))
        if let f = developFlaky(c) {
            out.append(Problem(kind: .developFlaky, id: "developFlaky:0", full: f.line, tests: f.tests))
        }
        add(.developConfirming, developConfirming(c))
        for (n, f) in c.freezes.enumerated() {
            add(.freeze, (["Frozen: \(f.reason)"] + freezeLines(f)).joined(separator: "\n"), n)
        }
        let frozen = Set(c.freezes.map { "frozen: \($0.reason)" })
        for (n, h) in holdLines(c).filter({ !frozen.contains($0) }).enumerated() {
            add(.hold, "Held: \(h)", n)
        }
        add(.settings, c.modeError.isEmpty ? nil : "Landing settings: \(c.modeError)")
        return out
    }

    /// The landing settings in words, for the top of the queue page; nil for the defaults.
    public static func settingsText(_ c: Mason_V1_ProjectLanding) -> String? {
        c.mode.isEmpty || c.mode == "default" ? nil : c.mode
    }

    /// "1 debt" / "3 debts": the card's link to the debts page; nil without debts.
    public static func debtsLink(_ c: Mason_V1_ProjectLanding) -> String? {
        let n = c.debts.count
        return n == 0 ? nil : "\(n) debt\(n == 1 ? "" : "s")"
    }

    // MARK: batch cards (#4282)

    /// The running batches in the order their cards are drawn: the daemon's, or from an older
    /// daemon (no card line on any of them) by id, lowest first.
    public static func runningBatches(_ batches: [Mason_V1_BatchLine]) -> [Mason_V1_BatchLine] {
        let running = batches.filter(\.running)
        return running.allSatisfy { $0.cardText.isEmpty } ? running.sorted { $0.id < $1.id } : running
    }

    /// All that a running batch's small card on the Landing page says.
    public struct BatchCard: Equatable, Sendable {
        public let id: UInt64
        /// "Batch #7".
        public let title: String
        /// "12 tasks".
        public let tasks: String
        /// The daemon's card line; from an older daemon its phase or state in words.
        public let line: String
        /// 0...1; nil draws no bar.
        public let progress: Double?
        /// "ok", "warn" or "stuck".
        public let severity: String
        /// Why the batch is warned or stuck; empty when it is neither.
        public let reason: String

        /// The hover text: the whole line, the reason, and `open` (how to open the card).
        public func hover(open: String = "") -> String {
            [line, reason, open].filter { !$0.isEmpty }.joined(separator: "\n")
        }
    }

    public static func batchCard(_ b: Mason_V1_BatchLine) -> BatchCard {
        let line = [b.cardText, b.phaseWords, b.stateText, b.phase].first { !$0.isEmpty } ?? ""
        let progress = b.hasCardProgress && b.cardProgress.isFinite ? min(1, max(0, b.cardProgress)) : nil
        let warned = b.severity == "stuck" || b.severity == "warn"
        return BatchCard(id: b.id, title: "Batch #\(b.id)", tasks: LandingCardText.batchSizeText(b), line: line,
                         progress: progress, severity: b.severity, reason: warned ? b.severityReason : "")
    }

    // MARK: masond update drain (#2048)

    /// The card header's "not forming: held for the masond update (since 18:48)", or nil when
    /// no drain holds the project's batches. Shown whatever else holds it (a freeze too).
    public static func drainHold(_ c: Mason_V1_ProjectLanding) -> String? {
        c.drainHold.isEmpty ? nil : c.drainHold
    }

    /// The page line about a drain holding landing, or nil when none runs.
    public static func drainLine(_ v: Mason_V1_LandingView) -> String? {
        v.drain.isEmpty ? nil : v.drain
    }

    // MARK: width

    /// Initial width: slightly wider than the left panel.
    public static let initialWidth = Double(MasonTokens.sizeSidebarWidth) * 1.15
    public static let minWidth = Double(MasonTokens.sizeSidebarWidthMin)
    public static let maxWidth = 900.0

    public static func clampWidth(_ w: Double) -> Double {
        guard w.isFinite else { return initialWidth }
        return min(maxWidth, max(minWidth, w))
    }

    static let widthKeyPrefix = "landingCard.width:"
    static func widthKey(_ project: String) -> String { widthKeyPrefix + project }

    /// The width kept for a project across launches (clamped; the initial width when none).
    public static func width(_ project: String, _ prefs: Preferences) -> Double {
        clampWidth(prefs.double(widthKey(project)) ?? initialWidth)
    }

    /// Keeps a width, clamped, and returns what was kept.
    @discardableResult
    public static func setWidth(_ w: Double, for project: String, _ prefs: Preferences) -> Double {
        let c = clampWidth(w)
        prefs.setDouble(c, for: widthKey(project))
        return c
    }

    // MARK: task cards (#2220)

    /// The width a task card gets inside a project card: the card's width less its padding twice.
    public static func innerWidth(cardWidth: Double, padding: Double) -> Double {
        max(0, cardWidth - 2 * padding)
    }

    /// The task card size a project card's inner width gives: under 260 pt M, 260-339 L,
    /// 340-439 XL, 440 and up XXL. Widening the card shows more on each task card.
    public static func taskCardSize(innerWidth w: Double) -> TaskCardSize {
        guard w.isFinite else { return .m }
        if w >= 440 { return .xxl }
        if w >= 340 { return .xl }
        if w >= 260 { return .l }
        return .m
    }

    /// What a landing item's card says: the daemon's row when it sent one, else the item's own
    /// key, title and status (queued waits, in a batch runs).
    public static func taskContent(_ i: Mason_V1_TaskLanding) -> TaskCardContent {
        var c = i.hasRow ? TaskCardContent(row: i.row) : TaskCardContent()
        if c.id == 0 { c.id = i.task }
        if c.key.isEmpty { c.key = i.key }
        if c.title.isEmpty { c.title = i.title }
        if c.project.isEmpty { c.project = i.project }
        if !i.hasRow { c.status = i.status == "in_batch" ? "running" : i.status == "finished" ? "done" : "waiting" }
        return c
    }

    /// The accessory line under a card: its standing in the batch, or its place in the queue and
    /// why. Empty when the item says neither.
    public static func extras(_ i: Mason_V1_TaskLanding) -> String {
        // #2660: the landing step the daemon names ("lint", "queued"), unless it only repeats "queued".
        let step = i.stepName.isEmpty || i.stepName.lowercased() == "queued" ? "" : "\(i.stepName) · "
        if i.status == "finished" { return i.standing }
        if i.status == "in_batch" { return i.standing.isEmpty ? i.stepName : "\(step)\(i.standing)" }
        if i.position > 0 { return step + (i.why.isEmpty ? "queued #\(i.position)" : "queued #\(i.position), \(i.why)") }
        return step + i.why
    }

    // MARK: planned groups

    /// One planned group with its tasks (rows from the project's items; a task the items do not
    /// carry has no row and is shown by id).
    public struct PlannedGroupRows: Equatable {
        public let heading: String
        public let ordinal: UInt32
        public let tasks: [UInt64]
        public let size: String
        public let why: String
        public let starts: String
        /// Why the group ends where it does, or empty.
        public let ends: String
        /// "lands ~09:10", or empty.
        public let lands: String
        /// The daemon offers Close window on this group (the first, still in its window).
        public let canCloseWindow: Bool
        /// "1st", "2nd": the group's place among the planned ones (the daemon's ordinal).
        public let rank: String
        /// The daemon's words for the rank ("lands 2nd · high priority"); empty from an older daemon.
        public let rankText: String
        /// "urgent" | "high" | "normal" | "low", or empty.
        public let priority: String
        /// The group holds only client work (lane "clients").
        public let clientOnly: Bool
        /// One line per task kept out of an earlier batch or group, with the reason.
        public let keptApart: [String]
        /// What the group waits on to start, or empty.
        public let waitsOn: String
    }

    /// "1st", "2nd", "3rd", "4th", "11th".
    public static func ordinalWord(_ n: UInt32) -> String {
        let suffix: String
        switch (n % 100, n % 10) {
        case (11...13, _): suffix = "th"
        case (_, 1): suffix = "st"
        case (_, 2): suffix = "nd"
        case (_, 3): suffix = "rd"
        default: suffix = "th"
        }
        return "\(n)\(suffix)"
    }

    /// The badges on a running batch (#2959): priority, client-only, the rank words, and the
    /// "keeps out" lines. All empty from an older daemon.
    public struct BatchBadges: Equatable {
        public let rankText: String
        public let priority: String
        public let clientOnly: Bool
        public let keepsOut: [String]
        public let waitsOn: String
        public var isEmpty: Bool {
            rankText.isEmpty && priority.isEmpty && !clientOnly && keepsOut.isEmpty && waitsOn.isEmpty
        }
    }

    public static func batchBadges(_ b: Mason_V1_BatchLine) -> BatchBadges {
        BatchBadges(
            rankText: b.rankText, priority: b.priority, clientOnly: b.lane == "clients",
            keepsOut: b.keptApart.map(\.text).filter { !$0.isEmpty },
            waitsOn: b.hasWaitsOn ? b.waitsOn.text : "")
    }

    /// "Next batch" for the first group, "Then" for the rest.
    public static func heading(_ ordinal: UInt32) -> String { ordinal <= 1 ? "Next batch" : "Then" }

    /// The planned groups first-to-land first, each with its heading, size ("3 tasks") and why
    /// it ends there.
    public static func plannedGroups(_ c: Mason_V1_ProjectLanding) -> [PlannedGroupRows] {
        c.planned.sorted { $0.ordinal < $1.ordinal }.enumerated().map { (i, g) in
            let n = g.tasks.count
            let ends = g.endsText.isEmpty ? g.ends : g.endsText
            return PlannedGroupRows(
                heading: i == 0 ? "Next batch" : "Then", ordinal: g.ordinal, tasks: g.tasks,
                size: "\(n) task\(n == 1 ? "" : "s")",
                why: [ends, g.landsText].filter { !$0.isEmpty }.joined(separator: " · "),
                starts: g.starts, ends: ends, lands: g.landsText, canCloseWindow: g.canCloseWindow,
                rank: g.ordinal > 0 ? ordinalWord(g.ordinal) : ordinalWord(UInt32(i + 1)),
                rankText: g.rankText, priority: g.priority, clientOnly: g.lane == "clients",
                keptApart: g.keptApart.map(\.text).filter { !$0.isEmpty },
                waitsOn: g.hasWaitsOn ? g.waitsOn.text : "")
        }
    }

    /// Queued tasks the planned groups do not cover (an older daemon, or the plan lagging the
    /// queue), in queue order.
    public static func unplanned(_ c: Mason_V1_ProjectLanding) -> [Mason_V1_TaskLanding] {
        let planned = Set(c.planned.flatMap(\.tasks))
        return c.items.filter { $0.status != "in_batch" && !planned.contains($0.task) }.sorted { $0.position < $1.position }
    }

    // MARK: waiting tasks on a project card (#4283)

    /// How many planned groups a project card draws.
    public static let plannedCardCount = 2

    /// All that a planned batch's small card says: it has no number or progress yet.
    public struct PlannedCard: Equatable, Sendable {
        public let ordinal: UInt32
        /// "Next batch" or "Then".
        public let heading: String
        /// "3 tasks".
        public let tasks: String
        /// When it starts, else when it lands, else why it ends there; empty when none is said.
        public let line: String
        /// The hover text: the whole line.
        public var hover: String { line }
    }

    /// What waits to land, as a project card says it.
    public struct WaitingSummary: Equatable, Sendable {
        /// The first planned groups.
        public let planned: [PlannedCard]
        /// "+N more tasks waiting" for the tasks on none of `planned`, "N tasks waiting" when
        /// there is no planned group; nil when N is 0.
        public let more: String?
    }

    public static func waitingSummary(_ c: Mason_V1_ProjectLanding) -> WaitingSummary {
        let groups = plannedGroups(c)
        let planned = groups.prefix(plannedCardCount).map { g in
            let starts = g.starts.isEmpty ? "" : "Starts: \(g.starts)"
            return PlannedCard(ordinal: g.ordinal, heading: g.heading, tasks: g.size,
                               line: [starts, g.lands, g.ends].first { !$0.isEmpty } ?? "")
        }
        let rest = groups.dropFirst(plannedCardCount).reduce(unplanned(c).count) { $0 + $1.tasks.count }
        let tasks = "task\(rest == 1 ? "" : "s")"
        let more = rest == 0 ? nil : planned.isEmpty ? "\(rest) \(tasks) waiting" : "+\(rest) more \(tasks) waiting"
        return WaitingSummary(planned: planned, more: more)
    }

    // MARK: split batch

    /// One branch of a split batch, drawn as an indented tree under the batch.
    public struct SplitBranch: Equatable {
        public let label: String
        public let tasks: [UInt64]
        /// "landed", "parked", "held", "verifying" or "pushing".
        public let kind: String
    }

    /// The halves of a batch that has split: what landed, what was parked, and what is still
    /// being verified (with the round). Empty for a batch that never split.
    public static func splitBranches(_ b: Mason_V1_BatchLine) -> [SplitBranch] {
        guard b.splitRound > 1 || !b.landed.isEmpty || !b.parked.isEmpty || !b.heldBack.isEmpty else { return [] }
        let done = Set(b.landed).union(b.parked).union(b.heldBack)
        let rest = b.tasks.filter { !done.contains($0) }
        var out: [SplitBranch] = []
        if !b.landed.isEmpty { out.append(SplitBranch(label: "Landed", tasks: b.landed, kind: "landed")) }
        if !b.parked.isEmpty { out.append(SplitBranch(label: "Parked", tasks: b.parked, kind: "parked")) }
        if !b.heldBack.isEmpty { out.append(SplitBranch(label: "Sent back", tasks: b.heldBack, kind: "held")) }
        if !rest.isEmpty && b.phase == "promoting" {
            // Past verifying: the rest are being pushed, not verified again.
            out.append(SplitBranch(label: "Pushing", tasks: rest, kind: "pushing"))
        } else if !rest.isEmpty {
            out.append(SplitBranch(label: b.splitRound > 0 ? "Still verifying (round \(b.splitRound))" : "Still verifying",
                                   tasks: rest, kind: "verifying"))
        }
        return out
    }
}

extension MonitorModel {
    /// A card's kept width.
    public func landingCardWidth(_ key: String) -> Double { LandingCards.width(key, prefs) }

    @discardableResult
    public func setLandingCardWidth(_ w: Double, for key: String) -> Double { LandingCards.setWidth(w, for: key, prefs) }
}

/// The words on a card's current batch.
public enum LandingCardText {
    /// "12 tasks" / "1 task": every task the batch formed with; an older daemon sends only `members`, then `rows`.
    public static func batchSizeText(_ b: Mason_V1_BatchLine?, rows: Int = 0) -> String {
        let n = [b?.tasks.count ?? 0, b?.members.count ?? 0, rows].first { $0 > 0 } ?? 0
        return "\(n) task\(n == 1 ? "" : "s")"
    }

    /// "lands ~07:25 if green, +~40 min per red round" (#3010): the daemon's estimate of when the batch
    /// lands, and what each red round adds; empty while it has none.
    public static func etaText(_ b: Mason_V1_BatchLine?) -> String { b?.etaText ?? "" }

    /// "17 min", "45 s".
    public static func duration(_ ms: UInt64) -> String {
        ms >= 60_000 ? "\(ms / 60_000) min" : "\(ms / 1000) s"
    }

    /// "in this phase 17 min (usually ~6 min)".
    public static func timing(_ b: Mason_V1_BatchLine) -> String {
        var t = "In this phase \(duration(b.phaseMs))"
        if b.typicalMs > 0 { t += " (usually ~\(max(1, b.typicalMs / 60_000)) min)" }
        return t
    }

    /// "cargo-workspace on GitHub · step 4 of 7 (cargo test) · 1,212 of ~3,635 tests".
    public static func suite(_ s: Mason_V1_BatchSuiteProgress) -> String {
        var parts = ["\(s.name) on \(s.place)"]
        if !s.activity.isEmpty { parts.append(s.activity) }
        if s.done > 0 {
            parts.append(s.total == 0 ? "\(s.done) tests" : "\(s.done) of \(s.totalExpected ? "~" : "")\(s.total) tests")
        }
        return parts.joined(separator: " · ")
    }
}
