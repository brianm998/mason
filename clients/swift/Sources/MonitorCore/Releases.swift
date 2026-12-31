// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The pure rules of the Releases block and page (#1691): what each line says, whether the gear and
/// Release now are enabled, and what the gear opens. The daemon computes the numbers (`ReleasesView`);
/// nothing here re-derives a pipeline rule. The Compose core has the same rules in `Releases.kt`.
public enum Releases {
    /// A status dot in the sidebar row.
    public enum Dot: String, Sendable { case idle, running, failed, unconfirmed, unconfigured }

    /// The trains to draw: the view's own, or one stand-in train carrying the project's setup state
    /// when the view has none (an unconfigured project).
    public static func trains(_ v: Mason_V1_ReleasesView) -> [Mason_V1_TrainReleases] {
        // A project with a GitHub repo and no (finished) release setup still shows its downloads (#2483).
        if !v.trains.isEmpty {
            guard v.hasDownloads else { return v.trains }
            return v.trains.map { t in
                guard t.setup != .setupConfigured, !t.hasDownloads else { return t }
                var t = t
                t.downloads = v.downloads
                return t
            }
        }
        if v.setup == .setupConfigured || v.setup == .setupUnspecified { return [] }
        return [.with {
            $0.name = v.project; $0.setup = v.setup; $0.problem = v.problem
            if v.hasDownloads { $0.downloads = v.downloads }
        }]
    }

    /// One project's view per entry: with no project selected the daemon's per-project entries
    /// (`projects`); a selected project gets its own single view (which has no entries), and an
    /// entry named `selected` narrows a full view to it.
    public static func projectViews(_ v: Mason_V1_ReleasesView?, selected: String) -> [Mason_V1_ReleasesView] {
        guard let v else { return [] }
        let all = v.projects.isEmpty ? [v] : v.projects
        return selected.isEmpty ? all : all.filter { $0.project == selected }
    }

    /// The cards of the page: one per train of every project whose setup is configured.
    public static func cards(_ views: [Mason_V1_ReleasesView]) -> [(project: String, train: Mason_V1_TrainReleases)] {
        views.flatMap { v in trains(v).filter { $0.setup == .setupConfigured }.map { (v.project, $0) } }
    }

    /// The final "Not set up" card's entries: each project with no release train (none, or being set up).
    public static func unconfigured(_ views: [Mason_V1_ReleasesView]) -> [(project: String, train: Mason_V1_TrainReleases)] {
        views.compactMap { v in
            let ts = trains(v)
            guard !ts.isEmpty, !ts.contains(where: { $0.setup == .setupConfigured }) else { return nil }
            return (v.project, ts[0])
        }
    }

    /// The sidebar block's rows: every configured train of every project, or all trains of the
    /// selected project (an unconfigured one shows its "not set up" line).
    public static func sidebarRows(_ v: Mason_V1_ReleasesView?, selected: String) -> [(project: String, train: Mason_V1_TrainReleases, count: Int)] {
        projectViews(v, selected: selected).flatMap { pv -> [(project: String, train: Mason_V1_TrainReleases, count: Int)] in
            let ts = trains(pv).filter { selected.isEmpty ? $0.setup == .setupConfigured : true }
            return ts.map { (pv.project, $0, ts.count) }
        }
    }

    // The Tonight card (task 4299): the daemon decides every value; these only word and name them.
    public static let tonightCardId = "releases-tonight"
    public static let tonightAnswerId = "releases-tonight:answer"
    /// The command id of First tonight, Skip tonight and Undo, whose answer the card shows.
    public static let nightCommandId = "release-night"
    /// `what`: `first`, `skip` or `clear`.
    public static func nightButtonId(_ what: String, _ project: String) -> String { "releases-tonight:\(what):\(project)" }
    public static func nightRowId(_ r: Mason_V1_ReleaseNightRow) -> String { "releases-tonight:row:\(r.project)/\(r.train)" }

    /// "1. star · 3 tickets · waiting".
    public static func nightRowText(_ r: Mason_V1_ReleaseNightRow) -> String {
        let tickets = r.tickets == 1 ? "1 ticket" : "\(r.tickets) tickets"
        let asked = r.request == "first" ? " · asked first" : ""
        return "\(r.position). \(r.name) · \(tickets) · \(r.state)\(asked)"
    }

    /// What to show of the daemon's answer to a request: its notes, or why it refused.
    public static func nightAnswer(ok: Bool, json: String, error: String) -> String {
        guard ok else { return error }
        let object = (try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [String: Any]
        return (object?["notes"] as? [String] ?? []).joined(separator: "\n")
    }

    public static let unconfiguredCardId = "releases-unconfigured"
    public static func setupButtonId(_ project: String) -> String { "releases-setup-button:\(project)" }
    public static let unconfiguredTitle = "Not set up"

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
        // An open failure shows while a newer build runs (#3758).
        if t.hasFailure { return isWarning(t.failure) ? .unconfirmed : .failed }
        switch t.phase {
        case "running": return .running
        case "failed": return .failed
        default: return .idle
        }
    }

    /// An unconfirmed build is drawn in the warning colour, a failed one in the error colour.
    public static func isWarning(_ f: Mason_V1_ReleaseFailure) -> Bool { f.outcome == "unconfirmed" }

    /// What the failed build shipped. Only a destination job that succeeded is called uploaded.
    public static func shippedText(_ f: Mason_V1_ReleaseFailure) -> String {
        let parts = [("Uploaded", f.uploaded), ("Not uploaded", f.notUploaded), ("Not known", f.notKnown)]
            .filter { !$0.1.isEmpty }
            .map { "\($0.0): \($0.1.joined(separator: ", "))." }
        if !parts.isEmpty { return parts.joined(separator: " ") }
        return f.outcome == "failed-before-upload" ? "Nothing was uploaded." : "What was uploaded is not known."
    }

    public static func failureId(_ project: String) -> String { "releases:failure:\(project)" }

    /// The gear: on a configured project it opens the Pipeline editor, on one with no releases it
    /// asks whether to start the setup chat (#1692). While a setup is under way the card's Open chat
    /// button is the way in, so the gear is off. #1703 fills the configured state's settings.
    public static func gear(_ setup: Mason_V1_SetupState) -> (enabled: Bool, label: String) {
        switch setup {
        case .setupConfigured: return (true, "Release settings")
        case .setupSettingUp: return (false, "Setting up")
        case .setupUnspecified: return (false, "Loading")
        default: return (true, "Set up releases")
        }
    }

    /// The status line of a card that is not configured.
    public static func statusText(_ setup: Mason_V1_SetupState) -> String {
        switch setup {
        case .setupSettingUp: return "Setting up"
        case .setupUnspecified: return "Loading…"
        default: return "Not set up"
        }
    }

    /// What the confirmation asks (#1692).
    public static func confirmSetupText(_ project: String) -> String {
        "This will start an LLM session to help set up releases for \(project). Continue?"
    }

    /// The setup steps of a card being set up, each with its state (`pending`, `doing` or `done`),
    /// from the line the daemon puts in `outlook`: "inventory: done · decisions: doing · ...".
    public static func setupProgress(_ t: Mason_V1_TrainReleases) -> [(step: String, state: String)] {
        guard t.setup == .setupSettingUp else { return [] }
        return t.outlook.components(separatedBy: " · ").compactMap { part in
            let kv = part.components(separatedBy: ": ")
            return kv.count == 2 ? (kv[0], kv[1]) : nil
        }
    }

    /// The open release-setup session of `project`, from the header's active sessions.
    public static func setupSession(_ sessions: [Mason_V1_ActiveSession], project: String) -> UInt64? {
        sessions.first { $0.kind == "release-setup" && $0.label == "Release setup: \(project)" }?.id
    }

    public static func setupOpenId(_ project: String) -> String { "releases-setup-open:\(project)" }
    public static func setupProgressId(_ project: String) -> String { "releases-setup-progress:\(project)" }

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
    /// The one hook behind every gear. A configured project opens the release settings sheet; one with no
    /// releases asks first (`releaseSetupAsk`; #1692). Returns
    /// whether anything opened.
    @discardableResult
    public func openReleaseSetup(_ setup: Mason_V1_SetupState, project p: String) -> Bool {
        guard Releases.gear(setup).enabled else { return false }
        if setup == .setupConfigured {
            if !p.isEmpty, project != p { project = p }
            releaseTriggerDiff = nil
            releaseTriggerNotice = nil
            releaseSettingsOpen = true
        } else {
            guard !p.isEmpty else { return false }
            releaseSetupAsk = p
        }
        return true
    }

    /// The "Set up release" button of a project with no release train: ask for that project.
    @discardableResult
    public func openReleaseSetup(project p: String) -> Bool { openReleaseSetup(.setupNone, project: p) }

    /// The answer to the confirmation: Yes starts the setup session, No does nothing.
    public func confirmReleaseSetup(_ yes: Bool) {
        guard let p = releaseSetupAsk else { return }
        releaseSetupAsk = nil
        guard yes else { return }
        var c = Mason_V1_Command()
        c.release = .with { $0.action = "setup-start"; $0.project = p }
        send(c)
    }

    /// First tonight (`first`), Skip tonight (`skip`) or Undo (`clear`) on a row of the Tonight card.
    public func askTonight(_ what: String, project p: String) {
        guard canAct else { return }
        releaseNightAnswer = nil
        var c = Mason_V1_Command()
        c.id = Releases.nightCommandId
        c.release = .with { $0.action = "night-\(what)"; $0.projects = [p] }
        send(c)
    }

    /// The card's Open chat button: the project's setup session, when the header lists one.
    @discardableResult
    public func openReleaseSetupChat(project p: String) -> Bool {
        guard let id = Releases.setupSession(header?.activeSessions ?? [], project: p) else { return false }
        openOwnerSession(id)
        return true
    }

    /// The sheet's link: close it and open the Pipeline editor on its Release tab.
    public func openReleaseTab() {
        releaseSettingsOpen = false
        editorTabRequest = "Release"
        go(.pipeline)
    }

    /// Ask what a trigger change would write, without writing it.
    public func previewReleaseTriggers(_ t: ReleaseSettings.Triggers) {
        raw("POST", SettingsPayload.settingsPath(project: editorProject), json: ReleaseSettings.body(t, preview: true), id: "release-trigger-preview")
    }

    /// Write a trigger change the owner has seen the preview of.
    public func saveReleaseTriggers(_ t: ReleaseSettings.Triggers) {
        raw("POST", SettingsPayload.settingsPath(project: editorProject), json: ReleaseSettings.body(t, preview: false), id: "release-trigger-save")
    }

    /// A sidebar row's tap: select its project and show the Releases page.
    public func openReleases(project p: String) {
        if project != p { project = p }
        go(.releases)
    }
}

/// The "when" half of the release settings: registration keys of a `kind = "release"` schedule.
/// The daemon catalogues them (`schedule.<name>.train`, `at`, `when_drained`, `settle`,
/// `min_gap`); a change is previewed, then confirmed, and makes no commit.
public enum ReleaseSettings {
    public struct Triggers: Equatable, Sendable {
        public var train = ""
        /// "02:30", or empty for no nightly build.
        public var at = ""
        public var whenDrained = false
        /// A duration like "10m"; empty leaves the default.
        public var settle = ""
        public var minGap = ""
        public init(train: String = "", at: String = "", whenDrained: Bool = false, settle: String = "", minGap: String = "") {
            self.train = train; self.at = at; self.whenDrained = whenDrained; self.settle = settle; self.minGap = minGap
        }
    }

    /// The schedule row's name for a train.
    public static func rowName(_ train: String) -> String { "release-\(train.isEmpty ? "main" : train)" }

    /// The body of `POST /projects/<p>/settings` for `t`: the row is made (`kind`) and each trigger
    /// set, or unset when empty. `preview` writes nothing; otherwise `confirm` is sent.
    public static func body(_ t: Triggers, preview: Bool) -> String {
        let n = "schedule.\(rowName(t.train))"
        var set: [String: Any] = [
            "\(n).kind": "release",
            "\(n).when_drained": t.whenDrained,
            "\(n).at": t.at.isEmpty ? NSNull() : t.at,
            "\(n).settle": t.settle.isEmpty ? NSNull() : t.settle,
            "\(n).min_gap": t.minGap.isEmpty ? NSNull() : t.minGap,
        ]
        set["\(n).train"] = t.train.isEmpty ? NSNull() : t.train
        let o: [String: Any] = preview ? ["set": set, "preview": true] : ["set": set, "confirm": true]
        guard let d = try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys]), let s = String(data: d, encoding: .utf8) else { return "{}" }
        return s
    }

    /// The diff of a preview answer.
    public static func diff(json: String) -> String? {
        guard let d = json.data(using: .utf8), let v = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return nil }
        return v["diff"] as? String
    }

    /// A schedule needs a nightly time or the on-drain trigger, so Save is off without either.
    public static func canSave(_ t: Triggers) -> Bool { !t.at.isEmpty || t.whenDrained }
}
