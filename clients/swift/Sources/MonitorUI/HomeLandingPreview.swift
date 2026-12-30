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
                        HomeLandingProject(model: model, project: project)
                    }
                }
            }
            if preview.moreProjects > 0 {
                Text("+\(preview.moreProjects) more projects").font(theme.small()).foregroundStyle(theme.muted)
            }
            if let line = preview.idleLine {
                Text(line).font(theme.body()).foregroundStyle(theme.muted)
            }
        }
    }
}

private struct HomeLandingProject: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let project: LandingPreview.Project

    private func open() { model.openLanding(project: project.name) }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Button(action: open) {
                VStack(alignment: .leading, spacing: theme.spacingSmall) {
                    HStack {
                        Text(project.name).font(theme.body(.semibold))
                        Spacer(minLength: 0)
                        Image(systemName: "chevron.right").font(theme.small()).foregroundStyle(theme.muted)
                    }
                    TestingPausedPill(model: model, project: project.name)
                }
                .multilineTextAlignment(.leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .touchTarget()
            .accessibilityIdentifier("home:landing-project:\(project.name)")
            ExpressButton(model: model, project: project.name)

            ForEach(project.problems) { p in
                LandingProblemText(model: model, project: project.name, problem: p, oneLine: true)
            }
            // The Landing page's own card, so a batch looks and opens the same in both places.
            ForEach(project.batches, id: \.id) { card in
                LandingBatchCard(model: model, card: card)
            }
            if project.moreBatches > 0 {
                link("+\(project.moreBatches) more batches", id: "home:landing-more-batches:\(project.name)")
            }
            link("\(project.queuedCount) queued", id: "home:landing-queued:\(project.name)")
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(theme.spacing)
        .background {
            RoundedRectangle(cornerRadius: 8).fill(theme.accent.opacity(0.06))
                .onTapGesture(perform: open)
                .accessibilityHidden(true)
        }
    }

    /// A muted line that opens the project on the Landing page.
    private func link(_ text: String, id: String) -> some View {
        Button(action: open) {
            Text(text).font(theme.small()).foregroundStyle(theme.muted)
                .frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .touchTarget()
        .accessibilityIdentifier(id)
    }
}
