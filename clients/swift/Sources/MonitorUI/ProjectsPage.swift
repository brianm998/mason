// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MasonTokens
import MonitorCore
import SwiftUI

extension Theme {
    /// The card's background: the health colour, or the plain surface for a quiet inactive card.
    func projectBackground(_ t: ProjectCardTone) -> Color {
        switch t {
        case .inactive: return surface
        case .ok: return projectOk
        case .warn: return projectWarn
        case .error: return projectError
        }
    }

    /// The controls band: grey when not active, else the card's own colour.
    func projectBand(_ t: ProjectCardTone, active: Bool) -> Color {
        active ? projectBackground(t) : projectInactive
    }
}

/// The Project view (decision 2889): one card per registered project in a wrapping grid, each as
/// wide as a landing card. `compact` (the iPhone) is one column as wide as the screen allows, and
/// so is any page too narrow for one card at that width (a small iPad window beside its sidebar).
struct ProjectsPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var compact = false
    @State private var width: CGFloat = 0

    /// Whether a page `width` points wide lacks room for one card at its normal width.
    static func isNarrow(width: CGFloat, spacing: CGFloat) -> Bool {
        width > 0 && width < CGFloat(LandingCards.initialWidth) + 2 * spacing
    }

    var body: some View {
        RestoringScroll(model: model, ready: model.projectCards != nil) {
            VStack(alignment: .leading, spacing: theme.spacing) {
                Text("Projects").font(theme.title()).padding([.horizontal, .top], theme.spacingLarge)
                ProjectCardsGrid(model: model, contents: model.projectCardContents, cards: model.projectCards?.cards ?? [],
                    compact: compact || Self.isNarrow(width: width, spacing: theme.spacingLarge))
                    .padding(theme.spacingLarge)
            }
        }
        // Measured on a background that fills the proposal, not on the content (#2752).
        .frame(maxWidth: .infinity)
        .background { Color.clear.onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 } }
        .accessibilityIdentifier("projects-page")
    }
}

/// The grid alone, so a test can draw it from fixture cards.
struct ProjectCardsGrid: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let contents: [ProjectCardContent]
    let cards: [Mason_V1_ProjectCard]
    var compact = false

    private var columns: [GridItem] {
        let w = CGFloat(LandingCards.initialWidth)
        return [GridItem(compact ? .flexible() : .adaptive(minimum: w, maximum: w), spacing: theme.spacingLarge, alignment: .topLeading)]
    }

    var body: some View {
        LazyVGrid(columns: columns, alignment: .leading, spacing: theme.spacingLarge) {
            ForEach(Array(contents.enumerated()), id: \.offset) { i, c in
                ProjectCardView(model: model, content: c, card: i < cards.count ? cards[i] : nil)
            }
        }
        .releaseSetupDialog(model)
        .ciSetupDialog(model)
        .problemSheet(model)
    }
}

struct ProjectCardView: View {
    @Environment(\.theme) var theme
    @Environment(\.features) private var features
    let model: MonitorModel
    let content: ProjectCardContent
    let card: Mason_V1_ProjectCard?
    @State private var pausing = false

    var body: some View {
        let c = content
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: theme.spacing) {
                Button { model.showProject(c.project) } label: {
                    HStack(spacing: theme.spacingSmall) {
                        Text(c.project).font(theme.title())
                        if let label = c.selfLabel { Text(label).font(theme.small()).foregroundStyle(theme.muted) }
                    }
                    .touchTarget()
                    .reportFrame("title:\(c.project)")
                }
                .buttonStyle(.plain)
                .hint("Show only \(c.project) and go Home")
                .accessibilityIdentifier("project-card:title:\(c.project)")
                if c.showsHealthLine {
                    Button { model.openHealth(c.healthOpen) } label: {
                        Text(c.healthLine).font(theme.body(.semibold))
                            .foregroundStyle(c.healthLevel == "error" ? theme.attention : theme.slow)
                            .multilineTextAlignment(.leading)
                            .touchTarget()
                            .reportFrame("health:\(c.project)")
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("project-card:health:\(c.project)")
                }
                ForEach(c.problems) { p in problemRow(p) }
                if let n = model.problemNotice, !c.problems.isEmpty {
                    Text(n).font(theme.small()).foregroundStyle(theme.attention)
                        .accessibilityIdentifier("project-card:problem-notice:\(c.project)")
                }
                if !c.tiles.isEmpty {
                    WrapLayout(spacing: theme.spacingSmall) {
                        ForEach(c.tiles, id: \.state) { t in tile(t) }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .reportFrame("tiles:\(c.project)")
                }
                ciCard
                baseTests
                ciSetupButton
                releases
            }
            .padding(theme.spacing)
            .frame(maxWidth: .infinity, alignment: .topLeading)
            .background(theme.projectBackground(c.tone))
            if c.showExpress || c.showPause || model.placement(.project(c.project)) != nil {
                controls
                    .padding(theme.spacing)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(theme.projectBand(c.tone, active: c.active))
                    .reportFrame("band")
            }
        }
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .clipShape(RoundedRectangle(cornerRadius: 8))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.muted.opacity(0.3)))
        // A double-click anywhere on the card shows only this project; the inner buttons keep
        // their own single click, and a single click on empty space does nothing.
        .contentShape(Rectangle())
        .onTapGesture(count: 2) { model.showProject(c.project) }
        .hint("Double-click to show only this project")
        .reportFrame("card:\(c.project)")
        .coordinateSpace(name: "layout-frames")
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("project-card:\(c.project)")
        .accessibilityValue(String(describing: c.tone))
    }

    /// One red problem: its line on the left (it still opens what it opened), what to do about it
    /// on the right (task 3293).
    private func problemRow(_ p: ProjectProblemRow) -> some View {
        let control = model.problemControl(project: content.project, p)
        return HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
            Button { model.openHealth(p.open) } label: {
                Text(p.line).font(theme.body(.semibold)).foregroundStyle(theme.attention)
                    .multilineTextAlignment(.leading)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .touchTarget()
                    .reportFrame("problem:\(p.key)")
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("project-card:problem:\(content.project):\(p.key)")
            problemControl(p, control)
        }
    }

    @ViewBuilder
    private func problemControl(_ p: ProjectProblemRow, _ control: ProblemControl) -> some View {
        let id = "project-card:problem-control:\(content.project):\(p.key)"
        switch control {
        case .fix:
            if model.canAct {
                Button("Fix") { model.fixProblem(project: content.project, key: p.key) }
                    .buttonStyle(.bordered).touchControl()
                    .reportFrame("fix:\(p.key)")
                    .hint("Start a diagnosis of this problem with the strongest agent")
                    .accessibilityIdentifier(id)
            }
        case .makeFixes(let d):
            Button("Make fixes") { model.openProblemSheet(project: content.project, key: p.key, diagnosis: d) }
                .buttonStyle(.borderedProminent).touchControl()
                .reportFrame("make-fixes:\(p.key)")
                .accessibilityIdentifier(id)
        case .diagnosing, .fixing:
            if let a = model.problemAddress(project: content.project, p) {
                Button { model.openHealth(a) } label: {
                    Text(control.label).font(theme.small(.semibold)).foregroundStyle(theme.accent).underline()
                        .touchTarget()
                        .reportFrame("diagnosing:\(p.key)")
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier(id)
            } else {
                Text(control.label).font(theme.small(.semibold)).foregroundStyle(theme.muted)
                    .accessibilityIdentifier(id)
            }
        }
    }

    /// The CI card: a status dot, the word, the commit and its age, and a link to the run. Red only
    /// for a red CI; "No CI configured" and the setup words are muted, with no link.
    private var ciCard: some View {
        let ci = content.ci
        return VStack(alignment: .leading, spacing: 2) {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: theme.spacingSmall) {
                ciStatus(ci)
                ciLink(ci)
            }
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: theme.spacingSmall) { ciStatus(ci) }
                ciLink(ci)
            }
        }
        if !ci.fullLine.isEmpty {
            // The link beside the line, or under it where the two do not fit: the link's own
            // width must never widen the card.
            ViewThatFits(in: .horizontal) {
                HStack(spacing: theme.spacingSmall) {
                    ciFullText(ci).frame(minWidth: 80, idealWidth: 80, maxWidth: .infinity, alignment: .leading)
                    ciFullLink(ci).fixedSize()
                }
                VStack(alignment: .leading, spacing: 2) {
                    ciFullText(ci)
                    ciFullLink(ci)
                }
            }
        }
        }
        .padding(theme.spacingSmall)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(ci.tone.redBackground ? theme.ciRedBackground : ci.tone == .warn ? theme.projectWarn : theme.surface))
        .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(ci.tone.redBackground ? theme.ciRed : ci.tone == .warn ? theme.slow : theme.border))
        .hint(ci.line)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("project-card:ci:\(content.project)")
        .accessibilityValue(String(describing: ci.tone))
    }

    /// Under the CI card (#4842): the flaky tests in the warning colour, then the fixed tests
    /// still being confirmed, muted. Neither colours the card.
    @ViewBuilder
    private var baseTests: some View {
        let p = content.project
        if content.flakyLine != nil || content.confirmingLine != nil {
            VStack(alignment: .leading, spacing: 2) {
                if let main = content.mainTests {
                    Text(main).font(theme.small(.semibold))
                }
                if let line = content.flakyLine {
                    FlakyLine(model: model, project: p, line: line, tests: content.flakyTests,
                              font: theme.small(.semibold))
                        .accessibilityIdentifier("project-card:flaky:\(p)")
                }
                if let line = content.confirmingLine {
                    Text(line).font(theme.small()).foregroundStyle(theme.muted)
                        .fixedSize(horizontal: false, vertical: true)
                        .accessibilityIdentifier("project-card:confirming:\(p)")
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .reportFrame("base-tests:\(p)")
        }
    }

    private func ciFullText(_ ci: CiCardContent) -> some View {
        Text(ci.fullLine).font(theme.small())
            .foregroundStyle(ci.fullTone.redBackground ? theme.ciRed : ci.fullTone == .warn ? theme.slow : theme.ciMuted)
            .accessibilityIdentifier("project-card:ci-full:\(content.project)")
    }

    @ViewBuilder
    private func ciFullLink(_ ci: CiCardContent) -> some View {
        if let url = ci.fullLink {
            Link(destination: url) { Text(CiCardContent.linkTitle).touchTarget().reportFrame("ci-full-link:\(content.project)") }
                .font(theme.small())
        }
    }

    @ViewBuilder
    private func ciStatus(_ ci: CiCardContent) -> some View {
        if ci.tone == .none {
            Text(ci.word).font(theme.small()).foregroundStyle(theme.ciMuted)
        } else {
            Circle().fill(theme.ciDot(ci.tone)).frame(width: 10, height: 10)
            Text(ci.word).font(theme.small(.semibold))
            if !ci.sha.isEmpty { Text(ci.sha).font(theme.small()).foregroundStyle(theme.ciMuted) }
            if !ci.age.isEmpty { Text(ci.age).font(theme.small()).foregroundStyle(theme.ciMuted) }
        }
    }

    @ViewBuilder
    private func ciLink(_ ci: CiCardContent) -> some View {
        if ci.tone != .none, let url = ci.link {
            Link(destination: url) { Text(CiCardContent.linkTitle).touchTarget().reportFrame("ci-link:\(content.project)") }
                .font(theme.small())
                .accessibilityIdentifier("project-card:ci-link:\(content.project)")
        }
    }

    /// Under the CI card: "Set up CI", or "Open chat" while it is being set up (task 4598).
    @ViewBuilder
    private var ciSetupButton: some View {
        let p = content.project
        switch content.ci.button {
        case .setUp:
            Button("Set up CI") { model.askCiSetup(project: p, hasWorkflow: content.ci.hasWorkflow) }
                .buttonStyle(.bordered).touchControl()
                .reportFrame("ci-setup:\(p)")
                .accessibilityIdentifier(CiCardContent.setUpId(p))
        case .openChat:
            Button("Open chat") { model.openCiSetupChat(project: p) }
                .buttonStyle(.bordered).touchControl()
                .reportFrame("ci-setup:\(p)")
                .accessibilityIdentifier(CiCardContent.openChatId(p))
        case nil:
            EmptyView()
        }
    }

    private func tile(_ t: ProjectTile) -> some View {
        Button { model.openProjectState(content.project, state: t.state) } label: {
            HStack(spacing: theme.spacingSmall) {
                StateIcon(state: t.state)
                Text("\(t.count)").font(theme.body(.semibold))
                    .foregroundStyle(t.wantsYou ? theme.attention : theme.text)
            }
            .padding(.horizontal, theme.spacingSmall)
            .frame(minHeight: theme.tileHeight / 2)
            .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
            .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(t.wantsYou ? theme.attention : theme.border))
            .touchTarget()
        }
        .buttonStyle(.plain)
        .hint("\(t.count) \(t.label)")
        .accessibilityLabel("\(t.count) \(t.label)")
        .accessibilityIdentifier("project-card:tile:\(content.project):\(t.state)")
        .reportFrame("tile:\(content.project):\(t.state)")
    }

    private var releases: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Button { model.openProjectReleases(content.project) } label: {
                Text("Releases ›").font(theme.body(.semibold))
                    .touchTarget()
                    .reportFrame("releases:\(content.project)")
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("project-card:releases:\(content.project)")
            if !content.releaseProgress.isEmpty {
                Text("Building " + content.releaseProgress).font(theme.small()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("project-card:release-progress:\(content.project)")
            } else if !content.releaseLatest.isEmpty {
                Text("Latest " + content.releaseLatest).font(theme.small()).foregroundStyle(theme.muted)
            }
            if content.releasesLoading {
                Text("Loading…").font(theme.small()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("project-card:release-loading:\(content.project)")
            }
            if content.setUpReleases && model.canAct && features.releaseActions {
                Button("Set up releases") { model.openReleaseSetup(project: content.project) }
                    .buttonStyle(.bordered).touchControl()
                    .reportFrame("setup-releases:\(content.project)")
                    .accessibilityIdentifier("project-card:setup-releases:\(content.project)")
            }
        }
    }

    private var controls: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            PlacementControl(model: model, scope: .project(content.project), stacked: true)
            if content.showExpress || content.showPause {
                HStack(spacing: theme.spacing) {
                    if content.showPause {
                        Button(content.pauseLabel) { pausing = true }
                            .buttonStyle(.bordered).touchControl()
                            .reportFrame("pause")
                            .accessibilityIdentifier("project-card:pause:\(content.project)")
                            .confirmationDialog(content.pauseConfirm, isPresented: $pausing, titleVisibility: .visible) {
                                Button(content.pauseLabel) { model.togglePause(project: content.project, paused: content.paused) }
                                Button("Cancel", role: .cancel) {}
                            }
                    }
                    Spacer(minLength: 0)
                    if content.showExpress {
                        Button(content.expressLabel) {
                            if model.landingCard(content.project).flatMap({ model.activeTestingPause($0) }) != nil {
                                model.askResumeTesting(project: content.project)
                            } else if let card { model.askExpress(card: card) } else { model.askExpress(project: content.project) }
                        }
                        .buttonStyle(.bordered).touchControl()
                        .reportFrame("express")
                        .accessibilityIdentifier("express:\(content.project)")
                        .help("Land tasks now or pause testing")
                    }
                }
            }
        }
    }
}

extension View {
    /// The confirmation that starts a CI setup chat.
    func ciSetupDialog(_ model: MonitorModel) -> some View {
        confirmationDialog(
            model.ciSetupAsk?.text ?? "",
            isPresented: Binding(get: { model.ciSetupAsk != nil }, set: { if !$0 { model.ciSetupAsk = nil } }),
            titleVisibility: .visible
        ) {
            Button("Yes") { model.confirmCiSetup(true) }.accessibilityIdentifier("ci-setup-yes")
            Button("No", role: .cancel) { model.confirmCiSetup(false) }.accessibilityIdentifier("ci-setup-no")
        }
    }

    /// The confirmation that starts a release setup chat, for a page other than Releases.
    func releaseSetupDialog(_ model: MonitorModel) -> some View {
        confirmationDialog(
            model.releaseSetupAsk.map { Releases.confirmSetupText($0) } ?? "",
            isPresented: Binding(get: { model.releaseSetupAsk != nil }, set: { if !$0 { model.releaseSetupAsk = nil } }),
            titleVisibility: .visible
        ) {
            Button("Yes") { model.confirmReleaseSetup(true) }.accessibilityIdentifier("releases-setup-yes")
            Button("No", role: .cancel) { model.confirmReleaseSetup(false) }.accessibilityIdentifier("releases-setup-no")
        }
    }
}
