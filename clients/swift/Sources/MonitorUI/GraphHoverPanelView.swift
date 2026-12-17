// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The panel a task-graph card shows on hover (long press on a touch screen): task, title,
/// summary, status, and a link to every task it needs.
struct GraphHoverPanelView: View {
    @Environment(\.theme) var theme
    let panel: GraphHoverPanel
    var model: MonitorModel?
    var taskId: UInt64 = 0
    var open: (UInt64) -> Void = { _ in }
    static let width: CGFloat = 320

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(panel.header).font(theme.small(.semibold)).foregroundStyle(theme.muted)
            if let b = panel.badge {
                HStack(alignment: .top, spacing: 6) {
                    TaskBadgeView(style: b, diameter: 16)
                    VStack(alignment: .leading, spacing: 1) {
                        Text(b.text).font(theme.small(.semibold)).foregroundStyle(theme.text)
                        if !b.detail.isEmpty { Text(b.detail).font(theme.small()).foregroundStyle(theme.muted) }
                    }.fixedSize(horizontal: false, vertical: true)
                }
                .accessibilityIdentifier("graph:badge-text")
            }
            Text(panel.title).font(theme.body(.semibold)).foregroundStyle(theme.text)
                .fixedSize(horizontal: false, vertical: true)
            if !panel.summary.isEmpty {
                Text(panel.summary).font(theme.small()).foregroundStyle(theme.text)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack(alignment: .firstTextBaseline, spacing: 4) {
                Text(panel.statusWord).font(theme.small(.semibold)).foregroundStyle(theme.graph(panel.tone))
                if !panel.statusText.isEmpty {
                    Text(panel.statusText).font(theme.small()).foregroundStyle(theme.muted)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            if !panel.waitingPhrase.isEmpty {
                Text(panel.waitingPhrase).font(theme.small()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("graph:waiting-phrase")
            }
            if let model {
                LiveProgress(live: model.progress.entry(taskId), fallback: model.restingCells(task: taskId)) { cells in
                    if let c = cells.running { ProgressLine(clock: model.live, cell: c) }
                }
            }
            Text("Needs:").font(theme.small(.semibold)).foregroundStyle(theme.muted)
            if panel.needs.isEmpty {
                Text(GraphHoverPanel.needsNothing).font(theme.small()).foregroundStyle(theme.muted)
            }
            ForEach(Array(panel.needs.enumerated()), id: \.offset) { _, d in
                Button { open(d.id) } label: {
                    HStack(spacing: 4) {
                        StateIcon(state: d.state)
                        Text(d.line).font(theme.small()).underline().foregroundStyle(theme.link)
                            .multilineTextAlignment(.leading)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                .buttonStyle(.plain)
                .touchTarget()
                .accessibilityIdentifier("graph:need:\(d.id)")
            }
        }
        .padding(10)
        .frame(width: Self.width, alignment: .leading)
    }
}

/// Opens the panel after the pointer rests on the card, keeps it while the pointer is over the card
/// or the panel, and closes it after it leaves both. On a touch screen a long press opens it; a pointer on iOS hovers like the Mac.
private struct GraphHoverPanelModifier: ViewModifier {
    let node: Mason_V1_GraphNode
    let model: MonitorModel?
    let open: (UInt64) -> Void
    @State private var shown = false
    @State private var overCard = false
    @State private var overPanel = false
    @State private var pending: Task<Void, Never>?

    func body(content: Content) -> some View {
        content
            .onHover { overCard = $0; settle() }
            #if !canImport(AppKit)
            .onLongPressGesture { shown = true }
            #endif
            .popover(isPresented: $shown, arrowEdge: .bottom) {
                GraphHoverPanelView(panel: GraphHoverPanel(node), model: model, taskId: node.id, open: { shown = false; open($0) })
                    .onHover { overPanel = $0; settle() }
            }
    }

    /// Open after a short rest; close after a short grace, so the pointer can cross to the panel.
    private func settle() {
        pending?.cancel()
        let want = overCard || overPanel
        if want == shown { return }
        pending = Task { @MainActor in
            try? await Task.sleep(nanoseconds: want ? 400_000_000 : 250_000_000)
            if !Task.isCancelled { shown = want }
        }
    }
}

extension View {
    func graphHoverPanel(node: Mason_V1_GraphNode, model: MonitorModel? = nil, open: @escaping (UInt64) -> Void) -> some View {
        modifier(GraphHoverPanelModifier(node: node, model: model, open: open))
    }
}
