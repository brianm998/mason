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
                    // Not lazy: a lazy grid keeps the row height it first measured, so a card that
                    // grew (more runs, wrapped lines) was drawn over the section below (#2851).
                    HostCardsLayout(minimum: CGFloat(cardWidth), spacing: theme.spacing) {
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
            HStack(alignment: .firstTextBaseline) {
                Text(Hosts.title(h)).font(theme.title())
                Spacer(minLength: theme.spacingSmall)
                if let n = NodeRow.forHost(h, in: model.nodes) { nodeControls(n) }
            }
            if let n = NodeRow.forHost(h, in: model.nodes) {
                if let w = n.lowerThanRunning {
                    Text(w).font(theme.small()).foregroundStyle(theme.muted)
                        .accessibilityIdentifier("nodes:\(n.id):lower-note")
                }
                if let saved = model.nodeNotices[n.name] {
                    Text(saved).font(theme.small()).foregroundStyle(theme.muted)
                        .accessibilityIdentifier("nodes:\(n.id):saved")
                }
            }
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
        .background(GeometryReader { g in
            Color.clear.preference(key: HostCardFramesKey.self, value: [g.frame(in: .named(HostCardFramesKey.space))])
        })
        .accessibilityIdentifier("hosts:\(h.kind):\(h.name)")
    }

    /// The card's upper-right corner for a node: jobs running out of the limit, and a menu that
    /// changes the limit and the CPU and swap ceilings. This Mac and GitHub have none.
    @ViewBuilder private func nodeControls(_ n: NodeRow) -> some View {
        HStack(spacing: theme.spacingSmall) {
            Text(n.jobsOfLimit).font(theme.small()).foregroundStyle(theme.muted)
                .accessibilityIdentifier("nodes:\(n.id):jobs")
            NodeLimitsButton(model: model, n: n)
        }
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

/// Each host card's frame in the `HostCardFramesKey.space` coordinate space (read by the layout tests).
struct HostCardFramesKey: PreferenceKey {
    static let space = "hostsSection"
    static var defaultValue: [CGRect] { [] }
    static func reduce(value: inout [CGRect], nextValue: () -> [CGRect]) { value += nextValue() }
}

/// Cards in as many equal columns as fit `minimum` wide; every row is as tall as its tallest card
/// and the whole layout reports that height, so nothing below it is covered.
struct HostCardsLayout: Layout {
    var minimum: CGFloat
    var spacing: CGFloat

    private func columns(_ width: CGFloat, count: Int) -> Int {
        guard width.isFinite, width > 0 else { return 1 }
        return max(1, min(count, Int((width + spacing) / (minimum + spacing))))
    }

    private func plan(_ proposal: ProposedViewSize, _ subviews: Subviews) -> (size: CGSize, rowHeights: [CGFloat], cell: CGFloat, cols: Int) {
        let width = proposal.width ?? minimum
        let cols = columns(width, count: subviews.count)
        let cell = (width - spacing * CGFloat(cols - 1)) / CGFloat(cols)
        var heights: [CGFloat] = []
        var i = 0
        while i < subviews.count {
            let row = subviews[i..<min(i + cols, subviews.count)]
            heights.append(row.map { $0.sizeThatFits(ProposedViewSize(width: cell, height: nil)).height }.max() ?? 0)
            i += cols
        }
        let total = heights.reduce(0, +) + spacing * CGFloat(max(0, heights.count - 1))
        return (CGSize(width: width, height: total), heights, cell, cols)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        plan(proposal, subviews).size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let p = plan(ProposedViewSize(width: bounds.width, height: nil), subviews)
        var y = bounds.minY
        for (r, h) in p.rowHeights.enumerated() {
            for c in 0..<p.cols {
                let i = r * p.cols + c
                guard i < subviews.count else { break }
                subviews[i].place(at: CGPoint(x: bounds.minX + CGFloat(c) * (p.cell + spacing), y: y),
                                  anchor: .topLeading, proposal: ProposedViewSize(width: p.cell, height: h))
            }
            y += h + spacing
        }
    }
}

/// The slider button of a node card: a popover with the node's limits, each a `NumberEntry` (a menu
/// cannot hold a text field).
struct NodeLimitsButton: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let n: NodeRow
    @State private var shown = false

    var body: some View {
        Button { shown.toggle() } label: { Image(systemName: "slider.horizontal.3") }
            .buttonStyle(.plain)
            .fixedSize()
            .accessibilityLabel("Limits for \(n.name)")
            .accessibilityIdentifier("nodes:\(n.id):controls")
            .popover(isPresented: $shown) {
                VStack(alignment: .leading, spacing: theme.spacing) {
                    if n.canSetJobs {
                        NumberEntry(before: "Takes up to", after: "jobs at once", value: n.maxJobs, range: NodeRow.jobsRange,
                                    id: "nodes:\(n.id):max-jobs") { model.setNodeMaxJobs(n.name, $0) }
                    }
                    if n.canSetCeilings {
                        NumberEntry(before: "CPU ceiling for other work", unit: "%", value: n.maxOtherCpuPct, range: NodeRow.cpuRange, step: 5,
                                    id: "nodes:\(n.id):max-cpu") { model.setNodeCeiling(n.name, key: "max_other_cpu_pct", $0) }
                        NumberEntry(before: "Swap ceiling", unit: " GB", value: n.maxSwapUsedGb, range: NodeRow.swapRange,
                                    id: "nodes:\(n.id):max-swap") { model.setNodeCeiling(n.name, key: "max_swap_used_gb", $0) }
                    }
                }
                .padding(theme.spacingLarge)
            }
    }
}
