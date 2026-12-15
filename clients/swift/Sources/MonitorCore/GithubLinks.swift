// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// One clickable GitHub address with the words it shows.
public struct GithubLink: Equatable, Sendable {
    public var title: String
    public var url: URL
    /// "run", "job", "actions", "runners", "pull_request", ...
    public var kind: String
    public init(title: String, url: URL, kind: String = "") { self.title = title; self.url = url; self.kind = kind }
}

/// The GitHub links of a landing batch, a suite, a task card and an active agent. Pure: no daemon
/// field is required, so an older daemon (none of the new fields) gives today's display.
public enum GithubLinks {
    /// The address, only if it is http or https.
    public static func web(_ s: String) -> URL? {
        guard !s.isEmpty, let u = URL(string: s), ["http", "https"].contains(u.scheme?.lowercased() ?? "") else { return nil }
        return u
    }

    /// The BatchCi link's words by `url_kind`; an older daemon sends no kind, then "CI run".
    public static func ciTitle(kind: String) -> String {
        switch kind {
        case "job": return "CI job"
        case "actions": return "CI queued (Actions)"
        case "runners": return "Runners"
        default: return "CI run"
        }
    }

    /// The CI link, present whenever the address is set.
    public static func ci(_ ci: Mason_V1_BatchCi) -> GithubLink? {
        web(ci.url).map { GithubLink(title: ciTitle(kind: ci.urlKind), url: $0, kind: ci.urlKind) }
    }

    /// A suite's own page, only for a suite placed on GitHub. Titled with `url_label` when sent, else "GitHub".
    public static func suite(_ s: Mason_V1_BatchSuiteProgress) -> GithubLink? {
        guard s.place.lowercased() == "github" || !s.url.isEmpty, let u = web(s.url) else { return nil }
        return GithubLink(title: s.urlLabel.isEmpty ? "GitHub" : s.urlLabel, url: u, kind: "suite")
    }

    /// The pull request of a PR-mode batch.
    public static func pullRequest(_ b: Mason_V1_BatchLine) -> GithubLink? {
        web(b.prURL).map { GithubLink(title: "PR", url: $0, kind: "pull_request") }
    }

    /// Every live GitHub piece the daemon listed (labelled), in its order.
    public static func all(_ links: [Mason_V1_CiLink]) -> [GithubLink] {
        links.compactMap { l in
            web(l.url).map { GithubLink(title: l.label.isEmpty ? "GitHub" : l.label, url: $0, kind: l.kind) }
        }
    }

    /// The links of a batch line: `github_links` when sent, else what the older fields offer.
    public static func batch(_ b: Mason_V1_BatchLine) -> [GithubLink] {
        let listed = all(b.githubLinks)
        if !listed.isEmpty { return listed }
        var out: [GithubLink] = []
        out += b.suites.compactMap(suite)
        if let c = ci(b.ci), b.hasCi { out.append(c) }
        if let p = pullRequest(b) { out.append(p) }
        return out
    }

    /// Home's one compact link and the menu of the rest.
    public static func header(_ b: Mason_V1_BatchLine) -> (first: GithubLink, rest: [GithubLink])? {
        let l = batch(b)
        guard let f = l.first else { return nil }
        return (f, Array(l.dropFirst()))
    }

    /// The task card's chip word: "run", "job", "queued" or "runners".
    public static func chipWord(_ l: Mason_V1_CiLink) -> String {
        switch l.kind {
        case "run": return "run"
        case "job": return "job"
        case "actions": return "queued"
        case "runners": return "runners"
        default: return l.label.isEmpty ? "GitHub" : l.label
        }
    }

    /// The chips of a task row; none without `active_github`.
    public static func chips(_ r: Mason_V1_TaskRow) -> [GithubLink] {
        r.activeGithub.compactMap { l in
            web(l.url).map { GithubLink(title: chipWord(l), url: $0, kind: l.kind) }
        }
    }

    /// An agent waiting on a GitHub check: its run, or the page that stands in for it.
    public static func session(_ a: Mason_V1_ActiveModel) -> GithubLink? {
        guard a.place == "github" else { return nil }
        return web(a.runURL).map { GithubLink(title: a.runsOn.isEmpty ? "GitHub run" : "GitHub run (\(a.runsOn))", url: $0, kind: "run") }
    }
}
