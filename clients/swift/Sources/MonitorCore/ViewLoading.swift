// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// Task #4213: a view that a change of project empties, and that the pages wait for.
public enum AwaitedView: String, CaseIterable, Hashable, Sendable {
    case sidebar, home, landing, landed, timeline, releases, downloads
    case taskGraph = "task_graph"

    /// The name the loading line uses; the sidebar holds the tasks.
    public var title: String {
        switch self {
        case .sidebar: return "Tasks"
        case .home: return "Home"
        case .landing: return "Landing"
        case .landed: return "Landed"
        case .timeline: return "Timeline"
        case .releases: return "Releases"
        case .downloads: return "Downloads"
        case .taskGraph: return "Task graph"
        }
    }

    init?(_ kind: Mason_V1_ViewKind) {
        switch kind {
        case .sidebar: self = .sidebar
        case .home: self = .home
        case .landing: self = .landing
        case .landed: self = .landed
        case .timeline: self = .timeline
        case .releases: self = .releases
        case .downloads: self = .downloads
        case .taskGraph: self = .taskGraph
        default: return nil
        }
    }
}

/// How long a view has been missing, in the steps the screen shows.
public enum ViewLoadState: Equatable, Sendable {
    /// Under 1 s: draw nothing, so a quick answer does not flash.
    case hidden
    /// From 1 s: the spinner.
    case loading
    /// From 10 s, while connected: also the elapsed time and that masond is slow.
    case slow
}

extension MonitorModel {
    public static let loadingAfter: TimeInterval = 1
    public static let slowAfter: TimeInterval = 10

    private func isMissing(_ v: AwaitedView) -> Bool {
        switch v {
        case .sidebar: return sidebar == nil && heldSidebar == nil
        case .home: return home == nil
        case .landing: return landing == nil
        case .landed: return landed == nil
        case .timeline: return timeline == nil
        case .releases: return releases == nil
        case .downloads: return downloads == nil
        case .taskGraph: return taskGraph == nil
        }
    }

    /// Note which of the subscribed views are not held, and since when. A view already awaited
    /// keeps its time; one no longer asked for is forgotten.
    func noteAwaited(_ kinds: [Mason_V1_ViewKind]? = nil) {
        let at = now()
        var next: [AwaitedView: Date] = [:]
        for kind in kinds ?? MonitorConnection.subscribe(for: self).views {
            if let v = AwaitedView(kind), isMissing(v) { next[v] = awaitedSince[v] ?? at }
        }
        if next != awaitedSince { awaitedSince = next }
    }

    /// Forget the views that have arrived.
    func noteArrived() {
        for v in Array(awaitedSince.keys) where !isMissing(v) { awaitedSince[v] = nil }
    }

    /// Nil when the view is held or was not asked for. Disconnected, it is never `slow`: the
    /// connection banner already says why.
    public func loadState(_ v: AwaitedView) -> ViewLoadState? {
        guard let since = awaitedSince[v], isMissing(v) else { return nil }
        let waited = now().timeIntervalSince(since)
        if waited < Self.loadingAfter { return .hidden }
        return waited < Self.slowAfter || !connected ? .loading : .slow
    }

    /// "Loading Landing for disk_free…"
    public func loadingText(_ v: AwaitedView, name: String? = nil) -> String {
        "Loading \(name ?? v.title) for \(project.isEmpty ? "all projects" : project)…"
    }

    /// The second line of a slow view, nil before that.
    public func slowText(_ v: AwaitedView) -> String? {
        guard loadState(v) == .slow, let since = awaitedSince[v] else { return nil }
        return "\(Format.duration(ms: UInt64(now().timeIntervalSince(since) * 1000))), masond is slow to answer"
    }
}
