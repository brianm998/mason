// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The Releases page (#1691): one card per train of every project (or the selected one), then a Not set up card, laid out like the
/// Landing page. `readOnly` is the phone's view: no Release now and no gear.
struct ReleasesPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var readOnly: Bool?
    @Environment(\.features) private var features
    private var isReadOnly: Bool { features.releasesReadOnly(override: readOnly) }

    var body: some View {
        let ask = model.releaseSetupAsk
        return VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Releases").font(theme.title()).padding([.horizontal, .top], theme.spacingLarge)
            let views = Releases.projectViews(model.releases, selected: model.project)
            let cards = Releases.cards(views)
            let unconfigured = Releases.unconfigured(views)
            ForEach(views.filter { !$0.problem.isEmpty }, id: \.project) { v in
                Text(v.problem).font(theme.body()).foregroundStyle(theme.attention)
                    .padding(.horizontal, theme.spacingLarge)
            }
            if model.releases == nil {
                ViewLoadingView(model: model, page: .releases).padding(.horizontal, theme.spacingLarge)
            }
            // The night across every project; the phone's read-only page has no card yet.
            if !isReadOnly, let v = model.releases, v.hasNight {
                ViewThatFits(in: .vertical) {
                    TonightCard(model: model, night: v.night)
                    ScrollView { TonightCard(model: model, night: v.night) }
                }
                .frame(maxHeight: CGFloat(LandingCards.initialWidth))
                .padding([.horizontal, .top], theme.spacingLarge)
            }
            ScrollView(.horizontal) {
                HStack(alignment: .top, spacing: theme.spacingLarge) {
                    ForEach(cards, id: \.train.name) { c in
                        card(Releases.cardId(c.project)) {
                            ReleasesCard(model: model, project: c.project, train: c.train, readOnly: isReadOnly)
                        }
                    }
                    if !unconfigured.isEmpty {
                        card(Releases.unconfiguredCardId) {
                            UnconfiguredCard(model: model, entries: unconfigured, readOnly: isReadOnly)
                        }
                    }
                }
                .padding(theme.spacingLarge)
            }
        }
        .sheet(isPresented: Binding(get: { model.releaseSettingsOpen }, set: { model.releaseSettingsOpen = $0 })) {
            ReleaseSettingsSheet(model: model)
        }
        .releaseDialogSheet(model)
        .releasePlanSheet(model)
        .confirmationDialog(
            ask.map { Releases.confirmSetupText($0) } ?? "",
            isPresented: Binding(get: { model.releaseSetupAsk != nil }, set: { if !$0 { model.releaseSetupAsk = nil } }),
            titleVisibility: .visible
        ) {
            Button("Yes") { model.confirmReleaseSetup(true) }.accessibilityIdentifier("releases-setup-yes")
            Button("No", role: .cancel) { model.confirmReleaseSetup(false) }.accessibilityIdentifier("releases-setup-no")
        }
    }
}

extension ReleasesPage {
    fileprivate func card<C: View>(_ id: String, @ViewBuilder _ content: () -> C) -> some View {
        ScrollView {
            content().padding(theme.spacing).frame(maxWidth: .infinity, alignment: .topLeading)
        }
        .frame(width: CGFloat(LandingCards.initialWidth))
        .background(RoundedRectangle(cornerRadius: 8).fill(theme.accent.opacity(0.06)))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.muted.opacity(0.3)))
        .accessibilityIdentifier(id)
    }
}

/// Tonight (task 4299): the night's order, one row per train, then what became of last night.
struct TonightCard: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let night: Mason_V1_ReleaseNight

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Tonight").font(theme.title())
            line(night.heading, theme.small(), theme.muted)
            if !night.note.isEmpty { line(night.note, theme.small(), theme.attention) }
            if night.rows.isEmpty { line("Nothing to build.", theme.body(), theme.muted) }
            ForEach(night.rows, id: \.position) { r in row(r) }
            if let answer = model.releaseNightAnswer, !answer.isEmpty {
                line(answer, theme.small(), theme.attention).accessibilityIdentifier(Releases.tonightAnswerId)
            }
            if !night.lastNight.isEmpty {
                Text("Last night").font(theme.body(.semibold))
                ForEach(Array(night.lastNight.enumerated()), id: \.offset) { _, l in line(l, theme.small(), theme.muted) }
            }
        }
        .padding(theme.spacing)
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .background(RoundedRectangle(cornerRadius: 8).fill(theme.accent.opacity(0.06)))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.muted.opacity(0.3)))
        .accessibilityIdentifier(Releases.tonightCardId)
    }

    /// Text that wraps instead of widening the card.
    private func line(_ text: String, _ font: Font, _ color: Color) -> some View {
        Text(text).font(font).foregroundStyle(color).fixedSize(horizontal: false, vertical: true)
    }

    private func row(_ r: Mason_V1_ReleaseNightRow) -> some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Text(Releases.nightRowText(r)).font(theme.body(.semibold)).fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier(Releases.nightRowId(r))
            line(r.reason, theme.small(), theme.muted)
            if r.controls {
                // Below the reason, and wrapping, so that no reason or text size pushes them out.
                WrapLayout(spacing: theme.spacing) {
                    button("First tonight", "first", r.project, enabled: true)
                    button("Skip tonight", "skip", r.project, enabled: true)
                    button("Undo", "clear", r.project, enabled: !r.request.isEmpty)
                }
            }
        }
    }

    private func button(_ title: String, _ what: String, _ project: String, enabled: Bool) -> some View {
        Button(title) { model.askTonight(what, project: project) }
            .disabled(!enabled || !model.canAct)
            .accessibilityIdentifier(Releases.nightButtonId(what, project))
    }
}

/// The final card: every project with no release train, each with its Set up release button (or,
/// while a setup runs, its progress and Open chat). Read-only: the names alone.
struct UnconfiguredCard: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let entries: [(project: String, train: Mason_V1_TrainReleases)]
    let readOnly: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(Releases.unconfiguredTitle).font(theme.title())
            ForEach(entries, id: \.project) { e in
                VStack(alignment: .leading, spacing: theme.spacingSmall) {
                    HStack {
                        Text(e.project).font(theme.body(.semibold))
                        Spacer(minLength: 0)
                        if e.train.setup == .setupSettingUp {
                            Text(Releases.statusText(e.train.setup)).font(theme.small()).foregroundStyle(theme.muted)
                        } else if !readOnly {
                            Button("Set up release") { model.openReleaseSetup(project: e.project) }
                                .disabled(!model.canAct)
                                .accessibilityIdentifier(Releases.setupButtonId(e.project))
                        }
                    }
                    if e.train.setup == .setupSettingUp {
                        ForEach(Releases.setupProgress(e.train), id: \.step) { item in
                            Text("\(item.state == "done" ? "✓" : item.state == "doing" ? "…" : "·") \(item.step)")
                                .font(theme.small()).foregroundStyle(item.state == "pending" ? theme.muted : theme.accent)
                        }
                        .accessibilityIdentifier(Releases.setupProgressId(e.project))
                        if !readOnly {
                            Button("Open chat") { model.openReleaseSetupChat(project: e.project) }
                                .accessibilityIdentifier(Releases.setupOpenId(e.project))
                        }
                    }
                }
            }
        }
    }
}

/// One train: counts, last public build, drafts, next build, triggers, Release now and the gear.
struct ReleasesCard: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let project: String
    let train: Mason_V1_TrainReleases
    let readOnly: Bool
    @State private var open: String? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            HStack {
                Text(project).font(theme.title())
                if train.name != project && !train.name.isEmpty { Text(train.name).font(theme.body()).foregroundStyle(theme.muted) }
                Spacer(minLength: 0)
                if !readOnly { gear }
            }
            if train.setup != .setupConfigured {
                Text(Releases.statusText(train.setup)).font(theme.body()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("releases:setup:\(project)")
                if train.setup == .setupSettingUp { settingUp }
                downloads
            } else {
                if train.hasFailure { failure(train.failure) }
                if let b = Releases.buildingLine(train) {
                    Text(b).font(theme.body(.semibold)).accessibilityIdentifier("releases:building:\(project)")
                }
                if !train.problem.isEmpty {
                    Text(train.problem).font(theme.body()).foregroundStyle(theme.attention)
                }
                counts
                Button { if train.hasLastPublic { model.go(.release(train.lastPublic.id)) } } label: {
                    Text(Releases.publicText(train)).font(theme.body())
                }
                .buttonStyle(.plain).disabled(!train.hasLastPublic || train.lastPublic.id == 0)
                .accessibilityIdentifier("releases:public:\(project)")
                downloads
                drafts
                if !Releases.nextText(train).isEmpty {
                    Text(Releases.nextText(train)).font(theme.body()).accessibilityIdentifier("releases:next:\(project)")
                }
                if !train.triggers.isEmpty {
                    Text("Triggers: " + train.triggers.joined(separator: ", ")).font(theme.small()).foregroundStyle(theme.muted)
                        .accessibilityIdentifier("releases:triggers:\(project)")
                }
                // With a failure line above, the daemon's outlook would only say it again.
                if !train.outlook.isEmpty && !train.hasFailure { Text(train.outlook).font(theme.small()).foregroundStyle(theme.muted) }
                if !readOnly { releaseNow }
            }
        }
    }

    /// The open failure (#3758): the alert's words and what shipped; a click opens the build.
    private func failure(_ f: Mason_V1_ReleaseFailure) -> some View {
        Button { model.go(.release(f.build.id)) } label: {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Text(f.line).font(theme.body(.semibold))
                Text(Releases.shippedText(f)).font(theme.small())
            }
            .foregroundStyle(Releases.isWarning(f) ? theme.slow : theme.attention)
            .multilineTextAlignment(.leading)
            .fixedSize(horizontal: false, vertical: true)
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier(Releases.failureId(project))
    }

    /// The setup's progress and the way into its chat (#1692).
    private var settingUp: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            ForEach(Releases.setupProgress(train), id: \.step) { item in
                Text("\(item.state == "done" ? "✓" : item.state == "doing" ? "…" : "·") \(item.step)")
                    .font(theme.small()).foregroundStyle(item.state == "pending" ? theme.muted : theme.accent)
            }
            .accessibilityIdentifier(Releases.setupProgressId(project))
            if !readOnly {
                Button("Open chat") { model.openReleaseSetupChat(project: project) }
                    .accessibilityIdentifier(Releases.setupOpenId(project))
            }
        }
    }

    /// The downloads line (D5): text, "tracking since" while the history is short, and a 30-day
    /// sparkline (not on the phone). The click opens the Downloads page (D6).
    @ViewBuilder private var downloads: some View {
        if let text = ReleaseDownloads.line(train) {
            let d = train.downloads
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Button { model.go(.downloads) } label: { Text(text).font(theme.body()) }
                    .buttonStyle(.plain).disabled(!ReleaseDownloads.downloadsOpenEnabled)
                    .help(ReleaseDownloads.asOfText(d))
                    .accessibilityIdentifier(ReleaseDownloads.lineId(project))
                if let t = ReleaseDownloads.trackingLine(d) {
                    Text(t).font(theme.small()).foregroundStyle(theme.muted)
                        .accessibilityIdentifier(ReleaseDownloads.trackingId(project))
                }
                if !readOnly && d.total > 0 {
                    DownloadsSparkline(values: d.daily30)
                        .help(ReleaseDownloads.asOfText(d))
                        .accessibilityIdentifier(ReleaseDownloads.sparkId(project))
                }
            }
        }
    }

    private var gear: some View {
        let g = Releases.gear(train.setup)
        return Button { model.openReleaseSetup(train.setup, project: project) } label: { Image(systemName: "gearshape") }
            .buttonStyle(.plain).disabled(!g.enabled)
            .accessibilityLabel(g.label)
            .accessibilityIdentifier(Releases.gearId(project))
    }

    private var releaseNow: some View {
        let r = Releases.releaseNow(train)
        return VStack(alignment: .leading, spacing: theme.spacingSmall) {
            HStack {
                Button("Release now") { model.openReleaseDialog(train: train) }.disabled(!r.enabled || !model.canAct)
                    .accessibilityIdentifier("releases-now:\(project)")
                Button("Build when these land…") { model.openReleasePlan(train: train.name) }.disabled(!model.canAct)
                    .accessibilityIdentifier("releases-plan:\(project)")
            }
            if !r.enabled && !r.reason.isEmpty {
                Text(r.reason).font(theme.small()).foregroundStyle(theme.muted)
            } else if let why = ReleaseDialog.disabledReason(canAct: model.canAct) {
                Text(why).font(theme.small()).foregroundStyle(theme.muted)
            }
        }
    }

    @ViewBuilder private var drafts: some View {
        if train.drafts.count > 0 {
            Text("\(Releases.draftsText(train) ?? ""), newest \(train.drafts.newestVersion) (b\(train.drafts.newestBuild)): publish on GitHub")
                .font(theme.body()).accessibilityIdentifier("releases:drafts:\(project)")
        } else {
            Text("No drafts").font(theme.small()).foregroundStyle(theme.muted)
        }
    }

    @ViewBuilder private var counts: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            ForEach(Releases.countKinds(train.counts), id: \.kind) { k in
                Button { open = open == k.kind ? nil : k.kind } label: {
                    Text("\(k.n) \(k.title)").font(theme.body())
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier(Releases.countsId(k.kind, project))
                if open == k.kind {
                    Text("The list is not in the view yet.").font(theme.small()).foregroundStyle(theme.muted)
                        .padding(.leading, theme.spacingLarge)
                }
            }
            Button { open = open == "not-counted" ? nil : "not-counted" } label: {
                Text("\(train.superseded) not counted").font(theme.small()).foregroundStyle(theme.muted)
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier(Releases.countsId("not-counted", project))
            if open == "not-counted" {
                Text("The list is not in the view yet.").font(theme.small()).foregroundStyle(theme.muted)
                    .padding(.leading, theme.spacingLarge)
            }
        }
    }
}

/// A small line of the last 30 days' downloads, drawn with a Canvas like the CPU chart.
struct DownloadsSparkline: View {
    @Environment(\.theme) var theme
    let values: [UInt32]

    var body: some View {
        Canvas { ctx, size in
            let pts = GraphLayout.sparkline(values, width: size.width, height: size.height - 2)
            guard let first = pts.first else { return }
            var path = Path()
            path.move(to: CGPoint(x: first.x, y: first.y + 1))
            for p in pts.dropFirst() { path.addLine(to: CGPoint(x: p.x, y: p.y + 1)) }
            ctx.stroke(path, with: .color(theme.accent), lineWidth: 1.5)
        }
        .frame(height: theme.cell * 2)
        .accessibilityElement(children: .ignore)
    }
}
