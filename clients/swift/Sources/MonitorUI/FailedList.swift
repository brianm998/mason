// SPDX-License-Identifier: GPL-3.0-or-later

import SwiftUI
import MasonProtocol
import MonitorCore

/// One block per failed task: its link line, the failure, then what the task page shows first
/// (the diagnosis card with its options, "Diagnosing…", or the buttons the task allows). The
/// task page's views are reused.
struct FailedQuestions: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let items: [Mason_V1_AttentionItem]
    var compact = false

    var body: some View {
        ForEach(items, id: \.task.id) { a in
            let page = FailedItemPage.choose(a)
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Button { model.go(.task(a.task.id)) } label: {
                    Text("\(a.task.project) \(a.task.key): \(a.task.title), \(FailedItemPage.ago(a, now: model.daemonNow()))")
                        .font(theme.body(.semibold)).foregroundStyle(theme.muted)
                }.buttonStyle(.plain)
                if !a.failure.isEmpty {
                    LinkedText(model: model, text: "Failed: \(a.failure)", color: theme.attention)
                        .accessibilityIdentifier("failed:failure:\(a.task.id)")
                }
                if page == .card {
                    if compact { PhoneDecisionEntry(model: model, task: a.task.id, card: a.card) }
                    else { DecisionCardView(model: model, task: a.task.id, card: a.card) }
                }
                if page == .diagnosing {
                    Text("Diagnosing…").font(theme.body()).foregroundStyle(theme.attention)
                        .accessibilityIdentifier("failed:diagnosing:\(a.task.id)")
                }
                ActionButtons(model: model, row: a.task, hasApprovalView: false, failedPage: page, skipAllTesting: false)
            }
            .accessibilityIdentifier("failed:\(a.task.id)")
        }
    }
}

/// The Failed page: the failed tasks as a plain vertical list with their choices inline.
struct FailedList: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var compact = false

    var body: some View {
        let items = model.failedItems
        section(MonitorModel.sectionTitle("failed"), theme: theme, state: "failed") {
            if let c = model.sectionCountText("failed") {
                Text(c).font(theme.body()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("section-count:failed")
            }
            if model.home == nil {
                ViewLoadingView(model: model, page: .home, name: MonitorModel.sectionTitle("failed"))
            } else if items.isEmpty {
                Text("Nothing here.").font(theme.body()).foregroundStyle(theme.muted)
            }
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                FailedQuestions(model: model, items: items, compact: compact)
            }
        }
    }
}
