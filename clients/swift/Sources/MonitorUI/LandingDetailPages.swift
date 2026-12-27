// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// Everything the daemon knows about one batch, refreshed while the batch is live (#1571).
struct LandingBatchPage: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let id: UInt64
    /// The phone: Split, Suites, Phases and Commits sit behind a disclosure.
    var compact = false

    private var detail: Mason_V1_BatchDetail? {
        model.landingPages.detail.flatMap { $0.batch.id == id ? $0 : nil }
    }

    var body: some View {
        RestoringScroll(model: model, ready: detail != nil) {
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                Button("Back") { model.goBack() }.accessibilityIdentifier("landing-batch-back")
                if let d = detail { content(d) }
                else if let e = model.landingPages.detailError { Text(e).font(theme.body()).foregroundStyle(theme.attention) }
                else { Text(LandingPages.loadingText(id)).font(theme.body()).foregroundStyle(theme.muted) }
            }
            .padding(theme.spacingLarge)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityIdentifier("landing-batch-page")
        .task(id: id) {
            while !Task.isCancelled {
                model.loadBatch(id)
                try? await Task.sleep(nanoseconds: 3_000_000_000)
                if !LandingPages.isLive(detail) { break }
            }
        }
    }

    @ViewBuilder private func content(_ d: Mason_V1_BatchDetail) -> some View {
        let b = d.batch
        let color = batchSeverityColor(b.severity, theme)
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(LandingPages.headline(d)).font(theme.title()).foregroundStyle(color)
            if b.steps.isEmpty && !b.severityReason.isEmpty && b.severity != "ok" {
                Text("\(b.severity): \(b.severityReason)").font(theme.body()).foregroundStyle(color)
            }
            if b.running && b.steps.isEmpty { Text(LandingCardText.timing(b)).font(theme.body()).foregroundStyle(theme.muted) }
            if b.running { LandingStepStripView(batch: b, compact: compact, epoch: model.landingPages.detailEpoch) }
            if b.lastProgressMs > 0 {
                Text("Nothing reported for \(LandingCardText.duration(b.lastProgressMs))").font(theme.small()).foregroundStyle(theme.muted)
            }
            ForEach(ConflictPlan.batchLines(b), id: \.self) { l in
                LinkedText(model: model, text: l, font: theme.body(), color: theme.muted)
            }
            let w = LandingPages.waiting(d)
            if !w.isEmpty { Text(w).font(theme.body()) }
        }
        LandingBatchStepsSection(steps: Array(d.steps))
        LandingRedTestsSection(tests: Array(d.redTests))
        LandingSuiteRunsSection(runs: Array(d.suiteRuns))
        section("Tasks") {
            ForEach(d.members, id: \.task) { m in
                TaskLink(title: LandingPages.memberText(m), font: theme.body()) { model.go(.task(m.task)) }
            }
        }
        let tree = LandingPages.splitTree(d.splits)
        if !tree.isEmpty {
            section("Split", folded: true) {
                ForEach(tree, id: \.index) { r in
                    LinkedText(model: model, text: r.text, font: theme.body()).padding(.leading, CGFloat(r.depth) * theme.spacingLarge)
                        .accessibilityIdentifier("split-row:\(r.index)")
                }
            }
        }
        if !b.suites.isEmpty {
            section("Suites", folded: true) {
                ForEach(b.suites, id: \.name) { s in SuiteLine(suite: s, font: theme.body()) }
            }
        }
        if b.hasCi {
            section("CI") {
                ForEach(b.ci.workflows, id: \.workflow) { wf in
                    Text(batchCiText(.with { $0.workflows = [wf] }).replacingOccurrences(of: "CI: ", with: ""))
                        .font(theme.body()).foregroundStyle(wf.failed > 0 ? theme.attention : theme.text)
                }
                if let c = GithubLinks.ci(b.ci) { GithubWebLink(link: c) }
            }
        }
        let live = GithubLinks.batch(b)
        let all = GithubLinks.all(Array(d.githubLinks))
        if !all.isEmpty || !live.isEmpty {
            section("GitHub") { GithubLinkList(links: all.isEmpty ? live : all) }
        }
        if !d.note.isEmpty || !b.note.isEmpty {
            section("Notes") { Text(d.note.isEmpty ? b.note : d.note).font(theme.body()) }
        }
        if !d.baseTip.isEmpty || !d.head.isEmpty {
            section("Commits", folded: true) {
                if !d.baseTip.isEmpty { Text("Base \(d.baseTip)").font(theme.small()).foregroundStyle(theme.muted) }
                if !d.head.isEmpty { Text("Head \(d.head)").font(theme.small()).foregroundStyle(theme.muted) }
            }
        }
    }

    @ViewBuilder private func section<C: View>(_ title: String, folded: Bool = false, @ViewBuilder _ c: () -> C) -> some View {
        if compact && folded {
            let inner = c()
            DisclosureGroup {
                VStack(alignment: .leading, spacing: theme.spacingSmall) { inner }
                    .frame(maxWidth: .infinity, alignment: .leading)
            } label: {
                Text(title).font(theme.body(.semibold))
            }
        } else {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Text(title).font(theme.body(.semibold))
                c()
            }
        }
    }
}

/// Every batch of a project, newest first, loaded a page at a time.
struct LandingHistoryPage: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let project: String
    var compact = false

    private func color(_ h: Mason_V1_BatchHistoryLine) -> Color {
        switch LandingPages.outcomeClass(h) {
        case "good": return theme.ok
        case "bad": return theme.attention
        default: return theme.text
        }
    }

    var body: some View {
        RestoringScroll(model: model, ready: model.landingPages.historyLoaded) {
            VStack(alignment: .leading, spacing: theme.spacing) {
                Button("Back") { model.goBack() }
                Text("\(project) batches").font(theme.title())
                let s = model.landingPages
                let now = model.daemonNow()
                if let e = s.historyError { Text(e).font(theme.body()).foregroundStyle(theme.attention) }
                if s.historyLoaded && s.history.isEmpty && s.historyError == nil {
                    Text("No batch has run for \(project) yet.").font(theme.body()).foregroundStyle(theme.muted)
                }
                ForEach(s.history, id: \.id) { h in
                    Button { model.go(.landingBatch(h.id)) } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(LandingPages.historyHead(h)).font(theme.body(.semibold)).foregroundStyle(color(h))
                            Text("\(LandingPages.countsText(h)) · started \(Format.duration(ms: now > h.startedMs ? now - h.startedMs : 0)) ago · \(LandingPages.durationText(h, now: now))")
                                .font(theme.small()).foregroundStyle(theme.muted)
                        }
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("history-row:\(h.id)")
                }
                if s.historyLoading { Text("Loading…").font(theme.small()).foregroundStyle(theme.muted) }
                if s.canLoadMore {
                    Button("Load older") { model.loadMoreHistory() }.accessibilityIdentifier("history-more")
                }
            }
            .padding(theme.spacingLarge)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityIdentifier("landing-history-page")
        .task(id: project) { if model.landingPages.historyProject != project || !model.landingPages.historyLoaded { model.loadHistory(project) } }
    }
}

/// A project's unresolved debts, each with Pay now and (owner only) Waive.
struct LandingDebtsPage: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let project: String
    /// The phone: the waive confirmation stacks instead of sitting in one row.
    var compact = false

    var body: some View {
        RestoringScroll(model: model, ready: model.landingPages.debts != nil) {
            VStack(alignment: .leading, spacing: theme.spacing) {
                Button("Back") { model.goBack() }
                Text("\(project) debts").font(theme.title())
                if let n = model.landingPages.debtNotice { Text(n).font(theme.body()).foregroundStyle(theme.muted) }
                if let ds = model.landingPages.debts {
                    if ds.isEmpty { Text(LandingPages.nothingOwed(project)).font(theme.body()).foregroundStyle(theme.muted) }
                    ForEach(ds, id: \.id) { d in row(d) }
                } else {
                    Text("Loading…").font(theme.body()).foregroundStyle(theme.muted)
                }
            }
            .padding(theme.spacingLarge)
            .frame(maxWidth: .infinity, alignment: .leading)
        }
        .accessibilityIdentifier("landing-debts-page")
        .task(id: project) {
            while !Task.isCancelled {
                model.loadDebts(project)
                try? await Task.sleep(nanoseconds: 5_000_000_000)
            }
        }
    }

    @ViewBuilder private func row(_ d: Mason_V1_DebtLine) -> some View {
        let actions = LandingPages.debtActions(canAct: model.canAct, isOwner: model.isOwner)
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            LinkedText(model: model, text: LandingPages.debtRow(d, now: model.daemonNow()), font: theme.body(),
                       color: d.state == "failed last attempt" ? theme.attention : theme.text)
            TaskLink(title: "Task #\(d.task)", font: theme.small()) { model.go(.task(d.task)) }
            HStack(spacing: theme.spacing) {
                if actions.contains("pay") {
                    Button("Pay now") { model.payDebt(d.id) }.accessibilityIdentifier("debt-pay:\(d.id)")
                }
                if actions.contains("waive") {
                    Button("Waive") { model.landingPages.waiveAsk = d.id; model.landingPages.waiveReason = "" }
                        .accessibilityIdentifier("debt-waive:\(d.id)")
                }
            }
            if model.landingPages.waiveAsk == d.id {
                let reason = Binding(get: { model.landingPages.waiveReason }, set: { model.landingPages.waiveReason = $0 })
                TextField("Why is this not owed?", text: reason).textFieldStyle(.roundedBorder)
                let confirm = LandingPages.waiveConfirm(d, reason: model.landingPages.waiveReason)
                let words = Text(confirm.isEmpty ? "A reason is required." : confirm).font(theme.small()).foregroundStyle(theme.muted)
                let buttons = Group {
                    Button("Confirm waive") { model.waiveDebt(d.id, reason: model.landingPages.waiveReason) }
                        .disabled(confirm.isEmpty)
                    Button("Cancel") { model.landingPages.waiveAsk = nil }
                }
                if compact {
                    VStack(alignment: .leading, spacing: theme.spacingSmall) {
                        words.fixedSize(horizontal: false, vertical: true)
                        HStack(spacing: theme.spacing) { buttons }
                    }
                } else {
                    HStack { words; buttons }
                }
            }
            Divider()
        }
    }
}
