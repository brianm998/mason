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
        GeometryReader { g in
            let wide = LandingPages.isWideBatchPage(width: Double(g.size.width), compact: compact)
            RestoringScroll(model: model, ready: detail != nil) {
                VStack(alignment: .leading, spacing: theme.spacingLarge) {
                    Button("Back") { model.goBack() }.accessibilityIdentifier("landing-batch-back")
                    if let d = detail {
                        LandingBatchContent(model: model, detail: d, width: g.size.width - 2 * theme.spacingLarge,
                                            wide: wide, compact: compact)
                    } else if let e = model.landingPages.detailError {
                        Text(e).font(theme.body()).foregroundStyle(theme.attention)
                    } else {
                        Text(LandingPages.loadingText(id)).font(theme.body()).foregroundStyle(theme.muted)
                    }
                }
                .padding(theme.spacingLarge)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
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
}

/// The batch page below its Back button (#4281): the header and step strip across the page, then
/// what is going on beside the record when `wide`, else one column. `LandingPages` decides which
/// sections there are and what they say.
struct LandingBatchContent: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let detail: Mason_V1_BatchDetail
    /// The room the content has.
    let width: CGFloat
    let wide: Bool
    /// The phone.
    var compact = false

    var body: some View {
        let sections = LandingPages.batchSections(detail)
        let columns = LandingPages.batchColumns(sections, wide: wide)
        let columnWidth = columns.right.isEmpty ? width : (width - theme.spacingLarge) / 2
        VStack(alignment: .leading, spacing: theme.spacingLarge) {
            header
            if sections.contains(.steps) { stepStrip }
            HStack(alignment: .top, spacing: theme.spacingLarge) {
                column(columns.left, width: columnWidth)
                if !columns.right.isEmpty { column(columns.right, width: columnWidth) }
            }
        }
        .frame(width: max(0, width), alignment: .leading)
    }

    private func column(_ sections: [LandingPages.BatchSection], width: CGFloat) -> some View {
        VStack(alignment: .leading, spacing: theme.spacingLarge) {
            ForEach(sections, id: \.self) { s in content(s) }
        }
        .frame(width: max(0, width), alignment: .topLeading)
        .environment(\.landingInnerWidth, Double(max(0, width)))
        .environment(\.landingCompact, compact)
    }

    private var header: some View {
        let h = LandingPages.batchHeader(detail)
        let color = batchSeverityColor(detail.batch.severity, theme)
        return VStack(alignment: .leading, spacing: theme.spacingSmall) {
            HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
                wrapped(h.title, theme.title(), color)
                Spacer(minLength: 0)
                ExpressButton(model: model, project: detail.batch.project)
            }
            wrapped(h.text, theme.body(), color)
            if let p = h.progress {
                StepBar(fraction: p).accessibilityIdentifier("batch-progress:\(detail.batch.id)")
            }
            if !h.eta.isEmpty {
                wrapped(h.eta, theme.body(), theme.muted).accessibilityIdentifier("batch-eta:\(detail.batch.id)")
            }
            if !h.reason.isEmpty { wrapped(h.reason, theme.body(), color) }
        }
    }

    @ViewBuilder private var stepStrip: some View {
        let b = detail.batch
        if b.steps.isEmpty {
            wrapped(LandingCardText.timing(b), theme.body(), theme.muted)
        } else {
            LandingStepStripView(batch: b, compact: compact, epoch: model.landingPages.detailEpoch)
        }
    }

    private func wrapped(_ text: String, _ font: Font, _ color: Color) -> some View {
        Text(text).font(font).foregroundStyle(color).fixedSize(horizontal: false, vertical: true)
    }

    private func linked(_ text: String, _ font: Font, _ color: Color? = nil) -> some View {
        LinkedText(model: model, text: text, font: font, color: color).fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder private func content(_ s: LandingPages.BatchSection) -> some View {
        switch s {
        case .header, .steps: EmptyView()
        case .happening: happening
        case .tasks: tasks
        case .redTests: LandingRedTestsSection(tests: Array(detail.redTests))
        case .repairs: repairs
        case .stepTimes: LandingBatchStepsSection(steps: Array(detail.steps))
        case .suiteRuns: LandingSuiteRunsSection(runs: Array(detail.suiteRuns))
        case .split: split
        case .why: why
        case .links: links
        }
    }

    private var happening: some View {
        section("Happening now") {
            if !detail.batch.suites.isEmpty {
                folding("Suites") {
                    ForEach(detail.batch.suites, id: \.name) { s in SuiteLine(suite: s, font: theme.body()) }
                }
            }
            ForEach(LandingPages.happeningLines(detail), id: \.self) { l in linked(l, theme.body()) }
        }
    }

    private var tasks: some View {
        let items = model.landing?.cards.first { $0.project == detail.batch.project }?.items ?? []
        let groups = LandingPages.batchTasks(detail, landing: Array(items))
        return section("Tasks") {
            ForEach(groups, id: \.label) { g in
                if !g.label.isEmpty {
                    wrapped(g.label, theme.small(.semibold), g.kind == "parked" ? theme.attention : theme.muted)
                }
                ForEach(g.items, id: \.task) { i in LandingTaskCard(model: model, item: i) }
            }
        }
    }

    private var repairs: some View {
        section("Repairs") {
            if detail.hasFixLive {
                ForEach(LandingPages.liveRepairLines(detail.fixLive), id: \.self) { l in linked(l, theme.body()) }
            }
            ForEach(Array(detail.fixResults.enumerated()), id: \.offset) { _, r in
                VStack(alignment: .leading, spacing: 2) {
                    ForEach(Array(LandingPages.repairLines(r).enumerated()), id: \.offset) { i, l in
                        linked(l, i == 0 ? theme.body() : theme.small(), i == 0 ? nil : theme.muted)
                    }
                }
            }
            ForEach(Array(detail.rungs.enumerated()), id: \.offset) { _, r in
                linked(LandingPages.rungText(r), theme.small(), theme.muted)
            }
        }
    }

    private var split: some View {
        folding("Split") {
            ForEach(LandingPages.splitTree(detail.splits), id: \.index) { r in
                linked(r.text, theme.body()).padding(.leading, CGFloat(r.depth) * theme.spacingLarge)
                    .accessibilityIdentifier("split-row:\(r.index)")
            }
        }
    }

    private var why: some View {
        let badges = LandingCards.batchBadges(detail.batch)
        return section("Why these tasks") {
            BadgeRow(model: model, chips: batchChips(badges),
                     lines: badges.keepsOut.map { "keeps out: \($0)" }
                        + (badges.waitsOn.isEmpty ? [] : ["waits on: \(badges.waitsOn)"]),
                     rankText: badges.rankText)
            ForEach(ConflictPlan.batchLines(detail.batch), id: \.self) { l in linked(l, theme.body(), theme.muted) }
            ForEach(Array(detail.resolverRuns.enumerated()), id: \.offset) { _, r in
                linked(LandingPages.resolverText(r), theme.small(), theme.muted)
            }
        }
    }

    private var links: some View {
        let b = detail.batch
        let github = LandingPages.githubLinks(detail)
        let note = LandingPages.noteText(detail)
        return section("Links and commits") {
            if b.hasCi {
                ForEach(b.ci.workflows, id: \.workflow) { wf in
                    wrapped(batchCiText(.with { $0.workflows = [wf] }).replacingOccurrences(of: "CI: ", with: ""),
                            theme.body(), wf.failed > 0 ? theme.attention : theme.text)
                }
            }
            if !github.isEmpty { GithubLinkList(links: github) }
            if !note.isEmpty { linked(note, theme.body()) }
            if !detail.baseTip.isEmpty || !detail.head.isEmpty {
                folding("Commits") {
                    if !detail.baseTip.isEmpty { wrapped("Base \(detail.baseTip)", theme.small(), theme.muted) }
                    if !detail.head.isEmpty { wrapped("Head \(detail.head)", theme.small(), theme.muted) }
                }
            }
        }
    }

    private func section<C: View>(_ title: String, @ViewBuilder _ c: () -> C) -> some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Text(title).font(theme.body(.semibold))
            c()
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("batch-section:\(title)")
    }

    /// A long part: behind a disclosure in the one-column page.
    @ViewBuilder private func folding<C: View>(_ title: String, @ViewBuilder _ c: () -> C) -> some View {
        if wide {
            section(title, c)
        } else {
            let inner = c()
            DisclosureGroup {
                VStack(alignment: .leading, spacing: theme.spacingSmall) { inner }
                    .frame(maxWidth: .infinity, alignment: .leading)
            } label: {
                Text(title).font(theme.body(.semibold))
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

/// Every task of a project that waits to land (#4283): the planned groups in landing order, then
/// the tasks no group covers. It draws the landing view, so it follows it live.
struct LandingQueuePage: View {
    let model: MonitorModel
    let project: String
    /// The phone: one column of full-width cards.
    var compact = false

    var body: some View {
        RestoringScroll(model: model, ready: model.landing != nil) {
            LandingQueueContent(model: model, project: project, compact: compact)
        }
        .accessibilityIdentifier("landing-queue-page")
    }
}

/// The queue page without its scroll view.
struct LandingQueueContent: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let project: String
    var compact = false

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingLarge) {
            Button("Back") { model.goBack() }.accessibilityIdentifier("landing-queue-back")
            Text("Landing queue: \(project)").font(theme.title())
            if let l = model.landing {
                queue(l.cards.first { $0.project == project } ?? Mason_V1_ProjectLanding())
            } else {
                ViewLoadingView(model: model, page: .landing)
            }
        }
        .padding(theme.spacingLarge)
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private func queue(_ card: Mason_V1_ProjectLanding) -> some View {
        let groups = LandingCards.plannedGroups(card)
        let rest = LandingCards.unplanned(card)
        // #4284: what the project card says in one line each, in full, and its landing settings.
        ForEach(LandingCards.problems(card)) { p in
            LandingProblemText(model: model, project: project, problem: p)
        }
        if let settings = LandingCards.settingsText(card) {
            Text(settings).font(theme.small()).foregroundStyle(theme.muted)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("landing-queue-settings:\(project)")
        }
        if !model.project.isEmpty && model.project != project {
            // The daemon sends only the selected project's landing view, so nothing is known here.
            Text("Select \(project) or all projects to see its queue.").font(theme.body()).foregroundStyle(theme.muted)
        } else if groups.isEmpty && rest.isEmpty {
            Text("Nothing is waiting to land.").font(theme.body()).foregroundStyle(theme.muted)
        }
        ForEach(groups, id: \.ordinal) { g in
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Text("\(g.heading) · \(g.size) · \(g.why)").font(theme.body(.semibold))
                    .fixedSize(horizontal: false, vertical: true)
                CloseWindowButton(model: model, project: project, tasks: g.tasks.count, shown: model.canCloseWindow(g))
                BadgeRow(model: model, chips: groupChips(g),
                         lines: g.keptApart + (g.waitsOn.isEmpty || g.waitsOn == g.starts ? [] : ["waits on: \(g.waitsOn)"]),
                         rankText: g.rankText)
                if !g.starts.isEmpty { Text("Starts: \(g.starts)").font(theme.small()).foregroundStyle(theme.muted) }
                cards(g.tasks.map { item($0, card) })
            }
        }
        if !rest.isEmpty {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Text("Queued").font(theme.body(.semibold))
                cards(rest)
            }
        }
    }

    /// The project's item for a task, or one made from the id alone (a task the items lack).
    private func item(_ task: UInt64, _ card: Mason_V1_ProjectLanding) -> Mason_V1_TaskLanding {
        card.items.first { $0.task == task } ?? .with { $0.task = task; $0.key = "#\(task)"; $0.project = project }
    }

    private func cards(_ items: [Mason_V1_TaskLanding]) -> some View {
        LandingQueueGrid(model: model, items: items, compact: compact)
    }
}

/// The task cards of one group, on the grid of the other task pages: cards of one width side by
/// side, or one column of the screen's width on a phone.
private struct LandingQueueGrid: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let items: [Mason_V1_TaskLanding]
    let compact: Bool
    @State private var width: CGFloat = 0

    var body: some View {
        let size = compact ? TaskCardSize.m : TaskCardGrid.sectionDefault
        let box = size.box(zoom: theme.scale).width
        Group {
            if compact {
                VStack(alignment: .leading, spacing: TaskCardGrid.gap) {
                    ForEach(items, id: \.task) { i in
                        LandingTaskCard(model: model, item: i, size: size)
                            .environment(\.landingInnerWidth, Double(width > 0 ? width : box))
                    }
                }
                .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
                .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { width = $0 }
            } else {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: box, maximum: box), spacing: TaskCardGrid.gap, alignment: .topLeading)],
                          alignment: .leading, spacing: TaskCardGrid.gap) {
                    ForEach(items, id: \.task) { i in
                        LandingTaskCard(model: model, item: i, size: size)
                            .environment(\.landingInnerWidth, Double(box))
                    }
                }
            }
        }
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
