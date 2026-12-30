// SPDX-License-Identifier: GPL-3.0-or-later

import SwiftUI
import MonitorCore
import MasonProtocol

/// An owner-action task's checklist (#2251, #2329): a card per item with Done or Undo, its typed
/// blocks with code in copyable boxes, and Get help. What each card says is decided in `OwnerAction`.
struct OwnerActionChecklist: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let task: UInt64
    let detail: TaskDetailView
    /// Done cards the owner opened again; kept while the page is open.
    @State private var expanded: Set<String> = []

    var body: some View {
        let rows = OwnerAction.rows(detail)
        section("Checklist", theme: theme) {
            HStack(spacing: theme.spacing) {
                Text(OwnerAction.progressLine(detail, nowMs: model.daemonNow())).font(theme.body(.semibold))
                    .accessibilityIdentifier("owner-action:progress")
                if model.canAct { helpButton(item: nil, id: "owner-action:help") }
            }
            if let why = model.chatOpenError {
                Text(why).font(theme.small()).foregroundStyle(theme.attention)
                    .accessibilityIdentifier("owner-action:help:error")
            }
            HandoffNoticeLine(model: model) { $0.origin == .help(task) }
            ForEach(rows, id: \.name) { r in card(r) }
        }
    }

    @ViewBuilder func card(_ r: OwnerAction.Row) -> some View {
        let collapsed = OwnerAction.isCollapsed(r, expanded: expanded.contains(r.name))
        VStack(alignment: .leading, spacing: theme.spacing) {
            HStack(spacing: theme.spacing) {
                Button {
                    if r.done { if expanded.contains(r.name) { expanded.remove(r.name) } else { expanded.insert(r.name) } }
                } label: {
                    HStack(spacing: theme.spacing) {
                        if r.done { Image(systemName: "checkmark.circle.fill").foregroundStyle(theme.muted) }
                        Text("\(r.number).").font(theme.body()).foregroundStyle(theme.muted)
                        Text(r.name).font(theme.body(.semibold))
                        Text(r.kind).font(theme.small()).foregroundStyle(theme.muted)
                        Text(r.chip).font(theme.small())
                            .foregroundStyle(r.done ? theme.muted : theme.attention)
                            .accessibilityIdentifier("owner-action:chip:\(r.name)")
                    }
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("owner-action:header:\(r.name)")
                Spacer(minLength: 0)
                if model.canAct {
                    if r.canTick {
                        Button { model.tickOwnerItem(task: task, item: r.name) } label: { Text("Done").pill(prominent: true) }
                            .buttonStyle(.plain).touchTarget()
                            .accessibilityIdentifier("owner-action:done:\(r.name)")
                    } else if r.canUndo {
                        Button { model.untickOwnerItem(task: task, item: r.name) } label: { Text("Undo").pill() }
                            .buttonStyle(.plain).touchTarget()
                            .accessibilityIdentifier("owner-action:undo:\(r.name)")
                    }
                }
            }
            if !collapsed {
                ForEach(Array(r.blocks.enumerated()), id: \.offset) { n, b in blockView(r, n, b) }
                if !r.verify.isEmpty {
                    VStack(alignment: .leading, spacing: theme.spacingSmall) {
                        Text("How to tell it worked").font(theme.small(.semibold)).foregroundStyle(theme.muted)
                        inline(r, 1000, r.verify)
                    }
                }
                if !r.encoding.isEmpty { Text(r.encoding).font(theme.small()).foregroundStyle(theme.muted) }
                if model.canAct { helpButton(item: r.name, id: "owner-action:help:\(r.name)") }
            }
            if let why = model.ownerActionErrors[OwnerAction.errorKey(task: task, item: r.name)] {
                Text(why).font(theme.small()).foregroundStyle(theme.attention)
                    .accessibilityIdentifier("owner-action:error:\(r.name)")
            }
        }
        .padding(theme.spacing)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
        .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(theme.border))
        .opacity(r.done ? 0.7 : 1)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("owner-action:card:\(r.name)")
    }

    @ViewBuilder func blockView(_ r: OwnerAction.Row, _ n: Int, _ b: OwnerAction.Block) -> some View {
        let copyId = "owner-action:copy:\(r.name):\(n)"
        switch b {
        case .text(let runs):
            inline(r, n, runs)
        case .command(let run, let caption):
            CodeBox(model: model, text: run, caption: caption, copyId: copyId)
        case .edit(let file, let action, let content):
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                HStack(spacing: theme.spacingSmall) {
                    Text(file).font(theme.mono()).textSelection(.enabled)
                    CopyIconButton(model: model, text: file, id: "owner-action:copy-file:\(r.name):\(n)")
                }
                Text(action).font(theme.small()).foregroundStyle(theme.muted)
                CodeBox(model: model, text: content, copyId: copyId)
            }
        case .content(let label, let text):
            CodeBox(model: model, text: text, caption: label, copyId: copyId)
        }
    }

    func inline(_ r: OwnerAction.Row, _ n: Int, _ s: String) -> some View { inline(r, n, OwnerAction.inlineRuns(s)) }

    @ViewBuilder func inline(_ r: OwnerAction.Row, _ n: Int, _ runs: [OwnerAction.Run]) -> some View {
        if runs.allSatisfy({ if case .plain = $0 { return true } else { return false } }) {
            let t = runs.map { if case .plain(let p) = $0 { return p } else { return "" } }.joined()
            LinkedText(model: model, text: t, selectable: true).frame(maxWidth: .infinity, alignment: .leading)
        } else {
            WrapLayout(spacing: theme.spacingSmall) {
                ForEach(Array(runs.enumerated()), id: \.offset) { k, run in
                    switch run {
                    case .plain(let p):
                        ForEach(Array(p.split(separator: " ", omittingEmptySubsequences: false).enumerated()), id: \.offset) { _, w in
                            Text(String(w)).font(theme.body())
                        }
                    case .code(let c):
                        CodeChip(model: model, text: c, id: "owner-action:chip-copy:\(r.name):\(n):\(k)")
                    }
                }
            }
        }
    }

    func helpButton(item: String?, id: String) -> some View {
        Button { model.openOwnerActionHelp(task: task, item: item) } label: { Text("Get help").pill() }
            .buttonStyle(.plain).touchTarget()
            .accessibilityIdentifier(id)
    }
}
