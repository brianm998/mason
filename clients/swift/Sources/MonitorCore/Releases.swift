// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The pure rules of the Releases block and page (#1691): what each line says, whether the gear and
/// Release now are enabled, and what the gear opens. The daemon computes the numbers (`ReleasesView`);
/// nothing here re-derives a pipeline rule. The Compose core has the same rules in `Releases.kt`.
public enum Releases {
    /// A status dot in the sidebar row.
    public enum Dot: String, Sendable { case idle, running, failed, unconfigured }

    /// The trains to draw: the view's own, or one stand-in train carrying the project's setup state
    /// when the view has none (an unconfigured project).
    public static func trains(_ v: Mason_V1_ReleasesView) -> [Mason_V1_TrainReleases] {
        if !v.trains.isEmpty { return v.trains }
        if v.setup == .setupConfigured || v.setup == .setupUnspecified { return [] }
        return [.with { $0.name = v.project; $0.setup = v.setup; $0.problem = v.problem }]
    }

    /// "1.0.0 (b1)".
    public static func buildText(_ r: Mason_V1_ReleaseRef) -> String { "\(r.version) (b\(r.build))" }

    /// The train's label: the project alone when it has one train, "project/train" otherwise.
    public static func label(project: String, train: Mason_V1_TrainReleases, trainCount: Int) -> String {
        trainCount > 1 ? "\(project)/\(train.name)" : project
    }

    /// "public 0.4.2 (b17)", or "no public release".
    public static func publicText(_ t: Mason_V1_TrainReleases) -> String {
        t.hasLastPublic ? "public \(buildText(t.lastPublic))" : "no public release"
    }

    /// "2 drafts", "1 draft", or nil when there are none.
    public static func draftsText(_ t: Mason_V1_TrainReleases) -> String? {
        let n = t.drafts.count
        return n == 0 ? nil : "\(n) draft\(n == 1 ? "" : "s")"
    }

    /// The count parts, zero ones left out.
    public static func countParts(_ c: Mason_V1_ReleaseCounts) -> [String] {
        var out: [String] = []
        if c.sincePublic > 0 { out.append("\(c.sincePublic) new since public") }
        if c.sinceBuild > 0 { out.append("\(c.sinceBuild) since last build") }
        if c.inFlight > 0 { out.append("\(c.inFlight) in flight") }
        if c.waiting > 0 { out.append("\(c.waiting) waiting on you") }
        return out
    }

    /// "building 1.1.0 (b3): build 14 of 22 steps" while a build runs; nil otherwise. The view has
    /// steps, not minutes (decision 1857).
    public static func buildingLine(_ t: Mason_V1_TrainReleases) -> String? {
        guard t.phase == "running" else { return nil }
        var s = "building \(t.next.defaultVersion) (b\(t.next.build))"
        if t.plan.total > 0 { s += ": build \(t.plan.done) of \(t.plan.total) steps" }
        return s
    }

    /// One sidebar row's text: the project, the last public build, the drafts, the counts; or the
    /// building line while a build runs.
    public static func sidebarLine(project: String, train: Mason_V1_TrainReleases, trainCount: Int = 1) -> String {
        let name = label(project: project, train: train, trainCount: trainCount)
        switch train.setup {
        case .setupNone: return "\(name) · not set up"
        case .setupSettingUp: return "\(name) · setting up"
        default: break
        }
        if let b = buildingLine(train) { return "\(name) · \(b)" }
        var parts = [name, publicText(train)]
        if let d = draftsText(train) { parts.append(d) }
        parts.append(contentsOf: countParts(train.counts))
        return parts.joined(separator: " · ")
    }

    public static func statusDot(_ t: Mason_V1_TrainReleases) -> Dot {
        if t.setup != .setupConfigured { return .unconfigured }
        switch t.phase {
        case "running": return .running
        case "failed": return .failed
        default: return .idle
        }
    }

    /// The gear: enabled only on a configured project. #1703 and #1692 fill what it opens for the
    /// other states; until then those are disabled.
    public static func gear(_ setup: Mason_V1_SetupState) -> (enabled: Bool, label: String) {
        switch setup {
        case .setupConfigured: return (true, "Release settings")
        case .setupSettingUp: return (false, "Setting up")
        default: return (false, "Not set up")
        }
    }

    /// Release now: on only when the daemon says so, else its reason.
    public static func releaseNow(_ t: Mason_V1_TrainReleases) -> (enabled: Bool, reason: String) {
        (t.releaseNow.enabled, t.releaseNow.enabled ? "" : t.releaseNow.reason)
    }

    /// "1.1.0 (b3)" for the next build, empty when the view has none.
    public static func nextText(_ t: Mason_V1_TrainReleases) -> String {
        t.next.defaultVersion.isEmpty ? "" : "next \(t.next.defaultVersion) (b\(t.next.build))"
    }

    /// The count kinds on the page, in order: id suffix, title, number.
    public static func countKinds(_ c: Mason_V1_ReleaseCounts) -> [(kind: String, title: String, n: UInt32)] {
        [("since-public", "landed since public", c.sincePublic), ("since-build", "landed since last build", c.sinceBuild),
         ("in-flight", "in flight", c.inFlight), ("waiting", "waiting on you", c.waiting)]
    }

    /// The accessibility ids.
    public static func sidebarId(_ project: String) -> String { "sidebar:releases:\(project)" }
    public static func countsId(_ kind: String, _ project: String) -> String { "releases:counts:\(kind):\(project)" }
    public static func gearId(_ project: String) -> String { "releases-gear:\(project)" }
    public static func cardId(_ project: String) -> String { "releases-card:\(project)" }
}

extension MonitorModel {
    /// The one hook behind every gear. A configured project opens the Pipeline editor; #1703 and
    /// #1692 replace this for the other states. Returns whether anything opened.
    @discardableResult
    public func openReleaseSetup(_ setup: Mason_V1_SetupState) -> Bool {
        guard Releases.gear(setup).enabled else { return false }
        go(.pipeline)
        return true
    }

    /// A sidebar row's tap: select its project and show the Releases page.
    public func openReleases(project p: String) {
        if project != p { project = p }
        go(.releases)
    }
}
