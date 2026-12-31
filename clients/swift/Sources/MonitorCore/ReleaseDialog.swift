// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The daemon's verdict on a typed version (`GET /releases/version?check=`).
public struct VersionVerdict: Equatable, Sendable {
    public var ok: Bool
    public var rule: String
    public var message: String

    public init(ok: Bool, rule: String = "", message: String = "") {
        self.ok = ok; self.rule = rule; self.message = message
    }

    /// The `check` object of the answer; nil when the answer has none.
    public static func parse(json: String) -> VersionVerdict? {
        guard let o = ReleaseJSON.object(json), let c = o["check"] as? [String: Any], let ok = c["ok"] as? Bool else { return nil }
        return VersionVerdict(ok: ok, rule: c["rule"] as? String ?? "", message: c["message"] as? String ?? "")
    }
}

/// The landed and in-flight lists of one train (`GET /releases/accounting`).
public struct ReleaseAccounting: Equatable, Sendable {
    public var sincePublic: [UInt64] = []
    public var sincePublicCount = 0
    public var sinceBuild: [UInt64] = []
    public var sinceBuildCount = 0
    public var inFlight: [UInt64] = []

    public init() {}

    public static func parse(json: String, train: String) -> ReleaseAccounting? {
        guard let o = ReleaseJSON.object(json), let ts = o["trains"] as? [[String: Any]] else { return nil }
        guard let t = ts.first(where: { ($0["train"] as? String) == train }) ?? (ts.count == 1 ? ts[0] : nil) else { return nil }
        func ids(_ v: Any?) -> [UInt64] { (v as? [Any] ?? []).compactMap { ($0 as? NSNumber)?.uint64Value } }
        func count(_ v: Any?) -> Int { ((v as? [String: Any])?["count"] as? NSNumber)?.intValue ?? 0 }
        var a = ReleaseAccounting()
        a.sincePublic = ids((t["since_public"] as? [String: Any])?["tasks"])
        a.sincePublicCount = count(t["since_public"])
        a.sinceBuild = ids((t["since_build"] as? [String: Any])?["tasks"])
        a.sinceBuildCount = count(t["since_build"])
        a.inFlight = ids(t["in_flight"])
        return a
    }
}

enum ReleaseJSON {
    static func object(_ json: String) -> [String: Any]? {
        (try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [String: Any]
    }
}

/// What the Release now dialog holds while it is open.
public struct ReleaseDialogState: Equatable, Sendable {
    public var project: String
    public var train: String
    /// The Version field, as typed.
    public var version: String
    /// The build number, read-only.
    public var build: UInt64
    /// The verdict, for `verdictFor` only; a verdict for older text is never kept.
    public var verdict: VersionVerdict?
    public var verdictFor: String?
    public var accounting: ReleaseAccounting?
    public var counts: Mason_V1_ReleaseCounts
    /// The empty-build confirmation is showing.
    public var confirmEmpty = false
    /// The dry run's report, once it came back.
    public var report: String?
    /// The daemon's refusal of the last start.
    public var error: String?
    public var busy = false
    /// The build was started; the dialog closes.
    public var started = false

    public init(project: String, train: Mason_V1_TrainReleases) {
        self.project = project
        self.train = train.name
        self.version = train.next.defaultVersion
        self.build = train.next.build
        self.counts = train.counts
    }
}

/// The pure rules of the Release now dialog (#1701). The daemon decides what a version may be;
/// nothing here re-derives its rules. The Compose core has the same rules in `ReleaseDialog.kt`.
public enum ReleaseDialog {
    /// What the button does.
    public static func sentence(destinations: [String]) -> String {
        let d = destinations.isEmpty ? "the configured destinations" : destinations.joined(separator: ", ")
        return "This makes a private build: \(d) and a draft on GitHub. Making it public stays with you, on GitHub."
    }

    /// The red line under the Version field: the daemon's own message; nil while the text is fine
    /// or no answer for exactly this text has come yet.
    public static func refusalLine(_ s: ReleaseDialogState) -> String? {
        guard let v = s.verdict, s.verdictFor == s.version, !v.ok else { return nil }
        return v.message.isEmpty ? "The daemon refuses this version." : v.message
    }

    /// Build is on for the owner when the version is non-empty and the daemon did not refuse it.
    public static func canBuild(_ s: ReleaseDialogState, canAct: Bool) -> Bool {
        canAct && !s.busy && !s.version.trimmingCharacters(in: .whitespaces).isEmpty && refusalLine(s) == nil
    }

    /// Why the controls are off for a viewer; nil for the owner.
    public static func disabledReason(canAct: Bool) -> String? {
        canAct ? nil : "Only the owner on a connected monitor can make a build."
    }

    /// Nothing has landed since the last build: the build needs a second click.
    public static func isEmptyBuild(_ s: ReleaseDialogState) -> Bool {
        (s.accounting?.sinceBuildCount ?? Int(s.counts.sinceBuild)) == 0
    }

    public static let emptyConfirm = "Nothing has landed since the last build. Build anyway?"

    /// "Landed since the last build (2): #5, #6", or "Nothing landed since the last build".
    public static func landedLine(_ title: String, ids: [UInt64], count: Int) -> String {
        if count == 0 { return "Nothing landed since \(title)" }
        let list = ids.isEmpty ? "" : ": " + ids.map { "#\($0)" }.joined(separator: ", ")
        return "Landed since \(title) (\(count))\(list)"
    }

    /// The in-flight tasks that miss this build and the count waiting on a person; nil when neither.
    public static func missLine(_ s: ReleaseDialogState) -> String? {
        let ids = s.accounting?.inFlight ?? []
        let n = s.accounting != nil ? ids.count : Int(s.counts.inFlight)
        var parts: [String] = []
        if n > 0 {
            let names = ids.isEmpty ? "" : " (" + ids.map { "#\($0)" }.joined(separator: ", ") + ")"
            parts.append("\(n) in-flight task\(n == 1 ? "" : "s")\(names) will miss this build")
        }
        if s.counts.waiting > 0 { parts.append("\(s.counts.waiting) waiting on a person") }
        return parts.isEmpty ? nil : parts.joined(separator: "; ")
    }

    /// The dry run's report, from `CommandResult.json` (the keys the CLI's `format_start` reads).
    public static func dryRunReport(json: String) -> String {
        guard let o = ReleaseJSON.object(json) else { return "The dry run gave no report." }
        func str(_ v: Any?) -> String { v as? String ?? "" }
        var lines = ["Dry run: \(str(o["train"])) \(str(o["version"])) (build \((o["build"] as? NSNumber)?.stringValue ?? "?")), tag \(str(o["tag"]))"]
        for g in o["gates"] as? [[String: Any]] ?? [] {
            lines.append((g["ok"] as? Bool) == true ? "ok: \(str(g["gate"]))" : "REFUSED \(str(g["gate"])): \(str(g["reason"]))")
        }
        for w in o["would_run"] as? [Any] ?? [] { lines.append("would run: \(w)") }
        for m in o["missing"] as? [Any] ?? [] { lines.append("missing: \(m)") }
        if !str(o["note"]).isEmpty { lines.append(str(o["note"])) }
        return lines.joined(separator: "\n")
    }

    /// The path of the version check for `text`.
    public static func checkPath(project: String, train: String, text: String) -> String {
        func enc(_ s: String) -> String { s.addingPercentEncoding(withAllowedCharacters: .alphanumerics) ?? s }
        return "/releases/version?project=\(enc(project))&train=\(enc(train))&check=\(enc(text))"
    }

    public static func checkId(_ text: String) -> String { "release-check:\(text)" }
    public static let startId = "release-start"
    public static let dryRunId = "release-dry-run"
    public static let accountingId = "release-accounting"
}

extension MonitorModel {
    /// Open the dialog for a train of the selected project.
    public func openReleaseDialog(train: Mason_V1_TrainReleases) {
        guard !project.isEmpty else { return }
        releaseDialog = ReleaseDialogState(project: project, train: train)
        guard canAct else { return }
        raw("GET", "/releases/accounting?project=\(project)&train=\(train.name)", id: ReleaseDialog.accountingId)
        checkReleaseVersion()
    }

    public func closeReleaseDialog() { releaseDialog = nil }

    /// The Version field changed; the view asks for the verdict after its debounce.
    public func setReleaseVersion(_ text: String) {
        guard releaseDialog != nil else { return }
        releaseDialog?.version = text
        releaseDialog?.confirmEmpty = false
        releaseDialog?.error = nil
    }

    public func checkReleaseVersion() {
        guard canAct, let d = releaseDialog, !d.version.isEmpty else { return }
        raw("GET", ReleaseDialog.checkPath(project: d.project, train: d.train, text: d.version), id: ReleaseDialog.checkId(d.version))
    }

    private func releaseStart(_ d: ReleaseDialogState, dryRun: Bool, allowEmpty: Bool) {
        var c = Mason_V1_Command()
        c.id = dryRun ? ReleaseDialog.dryRunId : ReleaseDialog.startId
        c.release = .with {
            $0.action = "start"; $0.project = d.project; $0.train = d.train; $0.version = d.version
            $0.dryRun = dryRun; $0.allowEmpty = allowEmpty
        }
        releaseDialog?.busy = true
        releaseDialog?.error = nil
        send(c)
    }

    /// Build: an empty build asks first; the second press sends `allow_empty`.
    public func buildRelease() {
        guard canAct, let d = releaseDialog, ReleaseDialog.canBuild(d, canAct: canAct) else { return }
        if ReleaseDialog.isEmptyBuild(d) && !d.confirmEmpty {
            releaseDialog?.confirmEmpty = true
            return
        }
        releaseStart(d, dryRun: false, allowEmpty: d.confirmEmpty)
    }

    /// Dry run: the report only; never a real start.
    public func dryRunRelease() {
        guard canAct, let d = releaseDialog, ReleaseDialog.canBuild(d, canAct: canAct) else { return }
        releaseStart(d, dryRun: true, allowEmpty: ReleaseDialog.isEmptyBuild(d))
    }

    func handleReleases(_ r: Mason_V1_CommandResult) {
        if r.id.hasPrefix("release-check:") {
            let text = String(r.id.dropFirst("release-check:".count))
            // An answer for older text is dropped.
            guard releaseDialog?.version == text else { return }
            releaseDialog?.verdict = r.ok ? VersionVerdict.parse(json: r.json) : VersionVerdict(ok: false, message: r.error)
            releaseDialog?.verdictFor = text
        } else if r.id == Releases.nightCommandId {
            releaseNightAnswer = Releases.nightAnswer(ok: r.ok, json: r.json, error: r.error)
        } else if r.id == ReleaseDialog.accountingId {
            if r.ok, let t = releaseDialog?.train { releaseDialog?.accounting = ReleaseAccounting.parse(json: r.json, train: t) }
        } else if r.id == ReleaseDialog.startId {
            releaseDialog?.busy = false
            if r.ok { releaseDialog?.started = true; releaseDialog = nil } else { releaseDialog?.error = r.error }
        } else if r.id == ReleaseDialog.dryRunId {
            releaseDialog?.busy = false
            if r.ok { releaseDialog?.report = ReleaseDialog.dryRunReport(json: r.json) } else { releaseDialog?.error = r.error }
        }
        handleReleasePlans(r)
    }
}
