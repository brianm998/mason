// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The pure rules of the release build page (#1702): which buttons are safe, what the failure box
/// says, how a step line reads, how the history groups, and the commands the buttons send. The
/// daemon decides the outcome and the next safe action in words (`ReleaseErrors.next_action`);
/// nothing here re-derives a pipeline rule. The Compose core has the same rules in `ReleaseBuild.kt`.
/// There is no Publish action: publishing a draft is the owner's step on GitHub (decision 1880).
public enum ReleaseBuild {
    /// A button the page may offer.
    public enum Action: String, Sendable, CaseIterable {
        case rerunFailedJobs = "rerun-failed-jobs", retry, watch, clearFailed = "clear-failed"

        public var label: String {
            switch self {
            case .rerunFailedJobs: return "Re-run failed jobs"
            case .retry: return "Retry"
            case .watch: return "Watch"
            case .clearFailed: return "Clear failed"
            }
        }

        /// The daemon's release command for it (#1698). Re-run failed jobs is the retry command:
        /// after an upload the tag and draft stay, so retry re-runs the failed jobs.
        public var command: String {
            switch self {
            case .rerunFailedJobs, .retry: return "retry"
            case .watch: return "watch"
            case .clearFailed: return "clear-failed"
            }
        }
    }

    /// The buttons that are safe for this outcome and visibility, in order. Empty while the build
    /// runs, for a ready draft, a public build and a cancelled one.
    public static func buttons(outcome: String, visibility: String) -> [Action] {
        switch outcome {
        case "failed-before-upload": return [.retry]
        case "failed-after-upload":
            // The kept draft is what Re-run failed jobs works on and Clear failed deletes.
            return visibility == "discarded" ? [.watch] : [.rerunFailedJobs, .watch, .clearFailed]
        case "unconfirmed": return [.watch]
        default: return []
        }
    }

    public static func buttons(_ v: Mason_V1_ReleaseView) -> [Action] { buttons(outcome: v.outcome, visibility: v.visibility) }

    /// A build that has not ended: no outcome yet.
    public static func isRunning(_ v: Mason_V1_ReleaseView) -> Bool { v.found && v.outcome.isEmpty }

    /// "Build 2 of 1.1.0 (v1.1.0-2)".
    public static func headline(_ v: Mason_V1_ReleaseView) -> String {
        "\(v.project) \(v.version) (b\(v.build))" + (v.tag.isEmpty ? "" : " · \(v.tag)")
    }

    /// "1.2s", "45s", "3m 05s".
    public static func duration(ms: UInt64) -> String {
        if ms < 1000 { return "\(ms) ms" }
        if ms < 10_000 { return String(format: "%.1fs", Double(ms) / 1000) }
        let s = ms / 1000
        if s < 60 { return "\(s)s" }
        return "\(s / 60)m " + String(format: "%02d", Int(s % 60)) + "s"
    }

    /// "build: failed, 10s of typical 8s": "of typical X" only when the daemon has a typical time.
    public static func stepLine(_ s: Mason_V1_ReleaseStepView) -> String {
        var t = "\(s.name): \(s.state)"
        if s.state != "skipped" || s.elapsedMs > 0 { t += ", \(duration(ms: s.elapsedMs))" }
        if s.typicalMs > 0 { t += " of typical \(duration(ms: s.typicalMs))" }
        if !s.reason.isEmpty { t += " (\(s.reason))" }
        return t
    }

    /// The step the build failed at, when one did.
    public static func failedStep(_ v: Mason_V1_ReleaseView) -> Mason_V1_ReleaseStepView? {
        v.steps.first { $0.state == "failed" }
    }

    /// The most log lines the failure box shows.
    public static let failureLines = 40

    public static func lastLines(_ v: Mason_V1_ReleaseView) -> [String] { Array(v.logTail.suffix(failureLines)) }

    /// The failure box: nil unless the build ended with something to say. The text is the daemon's
    /// next action, verbatim.
    public static func failure(_ v: Mason_V1_ReleaseView) -> (step: String, lines: [String], messages: [String], nextAction: String)? {
        guard !v.outcome.isEmpty, !v.errors.nextAction.isEmpty else { return nil }
        return (failedStep(v)?.name ?? "", lastLines(v), v.errors.messages, v.errors.nextAction)
    }

    /// The draft line: the link's label, or why there is none.
    public static let draftLabel = "Open on GitHub to publish"
    public static let draftMissing = "The draft's link is not in the view yet."

    public static func draftLink(_ v: Mason_V1_ReleaseView) -> URL? {
        v.draftURL.isEmpty ? nil : URL(string: v.draftURL)
    }

    /// "draft", "public", "superseded", "discarded" or "failed".
    public static func visibilityText(_ v: Mason_V1_ReleaseView) -> String { v.visibility.isEmpty ? "unknown" : v.visibility }

    /// One build in the history list.
    public struct HistoryBuild: Equatable, Sendable { public let text: String; public let isPublic: Bool; public let id: UInt64 }
    public struct HistoryGroup: Equatable, Sendable { public let version: String; public let builds: [HistoryBuild] }

    /// The train's builds grouped by version, the public build marked. Superseded drafts cannot be
    /// greyed yet: the view's builds carry no visibility (decision 1880).
    public static func history(_ v: Mason_V1_ReleaseView) -> [HistoryGroup] {
        v.history.map { row in
            HistoryGroup(version: row.version, builds: row.builds.map { b in
                let pub = row.publicBuild != 0 && b.build == row.publicBuild
                return HistoryBuild(text: "b\(b.build)" + (pub ? " (public)" : ""), isPublic: pub, id: b.id)
            })
        }
    }

    /// The step's run links.
    public static func runText(_ r: Mason_V1_ReleaseRunView) -> String {
        "\(r.step): \(r.provider) run \(r.runID)"
    }

    /// The note on CI jobs, which the view does not carry.
    public static let jobsMissing = "The jobs of each run are not in the view yet."

    // MARK: commands

    /// The command a button sends.
    public static func command(_ a: Action, _ v: Mason_V1_ReleaseView) -> Mason_V1_Command {
        .with { $0.release = .with {
            $0.action = a.command
            $0.project = v.project
            $0.train = v.train
            $0.id = String(v.id)
        } }
    }

    /// Notes: Edit sends the text in `answer`.
    public static func notesEdit(_ v: Mason_V1_ReleaseView, text: String) -> Mason_V1_Command {
        .with { $0.release = .with { $0.action = "notes-edit"; $0.project = v.project; $0.train = v.train; $0.id = String(v.id); $0.answer = text } }
    }

    /// Notes: Regenerate; `force` (after the owner confirmed replacing edits) is `plan_action = "force"`.
    public static func notesRegenerate(_ v: Mason_V1_ReleaseView, force: Bool) -> Mason_V1_Command {
        .with { $0.release = .with {
            $0.action = "notes-regenerate"; $0.project = v.project; $0.train = v.train; $0.id = String(v.id)
            if force { $0.planAction = "force" }
        } }
    }

    /// Regenerating over edited notes needs the owner's confirmation first.
    public static func regenerateNeedsConfirm(_ v: Mason_V1_ReleaseView) -> Bool { v.notesEdited }

    // MARK: cleanup of superseded drafts (#1696)

    public static let cleanupPath = "/releases/cleanup"
    public static let listId = "release-cleanup-list"
    public static let runId = "release-cleanup-run"

    /// The body of the cleanup call: the list (no `confirm`) first, then `confirm: true` once the
    /// owner has seen the list.
    public static func cleanupBody(project: String, train: String, confirm: Bool) -> String {
        var o: [String: Any] = ["project": project, "train": train]
        if confirm { o["confirm"] = true }
        let d = (try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys])) ?? Data()
        return String(data: d, encoding: .utf8) ?? "{}"
    }

    /// "b3 v1.1.0-3 (train scratch)" for each draft the list call would delete.
    public static func cleanupDrafts(json: String) -> [String] {
        guard let d = json.data(using: .utf8), let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any],
              let rows = o["would_delete"] as? [[String: Any]] else { return [] }
        return rows.map { r in
            let tag = r["tag"] as? String ?? ""
            let b = (r["build"] as? NSNumber)?.intValue ?? 0
            return "b\(b) \(tag)"
        }
    }

    // MARK: downloads (D7)

    /// What the Downloads block of the page shows.
    public enum DownloadsState: Equatable, Sendable {
        /// No block: no GitHub repo, a failed build, or nothing known.
        case hidden
        /// A draft: only the owner's own fetches count, so no counts are shown.
        case notPublic
        /// Counts shown; greyed for a superseded or discarded build.
        case shown(greyed: Bool)
    }

    public static let notPublicText = "Not public yet"

    public static func downloadsState(visibility: String, hasDownloads: Bool) -> DownloadsState {
        guard hasDownloads else { return .hidden }
        switch visibility {
        case "draft": return .notPublic
        case "public": return .shown(greyed: false)
        case "superseded", "discarded": return .shown(greyed: true)
        default: return .hidden
        }
    }

    public static func downloadsState(_ v: Mason_V1_ReleaseView) -> DownloadsState {
        downloadsState(visibility: v.visibility, hasDownloads: v.hasDownloads)
    }

    /// "146 downloads", "1 download", "no downloads yet".
    public static func downloadsLine(_ d: Mason_V1_BuildDownloads) -> String {
        switch d.total {
        case 0: return "no downloads yet"
        case 1: return "1 download"
        default: return "\(d.total) downloads"
        }
    }

    /// "app.pkg · macos · 106".
    public static func assetLine(_ a: Mason_V1_DownloadAsset) -> String { "\(a.name) · \(a.platform) · \(a.total)" }

    /// The Day / Week / Month bars: no platform split, a build has none per period.
    public static func downloadBars(_ d: Mason_V1_BuildDownloads) -> [DownloadsRules.Bar] {
        let rows: [(String, UInt64)] = [("Day", d.dayTotal), ("Week", d.weekTotal), ("Month", d.monthTotal)]
        let top = Double(rows.map(\.1).max() ?? 0)
        return rows.map { name, n in
            DownloadsRules.Bar(start: name, macos: 0, windows: 0, linux: 0, other: 0, total: top > 0 ? Double(n) / top : 0,
                               tip: "\(name): \(n) \(n == 1 ? "download" : "downloads")")
        }
    }

    public static func downloadsLinkText(_ v: Mason_V1_ReleaseView) -> String { "Downloads for \(v.project)" }

    public static func id(_ name: String) -> String { "release-build:\(name)" }
}

extension ReleaseBuild {
    /// The daemon's answer to Re-run failed jobs or Retry, and the build that was pressed: the
    /// reply's note (rerun, or the new build and why), or why it was refused. Nil for any other result.
    public static func retryReply(_ r: Mason_V1_CommandResult) -> (build: UInt64, text: String)? {
        let prefix = "act:release_retry:"
        guard r.id.hasPrefix(prefix),
              let last = r.id.dropFirst(prefix.count).split(separator: "/").last,
              let n = last.split(separator: ":").first, let build = UInt64(n) else { return nil }
        if !r.ok { return (build, r.error) }
        let o = (try? JSONSerialization.jsonObject(with: Data(r.json.utf8))) as? [String: Any]
        return (build, o?["note"] as? String ?? "")
    }
}

extension MonitorModel {
    /// Press a button of the release page.
    public func pressRelease(_ a: ReleaseBuild.Action, _ v: Mason_V1_ReleaseView) {
        if a.command == "retry" { releaseRetryReplies[v.id] = nil }
        send(ReleaseBuild.command(a, v))
    }

    /// Delete superseded drafts, step one: ask the daemon what it would delete. Owner only.
    public func listSupersededDrafts(_ v: Mason_V1_ReleaseView) {
        guard canAct else { return }
        raw("POST", ReleaseBuild.cleanupPath, json: ReleaseBuild.cleanupBody(project: v.project, train: v.train, confirm: false), id: ReleaseBuild.listId)
    }

    /// Step two, after the owner saw the list and confirmed.
    public func deleteSupersededDrafts(_ v: Mason_V1_ReleaseView) {
        guard canAct else { return }
        raw("POST", ReleaseBuild.cleanupPath, json: ReleaseBuild.cleanupBody(project: v.project, train: v.train, confirm: true), id: ReleaseBuild.runId)
    }
}

extension MonitorModel {
    func handleReleaseRetry(result r: Mason_V1_CommandResult) {
        if let reply = ReleaseBuild.retryReply(r) { releaseRetryReplies[reply.build] = reply.text }
    }

    func handleReleaseCleanup(result r: Mason_V1_CommandResult) {
        switch r.id {
        case ReleaseBuild.listId:
            if r.ok {
                let l = ReleaseBuild.cleanupDrafts(json: r.json)
                releaseCleanupList = l
                releaseCleanupResult = l.isEmpty ? "No superseded drafts to delete." : nil
            } else {
                releaseCleanupList = nil
                releaseCleanupResult = r.error
            }
        case ReleaseBuild.runId:
            releaseCleanupList = nil
            releaseCleanupResult = r.ok ? "Deleted the superseded drafts." : r.error
        default: break
        }
    }
}
