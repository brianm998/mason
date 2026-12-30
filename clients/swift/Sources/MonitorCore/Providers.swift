// SPDX-License-Identifier: GPL-3.0-or-later

#if canImport(CoreGraphics)
import CoreGraphics
#endif
import Foundation
import MasonProtocol

/// One answer to "can this account take a session": the daemon's `availability` word.
public enum ProviderAvailability: String, Equatable, Sendable {
    case accepting, full, waiting, paused, notLoggedIn = "not_logged_in", down, unknown
}

/// One card of the Providers screen, as plain values made from a `ProviderStatus`, so the
/// states can be tested without a view.
public struct ProviderCard: Equatable, Sendable, Identifiable {
    public var id: String { name }
    public var name: String
    /// "claude · opus" (the adapter, and the model when one is set).
    public var adapterModel: String
    /// free, subscription, subscription with overage, credits, paid.
    public var priceCategory: String
    /// "strong, 60 tok/s (as given)"; the measured figures are in `measured`.
    public var tierSpeed: String
    /// "mean 4 min per step, 12.0k tokens per step, 3 of 5 landed (7 days)", or "".
    public var measured: String
    public var availability: ProviderAvailability
    public var availabilityText: String
    /// New work is held back for pacing (the daemon's `paced`): not drawn as plain accepting.
    public var paced: Bool
    /// The daemon's sentence on the sessions that moved off this account, or "".
    public var movedText: String
    public var costsExtra: Bool
    public var sessions: String
    public var paused: Bool
    public var priority: Int?
    /// One line per task on the account now (task 2180): running ones, then those waiting at its gate.
    public var serving: [ProviderServingLine]
    /// The account's heading: providers.toml's `label`, else the name (task 2186).
    public var label: String
    /// The card level the clients all colour the same way (task 2186); "" from an older daemon.
    public var level: ProviderLevel
    public var levelText: String
    /// The account's usage, drawn on the card without a fold (task 2190).
    public var usage: ProviderUsage
    /// A model that runs on the owner's own machines (`location` "local"): no subscription windows.
    public var local: Bool

    /// `now` is epoch ms (the daemon's clock), for how long each serving task has been on it.
    public init(_ p: Mason_V1_ProviderStatus, timeZone: TimeZone = .current, now: UInt64 = UInt64(Date().timeIntervalSince1970 * 1000)) {
        name = p.name
        let adapter = p.adapterName.isEmpty ? p.adapter : p.adapterName
        adapterModel = p.model.isEmpty ? adapter : "\(adapter) · \(p.model)"
        priceCategory = Self.category(billing: p.billing, overage: p.overage)
        var t = p.tier.isEmpty ? "tier not set" : p.tier
        t += p.speedTps > 0 ? String(format: ", %.0f tok/s (as given)", p.speedTps) : ", speed not given"
        tierSpeed = t
        measured = p.hasMeasured ? Self.measuredText(p.measured) : ""
        let a = ProviderAvailability(rawValue: p.availability) ?? .unknown
        availability = a
        availabilityText = Self.describe(a, p, timeZone: timeZone)
        paced = p.paced
        movedText = p.movedText
        costsExtra = p.costsExtraNow
        sessions = "\(p.sessionsUsed) of \(p.sessionsLimit) sessions"
        paused = a == .paused
        priority = p.hasPriority_p ? Int(p.priority) : nil
        serving = p.serving.map { ProviderServingLine($0, now: now) }
        label = p.label.isEmpty ? p.name : p.label
        level = ProviderLevel(rawValue: p.level) ?? .unknown
        levelText = p.levelText
        usage = ProviderUsage(p, timeZone: timeZone, now: now / 1000)
        local = p.location == "local"
    }

    public static func category(billing: String, overage: String) -> String {
        switch billing {
        case "free": return "free"
        case "subscription": return overage == "allow" ? "subscription with overage" : "subscription"
        case "credits": return "credits"
        case "api": return "paid"
        default: return billing
        }
    }

    static func describe(_ a: ProviderAvailability, _ p: Mason_V1_ProviderStatus, timeZone: TimeZone) -> String {
        let why = p.availabilityReason.isEmpty ? "" : " (\(p.availabilityReason))"
        switch a {
        // Pacing, or why it is set aside: the daemon's words.
        case .accepting: return p.pacingText.isEmpty ? "can take a session now" : p.pacingText
        case .full: return "all sessions in use" + why
        case .waiting:
            if p.hasAvailableUntil_p {
                var f = Date.FormatStyle(date: .abbreviated, time: .shortened, timeZone: timeZone)
                f.locale = Locale(identifier: "en_US_POSIX")
                let d = Date(timeIntervalSince1970: Double(p.availableUntilMs) / 1000)
                return "waiting until \(d.formatted(f))" + why
            }
            return "waiting, end time unknown" + why
        case .paused: return "paused" + why
        case .notLoggedIn: return "not logged in" + why
        case .down: return "down" + why
        case .unknown: return p.status.isEmpty ? "status unknown" : p.status
        }
    }

    static func count(_ n: UInt64) -> String {
        if n < 1000 { return String(n) }
        if n < 1_000_000 { return String(format: "%.1fk", Double(n) / 1e3) }
        return String(format: "%.1fM", Double(n) / 1e6)
    }

    static func measuredText(_ m: Mason_V1_ProviderMeasured) -> String {
        if m.steps == 0 { return "nothing measured yet (\(m.days) days)" }
        var parts: [String] = []
        if m.hasMeanDuration_p { parts.append("mean \(Format.duration(ms: m.meanDurationMs)) per step") }
        if m.hasTokensPerStep_p { parts.append("\(Self.count(m.tokensPerStep)) tokens per step") }
        parts.append("\(m.landed) of \(m.tasks) tasks landed")
        return parts.joined(separator: ", ") + " (\(m.days) days)"
    }
}

/// One task an account is serving, as its card lists it: "#12 develop · mason · sonnet · 6 min";
/// a task admitted but not yet past the account's gate ends "· waiting at the gate" and is muted.
public struct ProviderServingLine: Equatable, Sendable, Identifiable {
    public var id: UInt64 { task }
    public var task: UInt64
    public var text: String
    public var waiting: Bool

    public init(_ t: Mason_V1_ProviderTask, now: UInt64) {
        task = t.task
        waiting = t.waiting
        var parts = ["#\(t.task)\(t.step.isEmpty ? "" : " \(t.step)")"]
        if !t.project.isEmpty { parts.append(t.project) }
        if !t.model.isEmpty { parts.append(t.model) }
        if t.sinceMs > 0 { parts.append(Format.duration(ms: now > t.sinceMs ? now - t.sinceMs : 0)) }
        if t.waiting { parts.append("waiting at the gate") }
        text = parts.joined(separator: " · ")
    }
}

/// A task that waits at an account's limit, as the Providers screen lists it.
public struct ProviderWaitRow: Equatable, Sendable, Identifiable {
    public var id: UInt64 { task }
    public var task: UInt64
    public var title: String
    public var account: String
    /// The daemon's own sentence: "waiting for claude limit, expected about ... (in 2 h)".
    public var text: String
    /// The account the daemon would start the task on now (`TaskRow.move_offered`); "" when it offers no move.
    public var offered = ""
    /// Why the daemon offers none (`TaskRow.move_refusal`).
    public var refusal = ""

    /// The Move button is enabled only when the daemon names an account.
    public var canMove: Bool { !offered.isEmpty }
    /// The button's label: "Move to codex", else the plain words (the button is then disabled).
    public var moveLabel: String { canMove ? "Move to \(offered)" : "Move to another provider" }
}

public enum ProviderCards {
    /// The cards in the owner's priority order (those with no priority last, in the daemon's order).
    public static func ordered(_ ps: [Mason_V1_ProviderStatus], timeZone: TimeZone = .current,
                               now: UInt64 = UInt64(Date().timeIntervalSince1970 * 1000)) -> [ProviderCard] {
        let cards = ps.map { ProviderCard($0, timeZone: timeZone, now: now) }
        let indexed = Array(cards.enumerated())
        return indexed.sorted { a, b in
            switch (a.element.priority, b.element.priority) {
            case let (x?, y?): return x != y ? x < y : a.offset < b.offset
            case (_?, nil): return true
            case (nil, _?): return false
            case (nil, nil): return a.offset < b.offset
            }
        }.map { $0.element }
    }

    /// The names after dragging the card at `from` to the place `to` (an index in the list after the move).
    public static func move(_ names: [String], from: Int, to: Int) -> [String] {
        guard names.indices.contains(from), to >= 0, to < names.count, from != to else { return names }
        var out = names
        out.insert(out.remove(at: from), at: to)
        return out
    }

    /// Whether some account can take a session now, so "Move to another provider" has a place to go.
    public static func anyAccepting(_ cards: [ProviderCard], except: String? = nil) -> Bool {
        cards.contains { $0.availability == .accepting && $0.name != except }
    }

    /// The tasks waiting at a provider limit, from their `why_waiting` sentence.
    public static func waits(_ rows: [Mason_V1_TaskRow]) -> [ProviderWaitRow] {
        rows.compactMap { r in
            let w = r.whyWaiting
            guard w.hasPrefix("waiting for "), let end = w.range(of: " limit") else { return nil }
            let account = String(w[w.index(w.startIndex, offsetBy: "waiting for ".count)..<end.lowerBound])
            return ProviderWaitRow(task: r.id, title: r.title, account: account, text: w,
                                   offered: r.moveOffered, refusal: r.moveRefusal)
        }
    }

    /// The account a task row shows (task 2180): its `account`, only when it has one and the
    /// daemon knows more than one account; with a single account the row stays as it was.
    public static func accountLabel(_ r: Mason_V1_TaskRow, accounts: Int) -> String? {
        r.account.isEmpty || accounts < 2 ? nil : r.account
    }


    /// "Preferred provider" for the first card, then "2nd", "3rd", "4th", "11th"... for `index` 0, 1, 2...
    public static func rankLabel(_ index: Int, routing: String = "") -> String {
        if routing == "balanced" { return rankLabel(index) + " (order only breaks ties)" }
        if index <= 0 { return "Preferred provider" }
        let n = index + 1
        let tens = n % 100
        let suffix: String
        if (11...13).contains(tens) { suffix = "th" } else {
            switch n % 10 {
            case 1: suffix = "st"
            case 2: suffix = "nd"
            case 3: suffix = "rd"
            default: suffix = "th"
            }
        }
        return "\(n)\(suffix)"
    }

    /// The status label shown at the drop position while a card is dragged from place `from` to
    /// place `to` (indexes, 0 first): nil when it would not move.
    public static func dragLabel(from: Int, to: Int) -> String? {
        if from == to || from < 0 || to < 0 { return nil }
        if to == 0 { return "Top priority" }
        return to < from ? "Increase priority" : "Reduce priority"
    }

    /// The place a card dragged from `from` would land (task 2259), found by testing `point`
    /// against the cards' frames in 2-D. `frames` are the card slots in display order, in one
    /// coordinate space with `point`. A point inside a slot lands there; a point in a gap or past the
    /// last card (still within the cards' bounds) lands on the nearest slot; a point outside all the
    /// cards' bounds, or no frames at all, leaves the card where it was (`from`).
    public static func dropIndex(frames: [CGRect], point: CGPoint, from: Int) -> Int {
        guard let first = frames.first else { return from }
        let bounds = frames.dropFirst().reduce(first) { $0.union($1) }
        guard point.x >= bounds.minX, point.x <= bounds.maxX, point.y >= bounds.minY, point.y <= bounds.maxY else { return from }
        var best = from
        var bestDistance = CGFloat.infinity
        for (i, f) in frames.enumerated() {
            let dx = max(f.minX - point.x, 0, point.x - f.maxX)
            let dy = max(f.minY - point.y, 0, point.y - f.maxY)
            let d = dx * dx + dy * dy
            if d < bestDistance { bestDistance = d; best = i }
        }
        return best
    }

    /// The drop strip above slot `index` while a card is dragged from `from` to `to` (task 2259):
    /// green with no text above the dragged card's own slot while it has not moved, green with the
    /// `dragLabel` above the landing slot once it has, plain everywhere else.
    public static func stripState(index: Int, from: Int, to: Int) -> (highlighted: Bool, text: String?) {
        if to == from { return (index == from, nil) }
        return index == to ? (true, dragLabel(from: from, to: to)) : (false, nil)
    }

    /// The policy as the header names it: "Fiscal restraint" or "Speed". `spending` is the name
    /// a daemon from before task 2187 uses for fiscal restraint.
    public static func policyName(_ p: String) -> String {
        p == "speed" ? "Speed" : "Fiscal restraint"
    }

    public static func policyHelp(_ p: String) -> String {
        p == "speed" ? speedHelp : fiscalRestraintHelp
    }

    public static let fiscalRestraintHelp =
        "MASON never starts a session that costs extra money: pay-per-use (api) accounts, a subscription past its plan limit with overage allowed, or a credits account past its prepaid amount. Tasks wait for a free account instead."
    public static let speedHelp =
        "When work is waiting MASON uses every account, including ones that bill per use or past plan limits. Depending on how your accounts are set up, this can add charges with those LLM providers."
    public static let policyRoutingHelp =
        "The policy works together with the routing mode (Routing, beside the policy): the mode says which account is preferred and when new tasks move to others; the policy decides whether a session that costs extra may start at all. Every routing mode respects fiscal restraint."

    /// The routing modes in the picker's order: wire name and display name.
    public static let routingModes: [(id: String, name: String)] = [
        ("preferred-always", "Preferred always"), ("preferred-normally", "Preferred normally"),
        ("preferred", "Preferred"), ("balanced", "Fully balanced"),
    ]

    public static func routingName(_ m: String) -> String {
        routingModes.first { $0.id == m }?.name ?? m
    }

    public static func routingHelp(_ m: String) -> String {
        let all = "Every mode respects fiscal restraint: no session that costs extra is started under it."
        switch m {
        case "preferred-always":
            return "Use the preferred provider until it would cost extra (fiscal restraint) or always (speed); you are alerted if it bills extra while another provider is free.\n\n" + all
        case "preferred-normally":
            return "Use the preferred provider; once it nears its limit (critical_at, 95% by default) move a growing share of new tasks to other providers that are not near theirs, up to all of them when the preferred one would cost money or is unavailable.\n\n" + all
        case "preferred":
            return "The same, but starting earlier, at warn_at (80% by default, when its card turns yellow).\n\n" + all
        case "balanced":
            return "Spread each provider's use evenly over its window, so its capacity lasts until the limit resets (it compares use with the reset time): the provider furthest behind its schedule takes the next task.\n\n" + all
        default:
            return all
        }
    }

    /// The body of `POST /llm/routing`.
    public static func routingBody(_ m: String) -> String {
        guard let d = try? JSONSerialization.data(withJSONObject: ["routing": m]) else { return "{}" }
        return String(data: d, encoding: .utf8) ?? "{}"
    }

    /// The policy the switch turns to: `speed` <-> `fiscal-restraint`. A daemon from before task
    /// 2187 says `spending`, the old name of fiscal restraint.
    public static func otherPolicy(_ p: String) -> String {
        switch p {
        case "speed": return "fiscal-restraint"
        case "fiscal-restraint", "fiscal_restraint", "spending": return "speed"
        default: return "speed"
        }
    }
}

/// What `GET /providers/adapters` says of one adapter.
public struct AdapterInfo: Equatable, Sendable {
    public var name: String
    public var install: String
    public var login: String
    public var loginNote: String
    public var billing: [String]
    public var envFile: String

    public init(name: String, install: String, login: String, loginNote: String, billing: [String], envFile: String) {
        self.name = name; self.install = install; self.login = login; self.loginNote = loginNote
        self.billing = billing; self.envFile = envFile
    }

    public static func list(json: String) -> [AdapterInfo] {
        guard let o = (try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [String: Any] else { return [] }
        return (o["adapters"] as? [[String: Any]] ?? []).map {
            AdapterInfo(
                name: $0["name"] as? String ?? "", install: $0["install"] as? String ?? "",
                login: $0["login"] as? String ?? "", loginNote: $0["login_note"] as? String ?? "",
                billing: $0["billing"] as? [String] ?? [], envFile: $0["env_file"] as? String ?? "")
        }
    }
}

/// The result of a provider's smoke test.
public struct ProviderTestResult: Equatable, Sendable {
    public var state: String
    public var lines: [String]
    public var running: Bool { state == "running" }

    public init?(json: String) {
        guard let o = (try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [String: Any] else { return nil }
        let t = (o["test"] as? [String: Any]) ?? o
        guard let s = t["state"] as? String else { return nil }
        state = s
        lines = t["lines"] as? [String] ?? []
    }
}

/// The + dialog's state: the choices, the body for `POST /providers`, and what the daemon said.
public struct AddProviderForm: Equatable, Sendable {
    public var adapters: [AdapterInfo] = []
    public var name = ""
    public var adapter = ""
    public var billing = ""
    public var model = ""
    public var envFile = ""
    public var monthlyBudget = ""
    public var monthlyCredit = ""
    /// True once the daemon has taken the account (Test needs it to exist).
    public var added = false
    public var busy = false
    public var refusal: String?
    public var test: ProviderTestResult?

    public init() {}

    public var chosen: AdapterInfo? { adapters.first { $0.name == adapter } }
    public var billingChoices: [String] { chosen?.billing ?? [] }
    public var canSubmit: Bool {
        !busy && !name.trimmingCharacters(in: .whitespaces).isEmpty && chosen != nil && billingChoices.contains(billing)
    }

    /// Pick an adapter: its first billing kind and its env file are the starting answers.
    public mutating func choose(adapter a: String) {
        adapter = a
        billing = chosen?.billing.first ?? ""
        envFile = chosen?.envFile ?? ""
    }

    public func body() -> String {
        var m: [String: Any] = ["name": name.trimmingCharacters(in: .whitespaces), "adapter": adapter, "billing": billing]
        if !model.isEmpty { m["model"] = model }
        if !envFile.isEmpty { m["env_file"] = envFile }
        if billing == "api", let b = Double(monthlyBudget) { m["monthly_budget_usd"] = b }
        if billing == "credits", let c = Double(monthlyCredit) { m["monthly_credit_usd"] = c }
        let d = (try? JSONSerialization.data(withJSONObject: m, options: [.sortedKeys])) ?? Data("{}".utf8)
        return String(data: d, encoding: .utf8) ?? "{}"
    }
}


/// One limit window on a card: a bar with the percent used and left, the reset and the run-out.
public struct ProviderWindowLine: Equatable, Sendable, Identifiable {
    public var id: String
    public var label: String
    /// 0...100 when the provider reported one; nil draws no bar.
    public var percent: Double?
    /// "82% used · 18% left", or "no percentage reported" / "not reported yet".
    public var text: String
    /// "resets in 2 h 14 m, at 09:00", or "".
    public var reset: String
    public var runsOut: String
    public var blocked: Bool
    /// The window's zone (task 2296), the tone of its run-out line.
    public var tone: ProviderTone
    /// Task 2989: a reading from before the latest snapshot; drawn muted with `age`.
    public var lastKnown: Bool = false
    /// "last reading 2 h 0 m ago" for a last-known window, else "".
    public var age: String = ""

    public static func tone(zone: String) -> ProviderTone {
        switch zone {
        case "ok": return .ok
        case "low": return .caution
        case "blocked": return .error
        default: return .neutral
        }
    }
}

/// What a card says of an account's usage (task 2190), from plain `ProviderStatus` fields.
public struct ProviderUsage: Equatable, Sendable {
    public var windows: [ProviderWindowLine]
    /// "tokens this window: 1.2M", or "".
    public var tokensWindow: String
    public var tokensWeek: String
    /// Credits accounts: "$12.40 left this cycle, resets Dec 15".
    public var credit: String
    /// Api accounts with a budget: "$30.00 of the budget left this month".
    public var budget: String
    /// "as of 12 min ago", or "nothing reported yet".
    public var age: String

    /// The time in seconds since the epoch is shared by all of this account's reset rows.
    public init(_ p: Mason_V1_ProviderStatus, timeZone: TimeZone = .current,
                now: UInt64 = UInt64(Date().timeIntervalSince1970)) {
        windows = p.windows.map { w in
            let pct: Double? = w.reported && w.hasPercent_p ? min(max(w.percent, 0), 100) : nil
            let text: String
            if !w.reported { text = "not reported yet" } else if let v = pct {
                text = "\(Int(v.rounded()))% used · \(100 - Int(v.rounded()))% left"
            } else if w.lastKnown && !w.resetsText.isEmpty { text = w.resetsText
            } else { text = "no percentage reported" }
            return ProviderWindowLine(
                id: w.id, label: w.label, percent: pct, text: text,
                reset: w.reported ? Self.resetText(w, now: now, timeZone: timeZone) ?? "" : "",
                runsOut: w.runsOutText, blocked: w.state == "blocked",
                tone: ProviderWindowLine.tone(zone: w.zone),
                lastKnown: w.lastKnown, age: w.lastKnown ? w.age : "")
        }
        tokensWindow = Self.tokens(p.tokensWindow, "this window")
        tokensWeek = Self.tokens(p.tokensWeek, "this week")
        credit = ""
        budget = ""
        if p.hasSpend {
            let s = p.spend
            if s.hasCreditLeft_p {
                credit = String(format: "$%.2f left this cycle", s.creditLeftUsd)
                if s.cycleResetsAt > 0 {
                    var f = Date.FormatStyle(date: .abbreviated, time: .omitted, timeZone: timeZone)
                    f.locale = Locale(identifier: "en_US_POSIX")
                    credit += ", resets " + Date(timeIntervalSince1970: Double(s.cycleResetsAt)).formatted(f)
                }
            }
            if s.hasBudgetLeft_p { budget = String(format: "$%.2f of the budget left this month", s.budgetLeftUsd) }
        }
        age = p.hasSnapshot_p ? p.age : "nothing reported yet"
    }

    /// The reset clock in the device zone. Older snapshots may only carry the daemon's words.
    public static func resetText(_ window: Mason_V1_UsageWindow,
                                 now: UInt64 = UInt64(Date().timeIntervalSince1970),
                                 timeZone: TimeZone = .current) -> String? {
        guard window.hasReset_p else { return nil }
        let reset = window.resetsAt
        guard reset > 0 else { return window.resetsText }
        guard reset > now else { return "reset time has passed" }

        let resetDate = Date(timeIntervalSince1970: Double(reset))
        let nowDate = Date(timeIntervalSince1970: Double(now))
        let formatter = Format.localDateFormatter(timeZone: timeZone)
        formatter.dateFormat = formatter.calendar.isDate(resetDate, inSameDayAs: nowDate) ? "HH:mm" : "EEE HH:mm"
        return "resets in \(resetSpan(reset - now)), at \(formatter.string(from: resetDate))"
    }

    /// Match the daemon and Compose wording for the two largest useful units.
    private static func resetSpan(_ seconds: UInt64) -> String {
        let days = seconds / 86_400
        let hours = seconds / 3_600 % 24
        let minutes = seconds / 60 % 60
        if days > 0 { return "\(days) d \(hours) h" }
        if hours > 0 { return "\(hours) h \(minutes) m" }
        if minutes > 0 { return "\(minutes) min" }
        return "under a minute"
    }

    /// Input plus output over the models (the projects when no model split), "" when none reported.
    static func tokens(_ t: Mason_V1_UsageTokens, _ when: String) -> String {
        let lines = t.byModel.isEmpty ? t.byProject : t.byModel
        var total: UInt64 = 0
        var any = false
        for l in lines {
            if l.hasInput_p { total += l.input; any = true }
            if l.hasOutput_p { total += l.output; any = true }
        }
        return any ? "tokens \(when): \(ProviderCard.count(total))" : ""
    }
}
