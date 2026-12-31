// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// The middle of an account's card: its usage, or for a local model its live figures. It is the
/// only view that reads the account's live slot, so an answer redraws only the local cards.
struct ProviderFiguresView: View {
    let model: MonitorModel
    let card: ProviderCard
    /// Body evaluations by account, for the offscreen test that counts them.
    nonisolated(unsafe) static var evaluations: [String: Int] = [:]

    var body: some View {
        let _ = { Self.evaluations[card.name, default: 0] += 1 }()
        let row = model.providerLive.slot(card.name).row
        if card.local || row != nil {
            VStack(alignment: .leading, spacing: 4) {
                if let row {
                    ProviderLiveBlock(name: card.name, lines: ProviderLiveLines(row, labels: labels))
                }
                if !card.usage.tokensWeek.isEmpty {
                    ProviderLiveText(card.usage.tokensWeek).providersProbe("live:\(card.name):tokens")
                }
            }
        } else {
            ProviderUsageView(name: card.name, usage: card.usage)
        }
    }

    private var labels: [String: String] {
        Dictionary((model.usage?.providers ?? []).map { ($0.name, $0.label.isEmpty ? $0.name : $0.label) },
                   uniquingKeysWith: { a, _ in a })
    }
}

private struct ProviderLiveText: View {
    @Environment(\.theme) var theme
    let text: String
    var color: Color?
    init(_ text: String, color: Color? = nil) { self.text = text; self.color = color }

    var body: some View {
        Text(text).font(theme.small()).foregroundStyle(color ?? theme.text).wraps()
    }
}

/// The live lines of a local model, top to bottom.
struct ProviderLiveBlock: View {
    @Environment(\.theme) var theme
    let name: String
    let lines: ProviderLiveLines

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            line("state", lines.state, color: lines.failed ? theme.attention : nil)
            if let t = lines.serverNote { line("server-note", t, color: lines.serverFailed ? theme.attention : nil) }
            if let g = lines.graph {
                ProviderGpuGraphView(graph: g)
                    .accessibilityIdentifier("providers:gpu-graph:\(name)")
                    .providersProbe("live:\(name):graph")
            }
            if let why = lines.notMeasured { line("not-measured", why, color: theme.muted) }
            if let t = lines.gpu { line("gpu", t) }
            if let t = lines.shared { line("shared", t, color: theme.muted) }
            if let t = lines.cpu { line("cpu", t) }
            if let m = lines.memory { gauge("memory", m) }
            if let c = lines.context { gauge("context", c) }
            if let t = lines.speed { line("speed", t) }
            if let t = lines.waiting { line("waiting", t) }
        }
    }

    private func line(_ id: String, _ text: String, color: Color? = nil) -> some View {
        ProviderLiveText(text, color: color)
            .accessibilityIdentifier("providers:live-\(id):\(name)")
            .providersProbe("live:\(name):\(id)")
    }

    private func gauge(_ id: String, _ g: ProviderGauge) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            ProviderLiveText(g.text, color: g.caution ? theme.accent : nil)
            if let f = g.fraction { ProgressView(value: f).tint(g.caution ? theme.accent : nil) }
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("providers:live-\(id):\(name)")
        .providersProbe("live:\(name):\(id)")
    }
}

/// The GPU line graph: the last 10 minutes across the card's width, 0 to 100 % up it.
struct ProviderGpuGraphView: View {
    @Environment(\.theme) var theme
    let graph: ProviderGpuGraph
    static let height: CGFloat = 40

    var body: some View {
        Canvas { context, size in
            let pts = GraphLayout.fixedScale(graph.samples, top: 100, width: size.width - 4, height: size.height - 4)
                .map { CGPoint(x: $0.x + 2, y: $0.y + 2) }
            if pts.count == 1, let p = pts.first {
                context.fill(Path(ellipseIn: CGRect(x: p.x - 2, y: p.y - 2, width: 4, height: 4)), with: .color(theme.accent))
            } else {
                context.stroke(Path { $0.addLines(pts) }, with: .color(theme.accent), lineWidth: 1.5)
            }
        }
        .frame(maxWidth: .infinity, minHeight: Self.height, maxHeight: Self.height)
        .overlay { Rectangle().strokeBorder(theme.border, lineWidth: 1) }
        .accessibilityElement()
        .accessibilityLabel(graph.label)
    }
}
