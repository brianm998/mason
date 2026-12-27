// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

struct HomeLandingPreview: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let compact: Bool

    var body: some View {
        if let landing = model.landing {
            loaded(LandingPreview(cards: landing.cards))
        } else {
            ViewLoadingView(model: model, page: .landing)
        }
    }

    @ViewBuilder private func loaded(_ preview: LandingPreview) -> some View {
        if preview.isEmpty {
            Text("Nothing is landing.").font(theme.body()).foregroundStyle(theme.muted)
                .preference(key: ShownStates.self, value: ["empty:landing"])
        } else {
            if !preview.projects.isEmpty {
                let size: GridItem.Size = compact ? .flexible() : .adaptive(minimum: LandingPreview.cardMinimumWidth(zoom: theme.scale, spacing: theme.spacing))
                let columns = [GridItem(size, spacing: theme.spacing, alignment: .topLeading)]
                LazyVGrid(columns: columns, alignment: .leading, spacing: theme.spacing) {
                    ForEach(preview.projects, id: \.name) { project in
                        HomeLandingProject(model: model, project: project, compact: compact)
                    }
                }
            }
            if preview.moreProjects > 0 {
                Text("+\(preview.moreProjects) more projects").font(theme.small()).foregroundStyle(theme.muted)
            }
            if let line = preview.waitingLine {
                Text(line).font(theme.body()).foregroundStyle(theme.muted)
            }
        }
    }
}

private struct HomeLandingProject: View {
    @Environment(\.theme) private var theme
    @State private var width: CGFloat?
    let model: MonitorModel
    let project: LandingPreview.Project
    let compact: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Button {
                model.openLanding(project: project.name)
            } label: {
                VStack(alignment: .leading, spacing: theme.spacingSmall) {
                    HStack {
                        Text(project.name).font(theme.body(.semibold))
                        Spacer(minLength: 0)
                        Image(systemName: "chevron.right").font(theme.small()).foregroundStyle(theme.muted)
                    }
                    TestingPausedPill(model: model, project: project.name)
                    Text("\(project.queuedCount) queued").font(theme.small()).foregroundStyle(theme.muted)
                    ForEach(Array(project.attentionLines.enumerated()), id: \.offset) { _, line in
                        Text(line).font(theme.small()).foregroundStyle(theme.attention)
                    }
                }
                .multilineTextAlignment(.leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .touchTarget()
            .accessibilityIdentifier("home:landing-project:\(project.name)")
            ExpressButton(model: model, project: project.name)

            // A click on a batch line opens that batch's page (#2988).
            ForEach(Array(project.batchSummaries.enumerated()), id: \.offset) { i, summary in
                Button {
                    if i < project.batchIds.count { model.go(.landingBatch(project.batchIds[i])) }
                } label: {
                    Text(summary).font(theme.small())
                        .foregroundStyle(batchSeverityColor(i < project.batchSeverities.count ? project.batchSeverities[i] : "", theme))
                        .frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("home:landing-batch:\(i < project.batchIds.count ? project.batchIds[i] : 0)")
            }

            ForEach(project.batches.filter { !$0.steps.isEmpty }, id: \.id) { b in
                LandingStepStripView(batch: b, compact: compact, epoch: model.landingEpoch)
            }

            ForEach(Array(project.githubHeaders.enumerated()), id: \.offset) { _, g in
                GithubHeaderLink(first: g.first, rest: g.rest)
            }

            ForEach(project.tasks, id: \.task) { item in
                TaskCard(content: LandingCards.taskContent(item), size: compact ? .m : .s,
                         width: width, model: model, open: { model.go(.task($0)) })
            }
            if project.moreTasks > 0 {
                Text("+\(project.moreTasks)").font(theme.small()).foregroundStyle(theme.muted)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
        .padding(theme.spacing)
        .background {
            RoundedRectangle(cornerRadius: 8).fill(theme.accent.opacity(0.06))
                .onTapGesture { model.openLanding(project: project.name) }
                .accessibilityHidden(true)
        }
    }
}
