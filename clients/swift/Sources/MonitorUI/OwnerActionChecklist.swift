// SPDX-License-Identifier: GPL-3.0-or-later

import SwiftUI
import MonitorCore
import MasonProtocol

/// An owner-action task's checklist (#2251): a row per item with its status, a Done button on each
/// item not done, and Get help. What each row says is decided in `OwnerAction` (MonitorCore).
struct OwnerActionChecklist: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let task: UInt64
    let detail: TaskDetailView

    var body: some View {
        let rows = OwnerAction.rows(detail)
        section("Checklist", theme: theme) {
            HStack(spacing: theme.spacing) {
                Text(OwnerAction.progressLine(detail)).font(theme.body(.semibold))
                    .accessibilityIdentifier("owner-action:progress")
                if model.canAct { helpButton(item: nil, id: "owner-action:help") }
            }
            if let why = model.chatOpenError {
                Text(why).font(theme.small()).foregroundStyle(theme.attention)
                    .accessibilityIdentifier("owner-action:help:error")
            }
            ForEach(Array(rows.enumerated()), id: \.offset) { _, r in
                VStack(alignment: .leading, spacing: theme.spacingSmall) {
                    HStack(spacing: theme.spacing) {
                        Text(r.name).font(theme.body(.semibold))
                        Text(r.kind).font(theme.small()).foregroundStyle(theme.muted)
                        Text(r.chip).font(theme.small())
                            .foregroundStyle(r.done ? theme.muted : theme.attention)
                            .accessibilityIdentifier("owner-action:chip:\(r.name)")
                    }
                    if !r.how.isEmpty { LinkedText(model: model, text: r.how, selectable: true) }
                    if !r.encoding.isEmpty { Text(r.encoding).font(theme.small()).foregroundStyle(theme.muted) }
                    if model.canAct {
                        HStack(spacing: theme.spacing) {
                            if r.canTick {
                                Button { model.tickOwnerItem(task: task, item: r.name) } label: { Text("Done").pill() }
                                    .buttonStyle(.plain).touchTarget()
                                    .accessibilityIdentifier("owner-action:done:\(r.name)")
                            }
                            helpButton(item: r.name, id: "owner-action:help:\(r.name)")
                        }
                    }
                    if let why = model.ownerActionErrors[OwnerAction.errorKey(task: task, item: r.name)] {
                        Text(why).font(theme.small()).foregroundStyle(theme.attention)
                            .accessibilityIdentifier("owner-action:error:\(r.name)")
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
