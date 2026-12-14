// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// Home's Hosts section (#1156): one card per host (this Mac, each node, GitHub) in the Landing
/// page's project-card style, with a task card for each task running on it now. Hidden on a
/// single-machine install with nothing running. On a phone the cards stack full width at size M.
struct HostsSection: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var compact = false

    /// The card's width on a wide screen; the task cards inside take its inner width.
    private let cardWidth: Double = 340

    var body: some View {
        if let hosts = Hosts.visible(model.home, nodesWorthShowing: model.nodes?.worthShowing ?? false) {
            section("Hosts", theme: theme) {
                if compact {
                    VStack(alignment: .leading, spacing: theme.spacing) {
                        ForEach(hosts, id: \.name) { hostCard($0, inner: nil) }
                    }
                } else {
                    LazyVGrid(columns: [GridItem(.adaptive(minimum: CGFloat(cardWidth)), spacing: theme.spacing, alignment: .top)],
                              alignment: .leading, spacing: theme.spacing) {
                        ForEach(hosts, id: \.name) {
                            hostCard($0, inner: LandingCards.innerWidth(cardWidth: cardWidth, padding: Double(theme.spacing)))
                        }
                    }
                }
            }
            .accessibilityIdentifier("hosts")
        }
    }

    @ViewBuilder private func hostCard(_ h: HostView, inner: Double?) -> some View {
        let cards = Hosts.cards(h)
        let size: TaskCardSize = inner.map { LandingCards.taskCardSize(innerWidth: $0) } ?? .m
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(Hosts.title(h)).font(theme.title())
            if !h.status.isEmpty {
                Text(h.status).font(theme.small()).foregroundStyle(theme.muted)
            }
            if h.runs.isEmpty {
                Text("idle").font(theme.small()).foregroundStyle(theme.muted)
            }
            ForEach(cards.tasks, id: \.row.id) { t in
                VStack(alignment: .leading, spacing: 0) {
                    TaskCard(content: TaskCardContent(row: t.row), size: size, width: inner.map { CGFloat($0) },
                             model: model, open: { model.go(.task($0)) },
                             accessory: AnyView(VStack(alignment: .leading, spacing: theme.spacingSmall) {
                                 ForEach(Array(t.runs.enumerated()), id: \.offset) { _, r in runLine(r) }
                             }))
                }
                .frame(maxWidth: inner == nil ? .infinity : nil, alignment: .leading)
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("hosts:card:\(h.name):\(t.row.id)")
            }
            ForEach(Array(cards.other.enumerated()), id: \.offset) { _, r in
                VStack(alignment: .leading, spacing: 2) {
                    Text(Hosts.label(r)).font(theme.body(.semibold))
                    runLine(r)
                }
                .padding(theme.spacingSmall)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 6).fill(theme.surface))
                .accessibilityElement(children: .contain)
                .accessibilityIdentifier("hosts:run:\(r.host):\(r.kind):\(r.name)")
            }
        }
        .padding(theme.spacing)
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .background(RoundedRectangle(cornerRadius: 8).fill(theme.accent.opacity(0.06)))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.muted.opacity(0.3)))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("hosts:\(h.kind):\(h.name)")
    }

    /// One run: what runs, its state and how long, and the GitHub run's link.
    @ViewBuilder private func runLine(_ r: HostRun) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(Hosts.runLine(r, now: model.daemonNow())).font(theme.small()).foregroundStyle(theme.muted)
                .fixedSize(horizontal: false, vertical: true)
            if let u = URL(string: r.url), Linkify.isWebURL(r.url) {
                WebLink(title: "open on GitHub", url: u, font: theme.small())
            }
        }
    }
}
