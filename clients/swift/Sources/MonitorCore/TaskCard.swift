// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import Foundation
import MasonProtocol

/// Task #2216: the six sizes of the shared task card, XS to XXL. A size is a box in points at text
/// zoom 1, sized for the theme's body text (task #2835); the box and every line metric grow with
/// the text zoom, and the text itself uses the theme's styles, so a size only picks how much shows. Each size shows everything
/// the one before it shows (`TaskCardLayout.fit` decides which lines fit the box).
public enum TaskCardSize: Int, CaseIterable, Equatable, Sendable, Comparable {
    case xs, s, m, l, xl, xxl

    public static func < (a: TaskCardSize, b: TaskCardSize) -> Bool { a.rawValue < b.rawValue }

    /// The card's box at text zoom 1: 88x36, 128x56, 192x92, 256x128, 320x180, 384x254.
    public var box: CGSize {
        switch self {
        case .xs: return CGSize(width: 88, height: 36)
        case .s: return CGSize(width: 128, height: 56)
        case .m: return CGSize(width: 192, height: 92)
        case .l: return CGSize(width: 256, height: 128)
        case .xl: return CGSize(width: 320, height: 180)
        case .xxl: return CGSize(width: 384, height: 254)
        }
    }

    /// The box at a text zoom: the zoom-1 box times the zoom.
    public func box(zoom: Double) -> CGSize {
        let z = TaskCardLayout.clampZoom(zoom)
        return CGSize(width: box.width * z, height: box.height * z)
    }

    /// How many text lines the box holds under the key line, with no count line above the bar.
    public var lineBudget: Int {
        let room = box.height - TaskCardLayout.topPad - TaskCardLayout.barBlock(hasCount: false) - TaskCardLayout.keyLine
        return max(0, Int(room / TaskCardLayout.textLine))
    }

    /// The most title lines this size gives the title: none at XS, one at S, two from M.
    public var titleLineLimit: Int {
        switch self {
        case .xs: return 0
        case .s: return 1
        default: return 2
        }
    }

    /// The size's name as kept in the preferences and spoken.
    public var name: String {
        switch self {
        case .xs: return "XS"
        case .s: return "S"
        case .m: return "M"
        case .l: return "L"
        case .xl: return "XL"
        case .xxl: return "XXL"
        }
    }

    public init?(name: String) {
        guard let s = Self.allCases.first(where: { $0.name == name }) else { return nil }
        self = s
    }

    /// The size the task graph's old scale preference (`taskGraph.scale`) maps to:
    /// 0.75 -> XS, 1 -> S, 1.25 and 1.5 -> M, 2 -> L, 2.5 -> XL, 3 -> XXL; anything else the nearest.
    public init(legacyScale s: Double) {
        guard s.isFinite else { self = .s; return }
        let table: [(Double, TaskCardSize)] = [(0.75, .xs), (1, .s), (1.25, .m), (1.5, .m), (2, .l), (2.5, .xl), (3, .xxl)]
        self = table.min(by: { abs($0.0 - s) < abs($1.0 - s) })?.1 ?? .s
    }

    /// The scale of the old geometry that has this size's width (for the callers that still scale).
    public var legacyScale: Double { Double(box.width) / 96 }

    /// The next size up (`by: 1`) or down (`by: -1`); the same size at an end.
    public func stepped(by d: Int) -> TaskCardSize {
        TaskCardSize(rawValue: min(max(rawValue + d, 0), Self.allCases.count - 1)) ?? self
    }
}

/// The task priorities, highest first, as the daemon names them.
public enum TaskPriorityLevel: String, CaseIterable, Sendable {
    case urgent, high, normal, low
    /// "Urgent", "High", "Normal", "Low"; the text itself for anything else.
    public static func title(_ p: String) -> String { p.prefix(1).uppercased() + p.dropFirst() }
}

/// One link on a card: a task and its state ("" when not known).
public struct TaskCardLink: Equatable, Sendable {
    public var id: UInt64
    public var state: String
    public init(id: UInt64, state: String = "") { self.id = id; self.state = state }
    /// "#12" or "#12 (landed)".
    public var text: String { state.isEmpty ? "#\(id)" : "#\(id) (\(state))" }
}

/// What a card can say about a task, every field optional, built from a sidebar row, a graph node or
/// a landed card. Pure: the view adds the live things (clock, bar, count).
public struct TaskCardContent: Equatable, Sendable {
    public var id: UInt64 = 0
    public var key = ""
    public var project = ""
    public var title = ""
    public var state = ""
    /// `running`, `waiting`, `problem` or `done`: the card's colour.
    public var status = "done"
    /// The wait sentence, the step or the failure (`QueueWait.line`).
    public var activity = ""
    public var step = ""
    public var check = ""
    public var doing = ""
    public var model = ""
    public var stateSinceMs: UInt64 = 0
    public var inStateMs: UInt64 = 0
    public var typical = ""
    public var runOn = ""
    public var account = ""
    public var blockers: [TaskCardLink] = []
    public var blocks: [TaskCardLink] = []
    public var issue: UInt64 = 0
    public var issueURL = ""
    public var canApprove = false
    /// What the daemon offers on the task (the context menu reads land_now and cancel).
    public var allowedActions: [String] = []
    public var summary = ""
    public var proposal = ""
    public var testImmune = false
    public var diagnosis = ""
    public var badge: Mason_V1_TaskBadge?
    /// What the task waits on (`TaskRow.waiting_on`): `landing`, `resource`, `other` or "".
    public var waitingOn = ""
    /// The running cell's count (set by the view from the live bar); shown above the bar from M.
    public var countText = ""
    /// The GitHub chips of a task waiting on GitHub (`active_github`); empty from an older daemon.
    public var github: [GithubLink] = []
    /// `TaskRow.priority`: "urgent", "high", "normal", "low", or "" from an older daemon.
    public var priority = ""

    public init() {}

    /// The word the key line shows for the priority at a size: nothing for Normal at XS and S
    /// (the common case stays quiet), every level from M, nothing for XS (a mark, no word) or an empty level.
    public func priorityWord(size: TaskCardSize) -> String? {
        guard size >= .s, TaskPriorityLevel(rawValue: priority) != nil else { return nil }
        if priority == "normal" && size < .m { return nil }
        return TaskPriorityLevel.title(priority)
    }

    /// Whether the XS card draws its priority mark (no word): any level but Normal.
    public var showsPriorityMark: Bool { ["urgent", "high", "low"].contains(priority) }

    /// "priority high", or "" when the level is not known.
    public var spokenPriority: String {
        TaskPriorityLevel(rawValue: priority) == nil ? "" : "priority \(priority)"
    }

    /// The status colour a sidebar row's state stands for.
    public static func status(forState s: String) -> String {
        switch s {
        case "developing", "testing", "reviewing", "landing", "running", "verifying": return "running"
        case "failed", "stuck", "held": return "problem"
        case "landed", "canceled", "done": return "done"
        default: return "waiting"
        }
    }

    /// From a sidebar row. `canAct` lets the Approve line show for a proposed task.
    public init(row r: TaskRow, canAct: Bool = false, showAccount: Bool = true) {
        id = r.id; key = r.key; project = r.project; title = r.title; state = r.state
        status = Self.status(forState: r.state)
        activity = QueueWait.line(r)
        step = r.step; check = r.check; doing = r.doing
        model = r.display.isEmpty ? r.model : r.display
        stateSinceMs = r.stateSinceMs; inStateMs = r.inStateMs; typical = r.typical
        // The same words as `MonitorModel.runOnMarker`, which is main-actor bound.
        runOn = r.runOnOverride.isEmpty ? "" : "runs on \(r.runOnOverride)"
        account = showAccount ? r.account : ""
        blockers = r.blockerLinks.isEmpty
            ? r.blockers.map { TaskCardLink(id: $0) }
            : r.blockerLinks.map { TaskCardLink(id: $0.task, state: $0.state) }
        blocks = r.blocks.map { TaskCardLink(id: $0) }
        issue = r.issue; issueURL = r.issueURL
        canApprove = canAct && r.state == "proposed" && r.allowedActions.contains("approve")
        allowedActions = Array(r.allowedActions)
        proposal = r.proposal
        testImmune = r.testImmune; diagnosis = r.diagnosis
        badge = r.hasBadge ? r.badge : nil
        github = GithubLinks.chips(r)
        waitingOn = r.waitingOn
        priority = r.priority
    }

    /// Whether the card is drawn faded (#3057).
    public var isWaiting: Bool { !waitingOn.isEmpty }

    /// "waiting: for another task to land", "waiting: for a resource", "waiting" or "".
    public var waitingPhrase: String { CardFade.phrase(waitingOn: waitingOn) }

    /// From a graph node: its `row` when the daemon sent one, else its own fields (every field
    /// the row would have had is simply absent).
    public init(node n: Mason_V1_GraphNode, canAct: Bool = false, showAccount: Bool = true) {
        var c = n.hasRow ? TaskCardContent(row: n.row, canAct: canAct, showAccount: showAccount) : TaskCardContent()
        if n.hasRow {
            // The row has no status or summary of its own that the graph does not set.
            if !n.status.isEmpty { c.status = n.status }
            if c.id == 0 { c.id = n.id }
            if c.key.isEmpty { c.key = n.key }
            if c.title.isEmpty { c.title = n.title }
            if c.project.isEmpty { c.project = n.project }
            if c.state.isEmpty { c.state = n.state }
            if c.activity.isEmpty { c.activity = n.statusText }
            if c.step.isEmpty { c.step = n.step }
        } else {
            c.id = n.id; c.key = n.key; c.project = n.project; c.title = n.title; c.state = n.state
            c.status = n.status.isEmpty ? Self.status(forState: n.state) : n.status
            c.activity = n.statusText; c.step = n.step
            c.blockers = n.needs.map { TaskCardLink(id: $0.id, state: $0.state) }
            c.priority = n.priority
        }
        c.summary = n.summary
        if c.badge == nil, n.hasBadge { c.badge = n.badge }
        self = c
    }

    /// From a card of the Landed page.
    public init(landed c: Mason_V1_LandedCard) {
        id = c.id; key = c.key; title = c.title; state = "landed"; status = "done"
        activity = c.batch > 0 ? "landed in batch #\(c.batch)" : "landed"
    }

    /// "12 min, usually 15 to 20 min" at daemon time `now`; nil when nothing is known.
    public func timeText(now: UInt64) -> String? {
        guard stateSinceMs != 0 || inStateMs != 0 || !typical.isEmpty else { return nil }
        let ms = stateSinceMs == 0 ? inStateMs : (now > stateSinceMs ? now - stateSinceMs : 0)
        let d = Format.duration(ms: ms)
        return typical.isEmpty ? d : "\(d), \(typical)"
    }

    /// The test-immune and diagnosis marks as one line, nil when neither applies.
    public var marks: String? {
        var m: [String] = []
        if testImmune { m.append("immune to testing") }
        switch diagnosis {
        case "ready": m.append("diagnosis ready")
        case "running": m.append("diagnosing")
        default: break
        }
        return m.isEmpty ? nil : m.joined(separator: " · ")
    }
}

/// Which lines a card shows, from its content, its size and its width.
public enum TaskCardLayout {
    // Task #2835: the metrics at text zoom 1, for the theme's body (14 pt) and small (12 pt) text:
    // a body line is about 17 pt tall. Every one grows with the text zoom (`zoom:` parameters).
    public static let topPad: CGFloat = 6
    public static let keyLine: CGFloat = 20
    public static let textLine: CGFloat = 18
    public static let approveLine: CGFloat = 26
    public static let countLine: CGFloat = 16
    public static let barHeight: CGFloat = 4
    public static let bottomPad: CGFloat = 6
    public static let leftPad: CGFloat = 8
    /// Room kept at the right for the health badge.
    public static let rightPad: CGFloat = 16
    /// About 7.3 pt a character at the body font.
    public static let charWidth: CGFloat = 7.3

    /// The zoom a card honours: the theme's text zoom, kept finite and at least 0.5.
    public static func clampZoom(_ z: Double) -> CGFloat { z.isFinite ? CGFloat(max(z, 0.5)) : 1 }

    public static func barBlock(hasCount: Bool) -> CGFloat { (hasCount ? countLine : 0) + barHeight + bottomPad }

    /// A line of a card, other than the key line and the bar that always stay.
    public enum Line: Equatable, Sendable, CaseIterable {
        case title, activity, time, model, step, check, doing, runOn, account, blockers, issue, approve
        case summary, blocks, proposal, marks

        /// The smallest size that shows the line.
        public var from: TaskCardSize {
            switch self {
            case .title: return .s
            case .activity: return .m
            case .time, .model, .step: return .l
            case .check, .doing, .runOn, .account, .blockers, .issue, .approve: return .xl
            case .summary, .blocks, .proposal, .marks: return .xxl
            }
        }
    }

    /// The order lines give way in, first to go first: the summary, blocks, proposal, then the rest
    /// of what XXL and XL add, then run-on and account before model, time and activity; the title's
    /// lines go last (down to none), and the key line and bar never.
    public static let dropOrder: [Line] = [
        .summary, .blocks, .proposal, .marks, .issue, .blockers, .account, .runOn,
        .doing, .check, .step, .model, .time, .activity, .approve, .title,
    ]

    /// The outcome: the lines shown, in display order, the title's and summary's line counts, whether
    /// the count shows above the bar, and the height a fluid card needs.
    public struct Fit: Equatable, Sendable {
        public var lines: [Line]
        public var titleLines: Int
        public var summaryLines: Int
        public var showCount: Bool
        /// Top pad, key line, shown lines, bar block: at most the size's own height.
        public var height: CGFloat
        public func shows(_ l: Line) -> Bool { lines.contains(l) }
    }

    private static func present(_ l: Line, _ c: TaskCardContent) -> Bool {
        switch l {
        case .title: return !c.title.isEmpty
        case .activity: return !c.activity.isEmpty
        case .time: return c.stateSinceMs != 0 || c.inStateMs != 0 || !c.typical.isEmpty
        case .model: return !c.model.isEmpty
        case .step: return !c.step.isEmpty && c.step != c.activity
        case .check: return !c.check.isEmpty
        case .doing: return !c.doing.isEmpty
        case .runOn: return !c.runOn.isEmpty
        case .account: return !c.account.isEmpty
        case .blockers: return !c.blockers.isEmpty
        case .issue: return c.issue != 0
        case .approve: return c.canApprove
        case .summary: return !c.summary.isEmpty
        case .blocks: return !c.blocks.isEmpty
        case .proposal: return !c.proposal.isEmpty
        case .marks: return c.marks != nil
        }
    }

    /// Lines a text needs at `width` (estimated by character count).
    /// `width` is in points at the text zoom `zoom`.
    public static func wrapLines(_ text: String, width: CGFloat, zoom: Double = 1) -> Int {
        let z = clampZoom(zoom)
        let perLine = max(1, Int((width / z - leftPad - rightPad) / charWidth))
        return max(1, (text.count + perLine - 1) / perLine)
    }

    /// `width` and the returned height are in points at the text zoom `zoom`; the line choice is the
    /// same at every zoom (the box and the metrics scale together).
    public static func fit(content c: TaskCardContent, size: TaskCardSize, width: CGFloat? = nil, zoom: Double = 1) -> Fit {
        let z = clampZoom(zoom)
        let w = (width ?? size.box.width * z) / z
        let showCount = size >= .m && !c.countText.isEmpty
        let room = size.box.height - topPad - keyLine - barBlock(hasCount: showCount)
        var shown = Line.allCases.filter { $0 != .summary && $0.from <= size && present($0, c) }
        var titleLines = shown.contains(.title) ? min(size.titleLineLimit, wrapLines(c.title, width: w)) : 0
        if titleLines == 0 { shown.removeAll { $0 == .title } }
        func used() -> CGFloat {
            shown.reduce(0) { sum, l in
                switch l {
                case .title: return sum + textLine * CGFloat(titleLines)
                case .approve: return sum + approveLine
                default: return sum + textLine
                }
            }
        }
        for l in dropOrder where used() > room {
            guard shown.contains(l) else { continue }
            if l == .title {
                while titleLines > 0 && used() > room { titleLines -= 1 }
                if titleLines == 0 { shown.removeAll { $0 == .title } }
            } else {
                shown.removeAll { $0 == l }
            }
        }
        let base = used()
        var summaryLines = 0
        if size >= .xxl, !c.summary.isEmpty {
            summaryLines = min(wrapLines(c.summary, width: w), max(0, Int((room - base) / textLine)))
            if summaryLines > 0 { shown.append(.summary) }
        }
        // Display order: the Line order, which is the order of the cases above (title first).
        let order = Line.allCases
        shown.sort { order.firstIndex(of: $0)! < order.firstIndex(of: $1)! }
        let text = base + textLine * CGFloat(summaryLines)
        return Fit(lines: shown, titleLines: titleLines, summaryLines: summaryLines, showCount: showCount,
                   height: (topPad + keyLine + text + barBlock(hasCount: showCount)) * z)
    }
}
