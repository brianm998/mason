// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// A link of `GithubLinks`, opened in the default browser.
struct GithubWebLink: View {
    let link: GithubLink
    var font: Font? = nil
    var body: some View { WebLink(title: link.title, url: link.url, font: font) }
}

/// A suite line: the text, and for a suite on GitHub a trailing link to its page.
struct SuiteLine: View {
    @Environment(\.theme) var theme
    let suite: Mason_V1_BatchSuiteProgress
    var font: Font? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(alignment: .firstTextBaseline, spacing: theme.spacingSmall) {
                Text(LandingCardText.suite(suite)).font(font ?? theme.small()).foregroundStyle(theme.muted)
                if let l = GithubLinks.suite(suite) { GithubWebLink(link: l, font: font ?? theme.small()) }
            }
            if let f = suiteStepFraction(suite.activity) {
                StepBar(fraction: f).accessibilityIdentifier("suitestepbar")
            }
        }
        .accessibilityElement(children: .contain)
    }
}

/// How far a suite's "step K of N (name)" activity has got, 0...1: the steps before K are done,
/// and "A of B crates" says how much of step K is. `nil` for any other activity ("running").
func suiteStepFraction(_ activity: String) -> Double? {
    let ns = activity as NSString
    let all = NSRange(location: 0, length: ns.length)
    guard let step = try? NSRegularExpression(pattern: #"^step (\d+) of (\d+)"#),
          let m = step.firstMatch(in: activity, range: all),
          let k = Double(ns.substring(with: m.range(at: 1))),
          let n = Double(ns.substring(with: m.range(at: 2))), n > 0, k >= 1, k <= n
    else { return nil }
    var inner = 0.0
    if let units = try? NSRegularExpression(pattern: #", (\d+) of (\d+) crates"#),
       let u = units.firstMatch(in: activity, range: all),
       let a = Double(ns.substring(with: u.range(at: 1))),
       let b = Double(ns.substring(with: u.range(at: 2))), b > 0 {
        inner = min(a / b, 1)
    }
    return (k - 1 + inner) / n
}

/// A thin bar, filled to `fraction`.
struct StepBar: View {
    @Environment(\.theme) var theme
    let fraction: Double
    /// The fill; the text colour when nil.
    var color: Color? = nil

    var body: some View {
        GeometryReader { g in
            ZStack(alignment: .leading) {
                Capsule().fill(theme.muted.opacity(0.25))
                Capsule().fill(color ?? theme.text).frame(width: g.size.width * fraction)
            }
        }
        .frame(height: 3)
    }
}

/// The CI link of a batch, labelled by its kind, and the pull request's link.
struct BatchGithubLinks: View {
    @Environment(\.theme) var theme
    let batch: Mason_V1_BatchLine
    var font: Font? = nil

    var body: some View {
        if let c = GithubLinks.ci(batch.ci) { GithubWebLink(link: c, font: font) }
        if let p = GithubLinks.pullRequest(batch) { GithubWebLink(link: p, font: font) }
    }
}

/// The batch page's list of every live GitHub link.
struct GithubLinkList: View {
    @Environment(\.theme) var theme
    let links: [GithubLink]

    var body: some View {
        ForEach(Array(links.enumerated()), id: \.offset) { _, l in GithubWebLink(link: l, font: theme.body()) }
    }
}

/// Home's one compact "GitHub" link, with a menu of the rest when there are several.
struct GithubHeaderLink: View {
    @Environment(\.theme) var theme
    @Environment(\.openURL) private var openURL
    let first: GithubLink
    let rest: [GithubLink]

    var body: some View {
        HStack(spacing: theme.spacingSmall) {
            WebLink(title: "GitHub", url: first.url, font: theme.small())
                .accessibilityLabel("GitHub: \(first.title)")
            if !rest.isEmpty {
                Menu("more") {
                    ForEach(Array(rest.enumerated()), id: \.offset) { _, l in
                        Button(l.title) { openURL(l.url) }
                    }
                }
                .font(theme.small()).menuStyle(.borderlessButton).fixedSize()
            }
        }
    }
}

/// The small chip on a task card: "run", "job", "queued" or "runners". Clicking it opens GitHub
/// and not the task.
struct GithubChip: View {
    @Environment(\.openURL) private var openURL
    let link: GithubLink
    @Environment(\.theme) private var theme

    var body: some View {
        Button { openURL(link.url) } label: {
            Text("GitHub \(link.title)").font(theme.small(.semibold)).underline().lineLimit(1)
        }
        .buttonStyle(.plain)
        .fixedSize()
        .accessibilityLabel("Open GitHub \(link.title)")
    }
}

/// An agent waiting on a GitHub check: its run (or the page that stands in for it).
struct ActiveGithubLines: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        let rows = (model.home?.active ?? []).compactMap { a in GithubLinks.session(a).map { (a, $0) } }
        if !rows.isEmpty {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                ForEach(rows, id: \.0.task) { a, l in
                    HStack(spacing: theme.spacingSmall) {
                        LinkedText(model: model, text: "#\(a.task) \(ActiveSummary.state(a))", font: theme.small(), color: theme.muted)
                        GithubWebLink(link: l, font: theme.small())
                    }
                    .accessibilityIdentifier("active-github:\(a.task)")
                }
            }
        }
    }
}
