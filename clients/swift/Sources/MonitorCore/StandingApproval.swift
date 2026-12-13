// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// How long an "Always allow" lasts: the menu's choices, 4 hours by default (#2497).
public enum StandingDuration: CaseIterable, Equatable, Sendable {
    case hour1, hours4, hours8, hours24, week1, untilOff

    public static let `default` = StandingDuration.hours4

    /// Whole hours for the daemon's `{"hours": N}`; nil is "until turned off" (`{"hours": null}`).
    public var hours: Int? {
        switch self {
        case .hour1: return 1
        case .hours4: return 4
        case .hours8: return 8
        case .hours24: return 24
        case .week1: return 168
        case .untilOff: return nil
        }
    }

    public var label: String {
        switch self {
        case .hour1: return "1 hour"
        case .hours4: return "4 hours"
        case .hours8: return "8 hours"
        case .hours24: return "24 hours"
        case .week1: return "1 week"
        case .untilOff: return "until I turn it off"
        }
    }

    /// The request body the daemon reads.
    public var body: String { "{\"hours\":\(hours.map(String.init) ?? "null")}" }
}

/// One project's standing approval as the daemon reports it (`GET /self`, `standing_approvals`).
public struct StandingApproval: Equatable, Sendable {
    public var project: String
    public var by: String
    /// Milliseconds since the epoch.
    public var at: UInt64
    /// Nil: until turned off.
    public var expiresAt: UInt64?

    public init(project: String, by: String, at: UInt64, expiresAt: UInt64?) {
        self.project = project
        self.by = by
        self.at = at
        self.expiresAt = expiresAt
    }

    init?(object o: [String: Any], project fallback: String? = nil) {
        guard o["on"] as? Bool != false else { return nil }
        guard let p = (o["project"] as? String) ?? fallback else { return nil }
        project = p
        by = o["by"] as? String ?? "?"
        at = (o["at"] as? NSNumber)?.uint64Value ?? 0
        expiresAt = (o["expires_at"] as? NSNumber)?.uint64Value
    }

    /// "2h 10m left", "until turned off", or "ending now"; `nowMs` is the daemon's clock.
    public func remaining(nowMs: UInt64) -> String {
        guard let e = expiresAt else { return "until turned off" }
        guard e > nowMs else { return "ending now" }
        let mins = Int((e - nowMs + 59_999) / 60_000)
        let (d, h, m) = (mins / 1440, (mins % 1440) / 60, mins % 60)
        if d > 0 { return h > 0 ? "\(d)d \(h)h left" : "\(d)d left" }
        if h > 0 { return m > 0 ? "\(h)h \(m)m left" : "\(h)h left" }
        return "\(m)m left"
    }

    /// "Standing approval on: mason, 2h 10m left".
    public func notice(nowMs: UInt64) -> String {
        "Standing approval on: \(project), \(remaining(nowMs: nowMs))"
    }

    /// Parse `GET /self`.
    static func list(json: String) -> [StandingApproval] {
        guard let d = json.data(using: .utf8),
              let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any],
              let a = o["standing_approvals"] as? [[String: Any]] else { return [] }
        return a.compactMap { StandingApproval(object: $0) }.sorted { $0.project < $1.project }
    }
}

/// Whether a waiting change can be covered by a standing approval: only a protected-only change
/// the daemon could read. The hold's own lines say which it is.
public enum StandingRules {
    public static let weakeningReason = "a change that weakens a check always needs approval of that exact diff"
    public static let unreadableReason = "a change that could not be read always needs approval of that exact diff"

    /// Nil when the wait is coverable, else the sentence the card shows.
    public static func whyNot(_ a: Mason_V1_Approval) -> String? {
        guard a.kind == "hold" else { return "only a change to MASON's own rules can be covered" }
        if a.diffHash == "unreadable" || a.lines.contains(where: { $0.contains("could not be read") }) {
            return unreadableReason
        }
        // Protected lines read "touches <file> (<why>)"; a weakening finding reads "<kind> at <file> (<detail>)".
        let weakens = a.lines.contains { l in
            !l.hasPrefix("touches ") && l.contains(" at ") && l.contains(" (")
        }
        return weakens ? weakeningReason : nil
    }

    public static func coverable(_ a: Mason_V1_Approval) -> Bool { whyNot(a) == nil }
}

/// The owner pressed Always allow and has not confirmed yet.
public struct StandingAsk: Equatable, Sendable {
    public let project: String
    public let duration: StandingDuration

    public init(project: String, duration: StandingDuration) {
        self.project = project
        self.duration = duration
    }

    /// The end time as "Tue 14:30", in `zone`; nil for no end.
    public func until(nowMs: UInt64, zone: TimeZone = .current) -> String? {
        guard let h = duration.hours else { return nil }
        let f = DateFormatter()
        f.locale = Locale(identifier: "en_US_POSIX")
        f.timeZone = zone
        f.dateFormat = "EEE HH:mm"
        return f.string(from: Date(timeIntervalSince1970: Double(nowMs) / 1000 + Double(h) * 3600))
    }

    /// The confirmation's text; nothing is granted until it is confirmed.
    public func confirmText(nowMs: UInt64, zone: TimeZone = .current) -> String {
        let tail = "Changes that weaken a check will still ask. You can turn this off at any time in Settings > Approvals."
        if let u = until(nowMs: nowMs, zone: zone) {
            return "Stop asking about changes to MASON's own rules in \(project) for \(duration.label)? Protected-only changes will land without asking until \(u). \(tail)"
        }
        return "Stop asking about changes to MASON's own rules in \(project) \(duration.label)? Protected-only changes will land without asking until you turn it off. \(tail)"
    }
}

extension MonitorModel {
    /// The grant in force for a project, if the daemon last said so.
    public func standingApproval(_ project: String) -> StandingApproval? {
        standingApprovals.first { $0.project == project }
    }

    /// Ask the daemon which projects have one (on Settings, and every little while).
    public func refreshStandingApprovals() {
        raw("GET", "/self", id: "standing-list")
    }

    /// The owner's device may offer the button, the Settings row and Turn off.
    public var canGrantStanding: Bool { canAct }

    /// Always allow was pressed: ask first, send nothing.
    public func askStandingApproval(_ project: String, duration: StandingDuration = .default) {
        standingAsk = StandingAsk(project: project, duration: duration)
    }

    public func cancelStandingApproval() { standingAsk = nil }

    /// "Always allow" in the confirmation.
    public func confirmStandingApproval() {
        guard let a = standingAsk else { return }
        standingAsk = nil
        setStandingApproval(a.project, hours: a.duration.hours)
    }

    /// `POST /projects/<p>/standing-approval` with `{"hours": N}` or `{"hours": null}`.
    public func setStandingApproval(_ project: String, hours: Int?) {
        standingNotice = nil
        raw("POST", Self.standingPath(project), json: "{\"hours\":\(hours.map(String.init) ?? "null")}", id: "standing-set")
    }

    /// Turn it off: no confirmation.
    public func clearStandingApproval(_ project: String) {
        standingNotice = nil
        raw("DELETE", Self.standingPath(project), id: "standing-clear")
    }

    static func standingPath(_ project: String) -> String {
        let p = project.addingPercentEncoding(withAllowedCharacters: .urlPathAllowed) ?? project
        return "/projects/\(p)/standing-approval"
    }

    func handleStanding(_ r: Mason_V1_CommandResult) {
        if !r.ok { standingNotice = r.error; return }
        if r.id == "standing-list" {
            standingApprovals = StandingApproval.list(json: r.json)
        } else {
            refreshStandingApprovals()
        }
    }
}
