// SPDX-License-Identifier: GPL-3.0-or-later

import MasonMascot
import MasonProtocol
import MasonTokens
import MonitorCore
import SwiftUI
#if canImport(AppKit)
import AppKit
#endif

/// The main view: exactly one of Home, a task's detail, or another page.
struct MainPane: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    @Environment(\.iosChrome) var ios
    @State private var pageHeight: CGFloat = 0

    var body: some View {
        Group {
            switch model.page {
            case .home: HomePage(model: model)
            case .task(let id): TaskDetailPage(model: model, id: id)
            case .landing: LandingPage(model: model)
            case .landed: LandedPage(model: model)
            case .releases: ReleasesPage(model: model)
            case .release(let id): ReleaseBuildPage(model: model, id: id)
            case .downloads: DownloadsPage(model: model)
            case .diagnosis(let id): DiagnosisPage(model: model, id: id)
            case .landingBatch(let id): LandingBatchPage(model: model, id: id)
            case .landingHistory(let p): LandingHistoryPage(model: model, project: p)
            case .landingDebts(let p): LandingDebtsPage(model: model, project: p)
            case .landingQueue(let p): LandingQueuePage(model: model, project: p)
            case .usage: ProvidersPage(model: model)
            case .pipeline: EditorPage(model: model)
            case .health: HealthPage(model: model)
            case .graph: TaskGraphPage(model: model)
            case .timeline: TimelinePage(model: model)
            case .projects: ProjectsPage(model: model)
            case .hosts: HostsPage(model: model)
            case .settings: if let ios { ios.settings(model) } else { SettingsPage(model: model) }
            case .section(let name): SectionPage(model: model, name: name)
            }
        }
        .id(model.history.visit)
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(theme.background)
        .environment(\.taskCardPageHeight, pageHeight)
        .background(GeometryReader { g in
            Color.clear.onAppear { pageHeight = g.size.height }.onChange(of: g.size.height) { _, h in pageHeight = h }
        })
        .paneProbe("main-pane")
        .overlay(alignment: .topTrailing) {
            if ios != nil { ConnectionPillView(model: model).padding(theme.spacing) }
        }
        #if os(macOS)
        // While the panel is hidden the toggle floats where the panel's edge would be.
        .overlay(alignment: .topLeading) {
            if model.sidebarHidden && ios == nil {
                SidebarToggleButton(model: model)
                    .padding(theme.spacingSmall)
                    .background(theme.surface, in: RoundedRectangle(cornerRadius: theme.spacingSmall))
                    .padding(theme.spacingSmall)
            }
        }
        #endif
    }
}

func section<Content: View>(_ title: String, theme: Theme, state: String? = nil, open: (() -> Void)? = nil, trailing: AnyView? = nil, fold: (expanded: Bool, toggle: () -> Void)? = nil, count: String? = nil, @ViewBuilder _ content: () -> Content) -> some View {
    VStack(alignment: .leading, spacing: theme.spacing) {
        HStack(spacing: theme.spacingSmall) {
            if let fold, let state {
                Button(action: fold.toggle) {
                    // One chevron that turns, so a fold run with motion rotates it.
                    Image(systemName: "chevron.right").rotationEffect(.degrees(fold.expanded ? 90 : 0)).frame(width: theme.cell)
                }
                .buttonStyle(.plain).touchTarget()
                .accessibilityLabel("\(title), \(fold.expanded ? "expanded" : "collapsed")")
                .accessibilityValue(fold.expanded ? "expanded" : "collapsed")
                .accessibilityIdentifier("home:stage:\(state):toggle")
            }
            if let open {
                // The title and the '>' next to it both open the section's page.
                Button(action: open) { Text(title).font(theme.title()).foregroundStyle(theme.text) }
                    .buttonStyle(.plain).touchTarget().hint("Open the \(title) page")
                    .accessibilityIdentifier("section-title:\(title)")
            } else {
                Text(title).font(theme.title()).foregroundStyle(theme.text)
            }
            if let state { StateIcon(state: state) }
            if let count { Text(count).font(theme.body(.semibold)).foregroundStyle(theme.muted) }
            if let open {
                Button(action: open) { Image(systemName: "chevron.right").font(theme.body(.semibold)).foregroundStyle(theme.muted) }
                    .buttonStyle(.plain).touchTarget().hint("Open the \(title) page")
                    .accessibilityLabel("Open \(title)")
                    .accessibilityIdentifier("section-open:\(title)")
            }
            if let trailing { Spacer(minLength: 0); trailing }
        }
        content()
    }
}

/// Home puts questions and stage rows above landing and machine status.
struct HomePage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    /// A phone: the machine sections stack and each stage row is a column.
    var compact = false
    @State private var adding = false
    @Environment(\.motion) private var motion

    var statusLine: some View {
        Text(model.connected ? (model.home?.status ?? "…") : "Not connected")
            .font(theme.title()).foregroundStyle(model.attention > 0 ? theme.attention : theme.text)
            .accessibilityIdentifier("status")
    }

    @ViewBuilder var versionLine: some View {
        if !model.versionLine.isEmpty {
            Text(model.versionLine).font(theme.small()).foregroundStyle(theme.muted)
                .textSelection(.enabled).hint(model.versionTip)
                .accessibilityIdentifier("home:version")
        }
    }

    #if DEBUG
    /// Body evaluations, for the offscreen test that counts them.
    nonisolated(unsafe) static var evaluations = 0
    #endif

    var body: some View {
        #if DEBUG
        let _ = { Self.evaluations += 1 }()
        #endif
        RestoringScroll(model: model, ready: model.home != nil) {
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                let pic = model.homeMascot
                if pic.large {
                    VStack(spacing: theme.spacing) {
                        MascotPicture(id: pic.id, points: MasonTokens.sizeMascotEmpty)
                        statusLine
                        Button("Add task") { adding = true }.buttonStyle(.bordered)
                            .accessibilityIdentifier("home:add-task")
                    }.frame(maxWidth: .infinity)
                } else {
                    HStack(spacing: theme.spacingLarge) {
                        MascotPicture(id: pic.id, points: MasonTokens.sizeMascotStatus)
                        statusLine
                    }
                }
                versionLine
                if model.home == nil {
                    ViewLoadingView(model: model, page: .home)
                }

                let questions = model.home?.attention.count ?? 0
                if questions > 0 {
                    HStack(spacing: theme.spacingSmall) {
                        StateIcon(state: "needs_attention")
                        Text(questions == 1 ? "1 question needs you" : "\(questions) questions need you")
                            .font(theme.body()).foregroundStyle(theme.attention)
                            .accessibilityIdentifier("home:question-count")
                        Button("Open Needs you ›") { model.go(.section("needs_attention")) }
                            .buttonStyle(.bordered)
                            .accessibilityIdentifier("home:needs-you")
                    }
                }

                if !model.standingApprovals.isEmpty {
                    StandingNotice(model: model)
                }

                let openLists = max(1, (model.home?.stages ?? []).filter { model.isHomeSectionExpanded($0.state) }.count)
                ForEach(model.home?.stages ?? [], id: \.state) { st in
                    let open = model.isHomeSectionExpanded(st.state)
                    let view = TaskCardGrid.homeView(st.state)
                    section(st.title, theme: theme, state: st.state, open: Page.sectionPage(st.state).map { p in { model.go(p) } },
                            trailing: open ? AnyView(TaskCardSizeControls(model: model, view: view, idPrefix: "home:cards:\(st.state)", fallback: TaskCardGrid.homeDefault, autoDefault: true)) : nil,
                            fold: (expanded: open, toggle: { motion.run(motion.normal) { model.setHomeSectionExpanded(st.state, !open) } }),
                            count: "\(st.rows.count)") {
                        if open {
                            TaskCardGridView(rows: st.rows, model: model, view: view, fallback: TaskCardGrid.homeDefault, compact: compact,
                                             share: openLists, minRows: 2, epoch: model.homeEpoch) { r, width, size in
                                TaskCard(content: TaskCardContent(row: r, canAct: model.canAct, showAccount: true), size: size, width: width,
                                         model: model, open: { model.go(.task($0)) }, approve: nil, accessory: nil)
                                    .accessibilityIdentifier("home:stage-card:\(st.state):\(r.id)")
                            }
                            .transition(.opacity)
                        }
                    }
                    .accessibilityElement(children: .contain)
                    .accessibilityIdentifier("home:stage:\(st.state)")
                }

                section("Task graph", theme: theme, open: { model.go(.graph) }) {
                    TaskGraphMiniView(model: model)
                }

                if let h = model.home, h.hasQueueHold {
                    QueueHoldBanner(model: model, hold: h.queueHold)
                }

                section("Landing", theme: theme, open: { model.go(.landing) }) {
                    TestingPauseBanners(model: model)
                    HomeLandingPreview(model: model, compact: compact)
                    Button("Open landing queue ›") { model.go(.landing) }
                        .buttonStyle(.bordered)
                        .accessibilityIdentifier("home:open-landing")
                }

                ActiveGithubLines(model: model)

                VStack(alignment: .leading, spacing: theme.spacingSmall) {
                    PlacementControl(model: model, scope: .global)
                    if let p = model.home?.project, !p.isEmpty { PlacementControl(model: model, scope: .project(p)) }
                }
                HostsContent(model: model, compact: compact)

                if let h = model.home, h.hasCompilation {
                    CompilationSection(model: model, c: h.compilation, open: { model.go(.section("compilation")) })
                }
            }
            .padding(theme.spacingLarge)
        }
        .sheet(isPresented: $adding) { AddTaskSheet(model: model, isPresented: $adding) }
    }
}

/// A mascot picture: decorative, sized in points that scale with the text zoom, never tinted.
/// An id the art does not have draws nothing.
struct MascotPicture: View {
    @Environment(\.theme) var theme
    let id: String
    let points: Int

    var body: some View {
        if let img = Mascot.illustration(id) {
            let side = CGFloat(Double(points) * theme.scale)
            img.resizable().scaledToFit().frame(width: side, height: side)
                .accessibilityHidden(true)
        }
    }
}

/// "Sessions in use, all providers: 8 of 32": read-only. Each provider's limit is stepped on its card.
struct SessionTotalLine: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        let used = model.home?.sessionsUsed ?? 0
        let limit = model.home?.sessionsLimit ?? 0
        Text("Sessions in use, all providers: \(used) of \(limit)")
            .font(theme.body()).fixedSize(horizontal: false, vertical: true)
            .accessibilityIdentifier("sessions")
    }
}

/// The GitHub runner pools beside the compile limit (#1261): in use, the limit with minus and plus,
/// the split between MASON and other workflows, the account ceiling and how many wait.
struct RunnerLimitRows: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        ForEach(model.runnerPools, id: \.name) { p in
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                NumberEntry(before: RunnerLimit.head(p), value: Int(p.limit), range: 0...Int(p.ceiling), id: p.name) { model.setRunnerLimit(p.name, UInt32($0)) }
                Text(RunnerLimit.detail(p)).foregroundStyle(theme.muted)
                    .fixedSize(horizontal: false, vertical: true)
                ForEach(RunnerLimit.notes(p), id: \.self) { Text($0).foregroundStyle(theme.muted).fixedSize(horizontal: false, vertical: true) }
            }
            .font(theme.body())
            .buttonStyle(.bordered)
            .accessibilityIdentifier("runners:\(p.name)")
        }
    }
}

/// Home's Compilation section: what holds a `compile` slot, what waits for one
/// and why (in line order), the CPU reading, and the limit's stepper.
struct CompilationSection: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let c: Mason_V1_Compilation
    /// Set on home: the title and its '>' open the Compilation page.
    var open: (() -> Void)? = nil

    private func age(_ since: UInt64) -> String {
        let now = model.daemonNow()
        return Format.duration(ms: now > since ? now - since : 0)
    }

    @ViewBuilder private func who(_ label: String, task: UInt64, command: String = "") -> some View {
        if task > 0 {
            TaskLink(title: "#\(task)") { model.go(.task(task)) }
        } else if !command.isEmpty {
            Button(label) { model.openCommand(label: label, command: command) }
                .buttonStyle(.plain).linkStyle()
                .lineLimit(1).hint("Show the whole command")
                .accessibilityIdentifier("compile:command")
        } else {
            Text(label).lineLimit(1).truncationMode(.middle).hint(label)
        }
    }

    var body: some View {
        section("Compilation (all projects)", theme: theme, open: open) {
            HStack(spacing: theme.spacing) {
                NumberEntry(before: "Compiling: \(c.used) of at most", value: Int(c.limit), range: 1...10_000, id: "compile") { model.setCompileLimit(UInt32($0)) }
                Text(c.cpuLine).foregroundStyle(theme.muted)
                if let p = c.policyLine { Text(p).foregroundStyle(theme.muted) }
            }
            .font(theme.body())
            .buttonStyle(.bordered)
            .hint("Lowering the limit never stops a compile that is running; it holds back new ones until the count falls.")
            .accessibilityIdentifier("compile")

            RunnerLimitRows(model: model)

            HStack(spacing: theme.spacing) {
                NumberEntry(before: "Start another compile below", after: "CPU", unit: "%", value: Int(c.cpuMaxPct), range: MonitorModel.cpuGateRange, step: 5, id: "compile:cpu") { model.setCompileCpuGate($0) }
            }
            .font(theme.body())
            .buttonStyle(.bordered)
            .hint("A compile starts only while CPU use is below this. Kept across restarts; resources.toml has the starting value.")
            .accessibilityIdentifier("compile:cpu")

            HStack(spacing: theme.spacing) {
                NumberEntry(before: "and wait", after: "after the last one started", unit: " s", value: Int(c.settleS), range: 0...MonitorModel.settleMax, step: 5, id: "compile:settle") { model.setCompileSettle($0) }
            }
            .font(theme.body())
            .buttonStyle(.bordered)
            .accessibilityIdentifier("compile:settle")

            if let refused = model.lastResult {
                Text(refused).font(theme.body()).foregroundStyle(theme.attention)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("compile:refused")
            }

            if c.running.isEmpty {
                Text("Nothing is compiling.").font(theme.body()).foregroundStyle(theme.muted)
            }
            ForEach(Array(c.running.enumerated()), id: \.offset) { i, r in
                HStack(spacing: theme.spacing) {
                    who(r.label, task: r.task, command: r.command)
                    let detail = Format.compileHolder(project: r.project, title: r.title)
                    if r.task > 0 && !detail.isEmpty {
                        Text(detail).hint(r.title.isEmpty ? r.project : "\(r.project) - \(r.title)")
                    }
                    if r.interactive { Text("interactive").foregroundStyle(theme.muted) }
                    Text("for \(age(r.sinceMs))").foregroundStyle(theme.muted)
                    if r.idleMs >= 60_000 {
                        Text("no CPU for \(Format.duration(ms: r.idleMs))").foregroundStyle(theme.slow)
                    }
                }
                .font(theme.body())
                .accessibilityIdentifier("compile:running:\(i)")
            }

            if !c.pending.isEmpty {
                Text("Waiting, in line order").font(theme.body(.semibold)).padding(.top, theme.spacingSmall)
            }
            ForEach(c.pending, id: \.position) { w in
                HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
                    Text("\(w.position).").foregroundStyle(theme.muted)
                    who(w.label, task: w.task, command: w.command)
                    Text(w.reason)
                    Text(w.interactive ? "interactive, \(age(w.sinceMs))" : w.landing ? "landing, \(age(w.sinceMs))" : "\(w.stepsRemaining) steps from landing, \(age(w.sinceMs))")
                        .font(theme.small()).foregroundStyle(theme.muted)
                }
                .font(theme.body())
                .accessibilityIdentifier("compile:pending:\(w.position)")
            }

            ForEach(Array(c.notes.enumerated()), id: \.offset) { i, n in
                Text(n).font(theme.small()).foregroundStyle(theme.attention)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("compile:note:\(i)")
            }
            Text(c.rules).font(theme.small()).foregroundStyle(theme.muted)
                .fixedSize(horizontal: false, vertical: true)
        }
        .sheet(item: Binding(get: { model.commandDialog.map(CommandSheetItem.init) }, set: { if $0 == nil { model.closeCommand() } })) { item in
            CommandSheet(dialog: item.dialog) { model.closeCommand() }
        }
    }
}

private struct CommandSheetItem: Identifiable {
    let dialog: CommandDialog
    var id: String { dialog.title + "\u{0}" + dialog.command }
    init(_ d: CommandDialog) { dialog = d }
}

/// A command shown whole: scrollable, monospaced, selectable, with Copy and Close.
struct CommandSheet: View {
    @Environment(\.theme) var theme
    let dialog: CommandDialog
    let close: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(dialog.title).font(theme.body(.semibold)).lineLimit(2)
            ScrollView([.vertical, .horizontal]) {
                Text(dialog.command).font(.system(.body, design: .monospaced)).textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .accessibilityIdentifier("command:text")
            }
            .frame(minWidth: 480, minHeight: 200)
            HStack {
                Spacer()
                Button("Copy") { copyToPasteboard(dialog.command) }.accessibilityIdentifier("command:copy")
                Button("Close", action: close).keyboardShortcut(.cancelAction).accessibilityIdentifier("command:close")
            }
        }
        .padding()
        .frame(minWidth: 520, minHeight: 300)
    }
}

/// A task's page: step progress, activity, the live log, the plan, checks,
/// the decision card and the actions; copy buttons; why exploring was skipped.
struct TaskDetailPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let id: UInt64
    /// A phone: the picture sits above the text and a step's parts wrap, so nothing is wider than the screen.
    var compact = false

    var body: some View {
        RestoringScroll(model: model, ready: model.taskDetail?.hasRow == true && model.taskDetail?.row.id == id) {
            if let d = model.taskDetail, d.hasRow, d.row.id == id {
                content(d)
            } else if model.connected, let r = model.sidebarRow(id) {
                // The sidebar already has this task: draw it now, fill in the rest when masond sends the page.
                content(Self.placeholder(r), loading: true)
            } else {
                Text(model.connected ? "Loading task #\(id)…" : "Not connected")
                    .font(theme.body()).foregroundStyle(theme.muted).padding(theme.spacingLarge)
            }
        }
        .releasePlanSheet(model)
        .safeAreaInset(edge: .bottom, spacing: 0) {
            if compact, let d = barDetail { phoneBar(d) }
        }
    }

    /// The task whose actions the phone's bottom bar shows: the page's, or the sidebar's row until it arrives.
    private var barDetail: TaskDetailView? {
        if let d = model.taskDetail, d.hasRow, d.row.id == id { return d }
        if model.connected, let r = model.sidebarRow(id) { return Self.placeholder(r) }
        return nil
    }

    /// Phone: the actions in a bottom bar, not in the scroll (task 2315).
    @ViewBuilder private func phoneBar(_ d: TaskDetailView) -> some View {
        let r = d.row
        let failedPage: FailedPage? = r.state == "failed"
            ? FailedPage.choose(hasCard: d.hasCard, diagnosing: d.hasDiagnosisRunning, actions: r.allowedActions)
            : nil
        ActionButtons(model: model, row: r, hasApprovalView: d.hasApproval, failedPage: failedPage,
                      skipAllTesting: OwnerAction.controls(d).skipAllTesting, asBottomBar: true)
            .padding(.horizontal, theme.spacingLarge).padding(.vertical, theme.spacing)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(theme.surface)
            .overlay(alignment: .top) { Rectangle().fill(theme.border).frame(height: 1) }
    }

    static func placeholder(_ r: TaskRow) -> TaskDetailView {
        var d = TaskDetailView()
        d.row = r
        return d
    }

    @ViewBuilder func content(_ d: TaskDetailView, loading: Bool = false) -> some View {
        let r = d.row
        let ctl = OwnerAction.controls(d)
        VStack(alignment: .leading, spacing: theme.spacingLarge) {
            let header = compact
                ? AnyLayout(VStackLayout(alignment: .leading, spacing: theme.spacing))
                : AnyLayout(HStackLayout(alignment: .top, spacing: theme.spacingLarge))
            header {
            if let art = Mascot.illustration(r.state) {
                let side = compact ? theme.illustration / 2 : theme.illustration
                art.resizable().scaledToFit()
                    .frame(width: side, height: side)
                    .accessibilityHidden(true)
            }
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                HStack(spacing: theme.spacingSmall) {
                    Text("\(r.key) \(r.title)").font(theme.title()).accessibilityIdentifier("detail:\(r.id)")
                    if let b = TaskBadgeStyle(r.hasBadge ? r.badge : nil) {
                        TaskBadgeView(style: b, diameter: 18).accessibilityHidden(false)
                            .accessibilityLabel(b.spoken).accessibilityIdentifier("detail:badge")
                    }
                }
                Text("\(r.project), \(r.state.replacingOccurrences(of: "_", with: " ")), \(Format.duration(ms: r.inState(now: model.daemonNow()))) in this state")
                    .font(theme.body()).foregroundStyle(theme.muted)
                if TaskPriorityRow.shows(level: r.priority) {
                    TaskPriorityRow(model: model, task: r.id, level: r.priority,
                                    canSet: TaskPriorityRow.isMenu(level: r.priority, canSet: d.canSetPriority, canAct: model.canAct))
                }
                if !r.whyWaiting.isEmpty {
                    HStack(spacing: theme.spacing) {
                        if r.hasWait { WaitBadge(cause: r.wait.cause) }
                        LinkedText(model: model, text: OwnerAction.summaryText(r.whyWaiting, detail: d)).accessibilityIdentifier("detail:why-waiting")
                    }
                    if SettingsPayload.isInFlightHold(r.whyWaiting) {
                        TaskLink(title: "Change the in-flight cap in Settings", font: theme.small()) { model.go(.settings) }
                            .accessibilityIdentifier("detail:in-flight-settings")
                    }
                    if r.hasWait {
                        ForEach(Array(QueueWait.chain(r.wait, task: r.key).enumerated()), id: \.offset) { i, line in
                            LinkedText(model: model, text: line, font: theme.small(), color: theme.muted)
                                .accessibilityIdentifier("detail:wait-chain:\(i)")
                        }
                    }
                }
                let live = GithubLinks.all(Array(r.activeGithub))
                if !live.isEmpty {
                    HStack(spacing: theme.spacingSmall) {
                        Text("GitHub").font(theme.body()).foregroundStyle(theme.muted)
                        GithubLinkList(links: live)
                    }.accessibilityIdentifier("detail:github")
                }
                if r.issue != 0 || !d.ciLinks.isEmpty {
                    CiLinksLine(links: d.ciLinks, issue: r.issue, issueURL: r.issueURL)
                }
                if ctl.cpu {
                    Text(Format.cpuTaskLine(permille: d.cpuPermille)).font(theme.body()).foregroundStyle(theme.muted)
                        .accessibilityIdentifier("cpu")
                }
                if ctl.runsOn, let on = Hosts.runningOn(d.runningOn, now: model.daemonNow(), known: !(model.home?.hosts.isEmpty ?? true)) {
                    RunningOnLine(model: model, text: on, runs: d.runningOn)
                }
                if ctl.runsOn { PlacementControl(model: model, scope: .task(r.id)) }
                if r.testImmune {
                    Text("Immune to testing: no tests run for it through landing (lint and the build still do). The full run is owed.")
                        .font(theme.small()).foregroundStyle(theme.slow)
                        .accessibilityIdentifier("test-immune")
                }
                let copies = compact
                    ? AnyLayout(VStackLayout(alignment: .leading, spacing: theme.spacingSmall))
                    : AnyLayout(HStackLayout(spacing: theme.spacingLarge))
                copies {
                    CopyButton(label: r.key, value: r.key)
                    ForEach(CopyTarget.detail(branch: d.branch, worktree: d.worktree), id: \.label) { t in
                        CopyValueButton(target: t) { (model.copier ?? copyToPasteboard)($0) }
                    }
                }
            }
            }

            let progressRow = compact
                ? AnyLayout(VStackLayout(alignment: .leading, spacing: theme.spacingSmall))
                : AnyLayout(HStackLayout(spacing: theme.spacing))
            if ctl.stepSquares {
                progressRow {
                    LiveProgress(live: model.progress.detail, fallback: r.progress) {
                        ProgressCells(clock: model.live, cells: $0, slow: r.slow,
                                      context: ProgressMotionContext(task: r.id, stamp: model.progress.detail.stamp))
                    }
                    if !r.typical.isEmpty { Text(r.typical).font(theme.small()).foregroundStyle(theme.muted) }
                }
                LiveProgress(live: model.progress.detail, fallback: r.progress) { cells in
                    if let c = cells.running { ProgressDetail(model: model, cell: c) }
                }
            }

            let failedPage: FailedPage? = r.state == "failed"
                ? FailedPage.choose(hasCard: d.hasCard, diagnosing: d.hasDiagnosisRunning, actions: r.allowedActions)
                : nil
            if failedPage == .card {
                // The diagnosis first: its summary is the card's why, the failure line under it.
                if compact { PhoneDecisionEntry(model: model, task: r.id, card: d.card) }
                else { DecisionCardView(model: model, task: r.id, card: d.card) }
                if !d.failure.isEmpty {
                    LinkedText(model: model, text: "Failed: \(d.failure)", color: theme.attention)
                        .accessibilityIdentifier("detail:failure")
                }
            }
            if failedPage == .diagnosing {
                Text(diagnosingLine(startedMs: d.diagnosisRunning.startedMs, ranOn: d.diagnosisRunning.ranOn, now: model.daemonNow()))
                    .font(theme.body()).foregroundStyle(theme.attention)
                    .accessibilityIdentifier("detail:diagnosing")
            }
            if !compact {
                ActionButtons(model: model, row: r, hasApprovalView: d.hasApproval, failedPage: failedPage, skipAllTesting: ctl.skipAllTesting)
            }
            if !compact { AddToReleasePlanButton(model: model, task: r.id) }
            if loading {
                Text("Loading details…").font(theme.body()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("detail:loading")
            }

            if !r.blockers.isEmpty && r.blockerLinks.isEmpty {
                BlockerLine(label: "waiting for", ids: r.blockers, font: theme.body(), moreTask: r.id) { model.go(.task($0)) }
                    .accessibilityElement(children: .combine)
                    .accessibilityLabel("waiting for \(r.blockers.map { "#\($0)" }.joined(separator: ", "))")
                    .accessibilityIdentifier("waiting-for")
            }
            BlockersView(model: model, row: r)
            if !r.blocks.isEmpty {
                BlockerLine(label: "blocks", ids: r.blocks, font: theme.body(), moreTask: r.id) { model.go(.task($0)) }
                    .accessibilityElement(children: .combine)
                    .accessibilityLabel("blocks \(r.blocks.map { "#\($0)" }.joined(separator: ", "))")
                    .accessibilityIdentifier("blocks")
            }

            if !d.route.isEmpty {
                HStack(spacing: theme.spacing) {
                    Text("Started at \(d.startedAt): \(d.route).").font(theme.body()).foregroundStyle(theme.muted)
                    if r.allowedActions.contains("explore_anyway") {
                        Text("Use “Explore anyway” to explore it after all.").font(theme.small()).foregroundStyle(theme.muted)
                    }
                    if d.exploreReturns > 0 {
                        Text("Sent back to exploring \(d.exploreReturns) time(s), at no cost.").font(theme.small()).foregroundStyle(theme.muted)
                    }
                }
            }

            ForEach(d.numbers, id: \.kind) { n in
                Text("Number \(n.kind) \(n.number): \(n.path)\(n.source == "stage" ? " (its stage)" : "")\(n.released ? " (released, not reused)" : "")")
                    .font(theme.small()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("number:\(n.kind)")
            }

            if d.hasCard && failedPage != .card {
                if compact { PhoneDecisionEntry(model: model, task: r.id, card: d.card) }
                else { DecisionCardView(model: model, task: r.id, card: d.card) }
            }
            #if os(macOS)
            if !loading && model.attachments.transport != nil {
                TaskAttachmentsSection(model: model, task: r.id, state: r.state)
            }
            #endif
            if d.hasApproval { ApprovalView(model: model, task: r.id, approval: d.approval, project: r.project) }
            if d.hasReview, d.review.verdict == "approve", !d.hasApproval { ReviewLine(task: r.id, review: d.review) }
            if d.holds == "owner" && model.canAct {
                ProtectedApprovalToggle(model: model, task: r.id, on: d.protectedApproval)
            }
            if d.hasProposal { ProposalView(model: model, row: r, info: d.proposal, title: r.title) }
            if !d.failure.isEmpty && failedPage != .card {
                LinkedText(model: model, text: "Failed: \(d.failure)", color: theme.attention)
                    .accessibilityIdentifier("detail:failure")
            }

            if !r.account.isEmpty {
                // Task 2180: the account, before any step has reported tokens.
                Text("Account: \(r.account)").font(theme.body()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("detail:account")
            }
            if !d.stepTokens.isEmpty {
                collapsible("Tokens") {
                    ForEach(Array(d.stepTokens.enumerated()), id: \.offset) { _, l in
                        Text(tokenLineText(l)).font(theme.body())
                    }
                }
            }
            if ctl.steps { collapsible("Steps") {
                ForEach(d.steps, id: \.run) { s in
                    let stepRow = compact
                        ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
                        : AnyLayout(HStackLayout(spacing: theme.spacing))
                    stepRow {
                        Text("run \(s.run)").foregroundStyle(theme.muted)
                        Text(s.name.isEmpty ? s.category : s.name).font(theme.body(.semibold))
                        Text("attempt \(s.attempt)").foregroundStyle(theme.muted)
                        Text(s.outcome)
                        LiveProgress(live: model.progress.detail, fallback: r.progress) { cells in
                            if let c = cells.first(where: { $0.step == s.name && $0.state == .part && $0.run == s.run }) {
                                Text(c.countText).foregroundStyle(theme.muted)
                                Text(c.timeText(now: model.daemonNow())).foregroundStyle(c.isStale(now: model.daemonNow()) ? theme.slow : theme.muted)
                            }
                        }
                    }
                    .font(theme.body())
                    .accessibilityIdentifier("step:\(s.run)")
                    if !s.context.isEmpty {
                        Text(s.context).font(theme.small()).foregroundStyle(theme.muted)
                            .padding(.leading, theme.spacingLarge)
                    }
                    // Every session this run started, so a retry up the ladder shows.
                    ForEach(Array(s.launches.enumerated()), id: \.offset) { _, l in
                        LinkedText(model: model, text: "\(l.kind): \(l.display)", font: theme.small(), color: theme.muted)
                            .padding(.leading, theme.spacingLarge)
                    }
                }
            } }

            if !d.closing.isEmpty {
                section("Tests", theme: theme) { LinkedText(model: model, text: d.closing).accessibilityIdentifier("detail:closing") }
            }
            if !d.stepPhases.isEmpty {
                section("Test step phases", theme: theme) {
                    ForEach(Array(d.stepPhases.enumerated()), id: \.offset) { _, p in
                        Text(stepPhaseText(p)).font(theme.small()).accessibilityIdentifier("detail:phase")
                    }
                }
            }
            if !d.reviewFindings.isEmpty {
                section("Review findings", theme: theme) {
                    ForEach(Array(d.reviewFindings.enumerated()), id: \.offset) { _, f in
                        LinkedText(model: model, text: f)
                    }
                }
            }
            if !d.debts.isEmpty {
                section("Debts", theme: theme) {
                    ForEach(d.debts, id: \.id) { x in
                        // The debt's own `#id` is not a task, so only the rest is linked.
                        HStack(spacing: 0) {
                            Text("#\(x.id) ").font(theme.body())
                            LinkedText(model: model, text: "\(x.scope), \(x.status)\(x.deferred ? ", runs after landing" : "")")
                        }
                    }
                }
            }
            if !d.plan.isEmpty || d.hasPlanView {
                collapsible("Plan") { PlanSection(model: model, detail: d) }
            }
            if OwnerAction.isOwnerAction(d) {
                OwnerActionChecklist(model: model, task: r.id, detail: d)
            }
            if !OwnerAction.taskText(d).isEmpty {
                collapsible("Task") { LinkedText(model: model, text: OwnerAction.taskText(d), selectable: true).accessibilityIdentifier("detail:body") }
            }
            if compact { LogTailView(model: model, live: model.live) }
            else { LiveLogSection(model: model, live: model.live) }
        }
        .padding(theme.spacingLarge)
    }

    /// A section: collapsible on the phone, the plain one elsewhere.
    @ViewBuilder private func collapsible<C: View>(_ title: String, @ViewBuilder _ body: @escaping () -> C) -> some View {
        if compact { PhoneCollapsibleSection(title, content: body) } else { section(title, theme: theme, body) }
    }
}

struct LandingPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    /// The phone: one column of full-width cards, no sideways scroll, no drag edges.
    var compact = false
    /// False where a parent already scrolls this page (the phone's Landing tab holds two pages in one scroll).
    var scrolls = true

    var body: some View {
        Group {
            if scrolls {
                RestoringScroll(model: model, ready: model.landing != nil) { content }
            } else {
                content
            }
        }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Landing").font(theme.title()).padding([.horizontal, .top], theme.spacingLarge)
            TestingPauseBanners(model: model).padding(.horizontal, theme.spacingLarge)
            if let l = model.landing {
                if let d = LandingCards.drainLine(l) {
                    Text(d).font(theme.body()).foregroundStyle(theme.attention)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.horizontal, theme.spacingLarge)
                        .accessibilityIdentifier("landing:drain")
                }
                if !l.note.isEmpty {
                    Text(l.note).font(theme.body()).foregroundStyle(l.frozen ? theme.attention : theme.muted)
                        .padding(.horizontal, theme.spacingLarge)
                }
                let lay = LandingCards.layout(l.cards)
                if l.queue.isEmpty || lay.cards.isEmpty {
                    VStack(spacing: theme.spacing) {
                        MascotPicture(id: "nothing_landing", points: MasonTokens.sizeMascotEmpty)
                        Text("Nothing is landing.").font(theme.body()).foregroundStyle(theme.muted)
                    }
                    .frame(maxWidth: .infinity)
                }
                if lay.cards.isEmpty {
                    EmptyView()
                } else if compact {
                    VStack(alignment: .leading, spacing: theme.spacing) {
                        ForEach(lay.cards, id: \.project) { c in
                            LandingCardFrame(model: model, key: c.project, compact: true) { ProjectLandingCard(model: model, card: c) }
                                .id("landing-card:\(c.project)")
                        }
                    }
                    .padding(theme.spacing)
                } else {
                    ScrollViewReader { proxy in
                        ScrollView(.horizontal) {
                            HStack(alignment: .top, spacing: theme.spacingLarge) {
                                ForEach(lay.cards, id: \.project) { c in
                                    LandingCardFrame(model: model, key: c.project) { ProjectLandingCard(model: model, card: c) }
                                        .id("landing-card:\(c.project)")
                                }
                            }
                            .padding(theme.spacingLarge)
                        }
                        .scrollToLandingFocus(model: model, proxy: proxy, anchor: .leading)
                    }
                }
                if let idle = LandingCards.idleLine(lay.waiting) {
                    Text(idle).font(theme.body()).foregroundStyle(theme.muted)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding([.horizontal, .bottom], theme.spacingLarge)
                        .accessibilityIdentifier("landing-idle")
                }
            } else {
                ViewLoadingView(model: model, page: .landing).padding(.horizontal, theme.spacingLarge)
            }
        }
    }
}

extension View {
    /// Reveal the preview's project once the Landing cards are available.
    func scrollToLandingFocus(model: MonitorModel, proxy: ScrollViewProxy, anchor: UnitPoint) -> some View {
        let focus = model.landing == nil ? nil : model.landingFocus
        return task(id: focus) {
            guard let focus, model.landingFocus == focus else { return }
            proxy.scrollTo("landing-card:\(focus)", anchor: anchor)
            model.landingFocus = nil
        }
    }
}

/// A card's column: its kept width, with a drag strip on the left and on the right edge.
struct LandingCardFrame<Content: View>: View {
    let model: MonitorModel
    let key: String
    /// The phone: the card is as wide as the screen lets it be, measured, and has no drag edges.
    var compact = false
    @ViewBuilder let content: () -> Content
    @Environment(\.theme) private var theme
    @State private var width: Double? = nil
    @State private var start: Double? = nil
    @State private var measured: Double? = nil

    var body: some View {
        if compact { compactBody } else { fixedBody }
    }

    private var compactBody: some View {
        content()
            .padding(theme.spacing)
            .frame(maxWidth: .infinity, alignment: .topLeading)
            .background(RoundedRectangle(cornerRadius: 8).fill(theme.accent.opacity(0.06)))
            .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.muted.opacity(0.3)))
            .onGeometryChange(for: CGFloat.self) { $0.size.width } action: { measured = Double($0) }
            .accessibilityIdentifier("landing-card:\(key)")
            .environment(\.landingInnerWidth, LandingCards.innerWidth(cardWidth: measured ?? 300, padding: Double(theme.spacing)))
            .environment(\.landingCompact, true)
    }

    private var fixedBody: some View {
        let w = width ?? model.landingCardWidth(key)
        return ScrollView {
            content().padding(theme.spacing).frame(maxWidth: .infinity, alignment: .topLeading)
        }
        .frame(width: CGFloat(w))
        .background(RoundedRectangle(cornerRadius: 8).fill(theme.accent.opacity(0.06)))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(theme.muted.opacity(0.3)))
        .overlay(alignment: .leading) { edge(sign: -1, id: "left", grip: false) }
        .overlay(alignment: .trailing) { edge(sign: 1, id: "right", grip: true) }
        .accessibilityIdentifier("landing-card:\(key)")
        .environment(\.landingInnerWidth, LandingCards.innerWidth(cardWidth: w, padding: Double(theme.spacing)))
    }

    /// A drag strip. The right one draws a grip line like the sidebar divider and, on touch,
    /// reaches the minimum touch target; the left one stays invisible as before.
    private func edge(sign: Double, id: String, grip: Bool) -> some View {
        Color.clear.frame(width: 8)
            .overlay(alignment: .trailing) {
                if grip {
                    Rectangle().fill(theme.muted.opacity(0.6)).frame(width: 2)
                        .padding(.vertical, 12).padding(.trailing, 2)
                        .accessibilityIdentifier("landing-card:\(key):grip")
                }
            }
            #if !canImport(AppKit)
            .overlay(alignment: .trailing) {
                if grip { Color.clear.frame(width: CGFloat(PlatformFeatures.minTouchTarget)).contentShape(Rectangle()).gesture(drag(sign)) }
            }
            #endif
            .contentShape(Rectangle())
            #if canImport(AppKit)
            .onHover { over in if over { NSCursor.resizeLeftRight.push() } else { NSCursor.pop() } }
            #endif
            .gesture(drag(sign))
            .accessibilityIdentifier("landing-card:\(key):\(id)-edge")
    }

    private func drag(_ sign: Double) -> some Gesture {
        DragGesture(minimumDistance: 1)
            .onChanged { v in
                let s = start ?? (width ?? model.landingCardWidth(key))
                start = s
                width = LandingCards.clampWidth(s + sign * Double(v.translation.width))
            }
            .onEnded { _ in
                if let w = width { model.setLandingCardWidth(w, for: key) }
                start = nil
            }
    }
}

/// The inner width of the project card a view sits in.
private struct LandingInnerWidthKey: EnvironmentKey { static let defaultValue: Double? = nil }
/// Set inside a phone's Landing card: its task cards use the M size.
private struct LandingCompactKey: EnvironmentKey { static let defaultValue = false }
extension EnvironmentValues {
    var landingCompact: Bool {
        get { self[LandingCompactKey.self] }
        set { self[LandingCompactKey.self] = newValue }
    }
    var landingInnerWidth: Double? {
        get { self[LandingInnerWidthKey.self] }
        set { self[LandingInnerWidthKey.self] = newValue }
    }
}

/// One task of the Landing page as a task card: fluid width, its extras (standing, place and
/// why, Land now) in the accessory slot.
struct LandingTaskCard: View {
    let model: MonitorModel
    let item: Mason_V1_TaskLanding
    /// Overrides the item's own standing (a batch member's, from the batch line).
    var standing: String? = nil
    var size: TaskCardSize? = nil
    @Environment(\.theme) private var theme
    @Environment(\.landingInnerWidth) private var inner
    @Environment(\.landingCompact) private var compact

    var body: some View {
        let w = inner ?? 260
        let sz = size ?? (compact ? .m : LandingCards.taskCardSize(innerWidth: w))
        var it = item
        if let standing { it.standing = standing }
        return card(it, size: sz, width: w)
    }

    private func card(_ it: Mason_V1_TaskLanding, size sz: TaskCardSize, width w: Double) -> some View {
        let extra = LandingCards.extras(it)
        return TaskCard(content: LandingCards.taskContent(it), size: sz, width: CGFloat(w), model: model,
                        open: { model.go(.task($0)) },
                        accessory: AnyView(VStack(alignment: .leading, spacing: theme.spacingSmall) {
                            if !extra.isEmpty { Text(extra).font(theme.small()).foregroundStyle(theme.muted).fixedSize(horizontal: false, vertical: true) }
                            ConflictBadges(item: it)
                        }))
    }
}

/// #2827: a waiting task's conflict badges and "difficult" chip; the evidence is the hover text.
/// Each label is at most three lines (#4279), so the hover text (a long press on touch) has all of it.
struct ConflictBadges: View {
    let item: Mason_V1_TaskLanding
    @Environment(\.theme) private var theme

    var body: some View {
        let badges = ConflictPlan.badges(item)
        let chip = ConflictPlan.difficultChip(item)
        if !badges.isEmpty || chip != nil {
            VStack(alignment: .leading, spacing: 2) {
                if let chip {
                    Text(chip).font(theme.small(.semibold)).foregroundStyle(theme.attention)
                        .lineLimit(3)
                        .borderedLabel(theme.attention)
                        .fixedSize(horizontal: false, vertical: true)
                        .hint(chip)
                        .accessibilityIdentifier("landing-difficult:\(item.task)")
                }
                ForEach(badges, id: \.detail) { b in
                    Text(b.text).font(theme.small(.semibold)).foregroundStyle(theme.attention)
                        .lineLimit(3)
                        .borderedLabel(theme.muted)
                        .fixedSize(horizontal: false, vertical: true)
                        .hint(b.detail)
                        .accessibilityLabel(b.detail)
                        .accessibilityIdentifier("landing-conflict:\(item.task)")
                }
            }
        }
    }
}

/// One project: its problems (a line each), current batches, planned groups, history, debts.
struct ProjectLandingCard: View {
    let model: MonitorModel
    let card: Mason_V1_ProjectLanding
    @Environment(\.theme) private var theme
    @Environment(\.motion) private var motion
    @State private var cardMotion = LandingMotionMemory<LandingCardKey>()

    /// The card's item for a task, or one made from the id alone (a member the items lack).
    private func item(_ task: UInt64) -> Mason_V1_TaskLanding {
        card.items.first { $0.task == task } ?? {
            var i = Mason_V1_TaskLanding(); i.task = task; i.key = "#\(task)"; i.project = card.project; return i
        }()
    }

    /// The freeze a freeze problem says, when it has a fix task to offer.
    private func fixOf(_ p: LandingCards.Problem) -> Mason_V1_FreezeLine? {
        card.freezes.enumerated().first { "freeze:\($0.offset)" == p.id && $0.element.fixTask > 0 }?.element
    }

    var body: some View {
        let key = LandingCardKey(card)
        let animation = cardMotion.step(key, batch: 0, epoch: model.landingEpoch) { motion.move(count: key.moved(from: $0)) }
        return VStack(alignment: .leading, spacing: theme.spacing) {
            HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
                // The queue page holds the settings and every problem in full, waiting tasks or not.
                Text(card.project).font(theme.title())
                    .opensLandingPage("Open queue", label: card.project, menu: "Open queue") {
                        model.go(.landingQueue(card.project))
                    }
                    .accessibilityIdentifier("landing-title:\(card.project)")
                Spacer(minLength: 0)
                ExpressButton(model: model, project: card.project)
            }
            ForEach(LandingCards.problems(card)) { p in
                LandingProblemText(model: model, project: card.project, problem: p, oneLine: true)
                if p.kind == .freeze, let f = fixOf(p) {
                    HStack {
                        if LandingCards.canApproveFix(f) {
                            Button("Approve") { model.approve(f.fixTask) }
                                .accessibilityIdentifier("landing-fix-approve:\(f.project)")
                        }
                        Button("Open") { model.go(.task(f.fixTask)) }
                            .accessibilityIdentifier("landing-fix-open:\(f.project)")
                    }
                }
            }
            TestingPausedPill(model: model, project: card.project)
            ForEach(LandingCards.runningBatches(card.batches), id: \.id) { b in
                LandingBatchCard(model: model, card: LandingCards.batchCard(b))
            }
            planned
            HStack(alignment: .firstTextBaseline, spacing: theme.spacingLarge) {
                Button { model.go(.landingHistory(card.project)) } label: { Text("History").touchTarget() }
                    .accessibilityIdentifier("landing-history:\(card.project)")
                if let debts = LandingCards.debtsLink(card) {
                    Button { model.go(.landingDebts(card.project)) } label: {
                        Text(debts).foregroundStyle(theme.attention).touchTarget()
                    }
                    .accessibilityIdentifier("landing-debts:\(card.project)")
                }
            }
            .buttonStyle(.borderless)
            .font(theme.small())
        }
        .animation(animation, value: key)
    }

    /// #4283: the next two planned batches, and how many more wait; the list is on the queue page.
    @ViewBuilder private var planned: some View {
        let waiting = LandingCards.waitingSummary(card)
        ForEach(waiting.planned, id: \.ordinal) { g in
            PlannedBatchCard(model: model, project: card.project, card: g)
        }
        if let more = waiting.more {
            WaitingMoreLine(model: model, project: card.project, text: more)
        }
    }
}

/// One problem of a project (#4284): on its card one line cut with "…", the whole text on hover
/// (a long press on touch); on its queue page all of it.
struct LandingProblemText: View {
    let model: MonitorModel
    let project: String
    let problem: LandingCards.Problem
    var oneLine = false
    @Environment(\.theme) private var theme

    private var identifier: String {
        switch problem.kind {
        case .drain: return "landing-drain:\(project)"
        case .developRed: return "landing-base-red:\(project)"
        case .developFlaky: return "landing-base-flaky:\(project)"
        case .developConfirming: return "landing-base-confirming:\(project)"
        case .freeze: return "landing-freeze:\(project)"
        case .hold: return "landing-hold:\(project)"
        case .settings: return "landing-settings:\(project)"
        }
    }

    var body: some View {
        if problem.warning {
            FlakyLine(model: model, project: project, line: oneLine ? problem.line : problem.full,
                      tests: problem.tests, oneLine: oneLine)
                .accessibilityIdentifier(identifier)
        } else {
            linked
        }
    }

    @ViewBuilder private var linked: some View {
        let text = LinkedText(model: model, text: oneLine ? problem.line : problem.full,
                              color: problem.attention ? theme.attention : theme.muted)
        Group {
            if oneLine {
                text.lineLimit(1).truncationMode(.tail).hint(problem.full)
            } else {
                text.fixedSize(horizontal: false, vertical: true)
            }
        }
        .accessibilityIdentifier(identifier)
    }
}

/// A planned batch on the Landing page (#4283): the shape of a running batch's card with a dashed
/// border, and no number or bar since it has neither yet. It opens the project's queue page.
struct PlannedBatchCard: View {
    let model: MonitorModel
    let project: String
    let card: LandingCards.PlannedCard
    @Environment(\.theme) private var theme

    func open() { model.go(.landingQueue(project)) }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
                Text(card.heading).font(theme.body(.semibold))
                Spacer(minLength: 0)
                Text(card.tasks).font(theme.small()).foregroundStyle(theme.muted)
            }
            if !card.line.isEmpty {
                Text(card.line).font(theme.body())
                    .lineLimit(2).fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(theme.spacing)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
        .overlay(RoundedRectangle(cornerRadius: theme.radius)
            .stroke(theme.muted.opacity(0.6), style: StrokeStyle(lineWidth: 1, dash: [4, 3])))
        .opensLandingPage(card.hover, label: "\(card.heading), \(card.tasks), \(card.line)",
                          menu: "Open queue", open: open)
        .accessibilityIdentifier("landing-planned:\(project):\(card.ordinal)")
    }
}

/// "+N more tasks waiting" under the planned cards, or "N tasks waiting" without them.
struct WaitingMoreLine: View {
    let model: MonitorModel
    let project: String
    let text: String
    @Environment(\.theme) private var theme

    func open() { model.go(.landingQueue(project)) }

    var body: some View {
        Text(text).font(theme.body()).foregroundStyle(theme.muted)
            .frame(maxWidth: .infinity, minHeight: CGFloat(PlatformFeatures.minTouchTarget), alignment: .leading)
            .opensLandingPage("", label: text, menu: "Open queue", open: open)
            .accessibilityIdentifier("landing-more:\(project)")
    }
}

extension View {
    /// How a card of the Landing page opens its page: a double-click on the Mac (also Return, the
    /// context menu and the accessibility action), a tap on iPhone and iPad. `hover` is the hover
    /// text without "Double-click to open", which the Mac adds.
    @ViewBuilder func opensLandingPage(_ hover: String, label: String, menu: String,
                                       open: @escaping () -> Void) -> some View {
        #if canImport(AppKit)
        let hint = [hover, "Double-click to open"].filter { !$0.isEmpty }.joined(separator: "\n")
        #else
        let hint = hover
        #endif
        let box = contentShape(Rectangle())
            .hint(hint)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(label)
            .accessibilityAddTraits(.isButton)
            .accessibilityAction { open() }
        #if canImport(AppKit)
        box
            .onTapGesture(count: 2) { open() }
            .focusable()
            .onKeyPress(.return) { open(); return .handled }
            .contextMenu { Button(menu) { open() } }
        #else
        box.onTapGesture { open() }
        #endif
    }
}

/// One running batch on the Landing page (#4282): its number and size, one line and a progress
/// bar. Everything else is on the batch page, opened by a double-click on the Mac (also Return,
/// the context menu and the accessibility action) and by a tap on iPhone and iPad.
struct LandingBatchCard: View {
    let model: MonitorModel
    let card: LandingCards.BatchCard
    @Environment(\.theme) private var theme
    @Environment(\.motion) private var motion
    @State private var progressMotion = LandingMotionMemory<Double?>()

    func open() { model.go(.landingBatch(card.id)) }

    var body: some View {
        let color = batchSeverityColor(card.severity, theme)
        let warned = card.severity == "warn" || card.severity == "stuck"
        return VStack(alignment: .leading, spacing: theme.spacingSmall) {
            HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
                Text(card.title).font(theme.body(.semibold))
                Spacer(minLength: 0)
                Text(card.tasks).font(theme.small()).foregroundStyle(theme.muted)
            }
            Text(card.line).font(theme.body()).foregroundStyle(color)
                .lineLimit(2).fixedSize(horizontal: false, vertical: true)
            if let p = card.progress {
                StepBar(fraction: p, color: color)
                    .animation(progressMotion.step(p, batch: card.id, epoch: model.landingEpoch) { _ in motion.normal }, value: p)
                    .accessibilityIdentifier("batch-progress:\(card.id)")
            }
        }
        .padding(theme.spacing)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
        .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(warned ? color : theme.muted.opacity(0.3)))
        .opensLandingPage(card.hover(), label: "\(card.title), \(card.tasks), \(card.hover())",
                          menu: "Open batch", open: open)
        .accessibilityIdentifier("landing-batch:\(card.id)")
    }
}

/// Chips for a planned group: rank, priority (the word), client-only. Nothing from an older daemon.
func groupChips(_ g: LandingCards.PlannedGroupRows) -> [String] {
    guard !(g.rankText.isEmpty && g.priority.isEmpty && !g.clientOnly && g.keptApart.isEmpty && g.waitsOn.isEmpty) else { return [] }
    var c = [g.rank]
    if !g.priority.isEmpty { c.append(g.priority) }
    if g.clientOnly { c.append("client-only") }
    return c
}

func batchChips(_ b: LandingCards.BatchBadges) -> [String] {
    var c: [String] = []
    if !b.priority.isEmpty { c.append(b.priority) }
    if b.clientOnly { c.append("client-only") }
    return c
}

/// Chips, the daemon's rank words and one linked line per reason (#2959); draws nothing when empty.
struct BadgeRow: View {
    let model: MonitorModel
    let chips: [String]
    let lines: [String]
    let rankText: String
    @Environment(\.theme) private var theme

    var body: some View {
        if !chips.isEmpty || !lines.isEmpty || !rankText.isEmpty {
            VStack(alignment: .leading, spacing: 2) {
                if !chips.isEmpty || !rankText.isEmpty {
                    HStack(spacing: theme.spacingSmall) {
                        ForEach(chips, id: \.self) { c in
                            Text(c).font(theme.small(.semibold)).borderedLabel(theme.muted)
                        }
                        if !rankText.isEmpty { Text(rankText).font(theme.small()).foregroundStyle(theme.muted) }
                    }
                }
                ForEach(lines, id: \.self) { l in
                    LinkedText(model: model, text: l, font: theme.small(), color: theme.muted)
                }
            }
        }
    }
}

/// One line per batch: where it is, who landed, who was parked, and why.
func batchText(_ b: Mason_V1_BatchLine) -> String {
    func list(_ v: [UInt64]) -> String { v.map { "#\($0)" }.joined(separator: " ") }
    var t = "Batch #\(b.id) · \(LandingCardText.batchSizeText(b)) \(b.project) \(b.stateText.isEmpty ? b.phase : b.stateText)\(b.running ? " (running)" : ""): \(list(b.tasks))"
    if !b.landed.isEmpty { t += ", landed \(list(b.landed))" }
    if !b.parked.isEmpty { t += ", parked \(list(b.parked))" }
    if !b.note.isEmpty { t += ". \(b.note)" }
    if !b.etaText.isEmpty { t += ". \(b.etaText)" }
    return t
}

/// The CI line under a batch: per workflow "pr-gate: 11 jobs · 1 queued · 2 running · 7 passed",
/// "· N failed" when any failed, and "queued for a runner" while no job has started.
func batchCiText(_ ci: Mason_V1_BatchCi) -> String {
    let parts = ci.workflows.map { w -> String in
        let total = w.queued + w.running + w.passed + w.failed
        if w.running + w.passed + w.failed == 0 { return "\(w.workflow): queued for a runner" }
        var t = "\(w.workflow): \(total) jobs · \(w.queued) queued · \(w.running) running · \(w.passed) passed"
        if w.failed > 0 { t += " · \(w.failed) failed" }
        return t
    }
    return "CI: " + (parts.isEmpty ? "queued for a runner" : parts.joined(separator: "; "))
}

func batchCiFailed(_ ci: Mason_V1_BatchCi) -> Bool { ci.workflows.contains { $0.failed > 0 } }

/// The run's address, only if it is http or https.
func batchCiURL(_ ci: Mason_V1_BatchCi) -> URL? {
    guard let u = URL(string: ci.url), ["http", "https"].contains(u.scheme?.lowercased() ?? "") else { return nil }
    return u
}

/// The text of a window's percentage, worded as the conformance runner words it.
func windowPercentText(_ w: Mason_V1_UsageWindow) -> String {
    if !w.reported { return "not reported yet" }
    if w.hasPercent_p { return "\(Int(w.percent.rounded()))%" }
    return "no percentage reported"
}

func tokenLineText(_ l: Mason_V1_TokenLine) -> String {
    var parts: [String] = []
    if l.hasInput_p { parts.append("in \(countText(l.input))") }
    if l.hasOutput_p { parts.append("out \(countText(l.output))") }
    if l.hasCacheRead_p { parts.append("cache read \(countText(l.cacheRead))") }
    if l.hasCacheWrite_p { parts.append("cache write \(countText(l.cacheWrite))") }
    if l.hasCost_p { parts.append(String(format: "$%.2f", l.costUsd)) }
    var who = ""
    if !l.account.isEmpty {
        var bits = [l.account, l.adapterName, l.model].filter { !$0.isEmpty }
        if l.durationMs > 0 { bits.append(String(format: "%.1f min", Double(l.durationMs) / 60_000)) }
        who = " [" + bits.joined(separator: ", ") + "]"
    }
    return "\(l.name): " + (parts.isEmpty ? "nothing reported" : parts.joined(separator: ", ")) + who + " (\(l.age))"
}

func countText(_ n: UInt64) -> String {
    if n < 1000 { return String(n) }
    if n < 1_000_000 { return String(format: "%.1fk", Double(n) / 1e3) }
    return String(format: "%.1fM", Double(n) / 1e6)
}

/// One provider account: its slots, each window as a bar with its reset, overage and
/// blocked text, spend for an api account, and tokens. Every figure carries its age.
struct UsageAccount: View {
    @Environment(\.theme) var theme
    let p: Mason_V1_ProviderStatus

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Text("\(p.name) (\(p.adapter), \(p.billing)): \(p.status), \(p.sessionsUsed) of \(p.sessionsLimit) sessions")
                .font(theme.body(.semibold))
                .accessibilityIdentifier("usage:\(p.name)")
            Text("warn at \(Int(p.warnAt * 100))%, overage \(p.overage)" + (p.monthlyBudgetUsd > 0 ? ", budget $\(Int(p.monthlyBudgetUsd))/month" : ""))
                .font(theme.small()).foregroundStyle(theme.muted)
            Text(p.hasSnapshot_p ? p.age : "nothing reported yet").font(theme.small()).foregroundStyle(theme.muted)
            ForEach(p.windows, id: \.id) { w in
                VStack(alignment: .leading, spacing: 2) {
                    Text("\(w.label): \(windowPercentText(w))" + (w.reported ? ", \(w.state)" : ""))
                        .font(theme.body())
                    if w.reported && w.hasPercent_p {
                        ProgressView(value: min(max(w.percent / 100, 0), 1))
                            .tint(w.state == "blocked" ? theme.attention : nil)
                    }
                    if w.reported {
                        Text(ProviderUsage.resetText(w) ?? "no reset time reported").font(theme.small()).foregroundStyle(theme.muted)
                        if !w.trend.isEmpty { Text(w.trend).font(theme.small()).foregroundStyle(theme.muted) }
                        Text(w.age).font(theme.small()).foregroundStyle(theme.muted)
                    }
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("usage-window:\(p.name):\(w.id)")
            }
            if p.hasSpend {
                let s = p.spend
                if s.hasSpend_p {
                    Text(String(format: "Spend: $%.2f today, $%.2f this week, $%.2f this month", s.todayUsd, s.weekUsd, s.monthUsd)
                        + (s.hasBudget_p ? String(format: " of $%.2f budget", s.budgetUsd) : "") + " (\(s.age))")
                        .font(theme.body())
                    if s.hasBudget_p && s.budgetUsd > 0 {
                        ProgressView(value: min(max(s.monthUsd / s.budgetUsd, 0), 1))
                    }
                } else {
                    Text("Spend: nothing reported yet").font(theme.body()).foregroundStyle(theme.muted)
                }
            }
            if !p.overageText.isEmpty { Text(p.overageText).font(theme.body()) }
            if !p.blockedText.isEmpty { Text(p.blockedText).font(theme.body()).foregroundStyle(theme.attention) }
            tokens(p.tokensWindow)
            tokens(p.tokensWeek)
            Text("Doing: \(p.doing)").font(theme.small()).foregroundStyle(theme.muted)
        }
    }

    @ViewBuilder
    func tokens(_ t: Mason_V1_UsageTokens) -> some View {
        if !(t.byProject.isEmpty && t.byModel.isEmpty && t.topTasks.isEmpty) {
            VStack(alignment: .leading, spacing: 2) {
                Text("Tokens, \(t.period)").font(theme.body(.semibold))
                ForEach(Array(t.byProject.enumerated()), id: \.offset) { _, l in Text("project " + tokenLineText(l)).font(theme.small()) }
                ForEach(Array(t.byModel.enumerated()), id: \.offset) { _, l in Text("model " + tokenLineText(l)).font(theme.small()) }
                ForEach(Array(t.topTasks.enumerated()), id: \.offset) { _, l in Text("task " + tokenLineText(l)).font(theme.small()) }
            }
        }
    }
}

struct HealthPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    /// The phone: Findings, Recurring jobs and Digest sit behind a disclosure.
    var compact = false
    /// Where the UI-thread numbers come from; tests inject fixed ones.
    var lateness: @MainActor () -> LatenessWindow = { MainThreadWatchdog.shared.recent() }

    var lastStall: @MainActor () -> MainThreadStall? = { MainThreadWatchdog.shared.lastStall() }

    /// The same for stalls taken while the app was in the background.
    var backgroundLateness: @MainActor () -> LatenessWindow = { MainThreadWatchdog.shared.recentBackground() }

    init(
        model: MonitorModel, compact: Bool = false, lateness: (@MainActor () -> LatenessWindow)? = nil,
        backgroundLateness: (@MainActor () -> LatenessWindow)? = nil
    ) {
        self.model = model
        self.compact = compact
        if let lateness { self.lateness = lateness }
        if let backgroundLateness { self.backgroundLateness = backgroundLateness }
    }

    static func backgroundLine(_ w: LatenessWindow) -> String { w.backgroundLine(windowMinutes: 10) }

    static func uiThreadLine(_ w: LatenessWindow) -> String { w.line(windowMinutes: 10) }

    /// A section; on the phone a disclosure group, closed.
    @ViewBuilder private func foldable<C: View>(_ title: String, @ViewBuilder _ c: () -> C) -> some View {
        if compact {
            let inner = c()
            DisclosureGroup {
                VStack(alignment: .leading, spacing: theme.spacingSmall) { inner }
                    .frame(maxWidth: .infinity, alignment: .leading)
            } label: {
                Text(title).font(theme.body(.semibold))
            }
        } else {
            section(title, theme: theme, c)
        }
    }

    var body: some View {
        RestoringScroll(model: model) {
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                Text("Health").font(theme.title())
                HealthConnectionLine(model: model)
                TimelineView(.periodic(from: .now, by: 2)) { _ in
                    VStack(alignment: .leading, spacing: 2) {
                        Text(Self.uiThreadLine(lateness())).font(theme.body())
                        if let stall = lastStall() {
                            StallReportRow(stall: stall, compact: compact)
                        }
                        Text(Self.backgroundLine(backgroundLateness())).font(theme.small())
                    }
                }
                if let h = model.health {
                    section("Resources", theme: theme) {
                        ForEach(h.resources, id: \.name) { r in
                            Text("\(r.name) (\(r.kind)): \(r.used) of \(r.limit) in use").font(theme.body())
                        }
                    }
                    Text(h.cpuLine).font(theme.body())
                    if let p = h.policyLine { Text(p).font(theme.body()) }
                    section("Waiting", theme: theme) {
                        if h.waiting.isEmpty { Text("Nothing is waiting.").font(theme.body()).foregroundStyle(theme.muted) }
                        ForEach(h.waiting, id: \.self) { Text($0).font(theme.body()) }
                    }
                }
                if let i = model.introspection {
                    SlowViewsSection(lines: i.slowViews)
                    foldable("Findings") {
                        if i.findings.isEmpty {
                            MascotPicture(id: "all_clear", points: MasonTokens.sizeMascotStatus)
                            Text("Nothing found yet.").font(theme.body()).foregroundStyle(theme.muted)
                        }
                        ForEach(i.findings, id: \.id) { f in
                            VStack(alignment: .leading) {
                                // `#id` is the finding's own number, not a task.
                                LinkedText(model: model, text: "#\(f.id) [\(f.verdict)] \(f.title) (proposal #\(f.task), metric \(f.metric))")
                                if !f.text.isEmpty { Text(f.text).font(theme.body()).foregroundStyle(theme.muted) }
                            }
                        }
                    }
                    foldable("Recurring jobs") {
                        ForEach(i.jobs, id: \.name) { j in
                            Text("\(j.name) (\(j.kind)): \(j.runs) run(s). \(j.status)").font(theme.body())
                        }
                    }
                    foldable("Digest (last 7 days)") {
                        ForEach(i.digest, id: \.self) { Text($0).font(theme.body()) }
                    }
                    section("Triage", theme: theme) {
                        Text(i.triageOn ? "On. \(i.triageWaiting) suggestion(s) wait for your review; triage never answers a question." : "Off.")
                            .font(theme.body())
                    }
                }
            }.padding(theme.spacingLarge)
        }
        // Once when the page appears, and again whenever the connection comes back while it is shown.
        .task(id: model.connected) { if model.connected { model.loadHealth() } }
    }
}

/// The Health page's "Slow views": nothing while there are none.
struct SlowViewsSection: View {
    @Environment(\.theme) var theme
    let lines: [String]

    var body: some View {
        if !lines.isEmpty {
            section("Slow views", theme: theme) {
                ForEach(Array(lines.enumerated()), id: \.offset) { Text($0.element).font(theme.small()) }
            }
        }
    }
}

/// The task page's log: observes only the live state, so a log line redraws this and nothing else.
struct LiveLogSection: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let live: LiveState

    var body: some View {
        if !live.liveLog.isEmpty {
            section("Log", theme: theme) {
                LinkedText(model: model, text: live.liveLog.joined(separator: "\n"), font: theme.mono(), selectable: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(theme.spacing)
                    .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
            }
        }
    }
}

/// The Health page's connection line, which shows the sequence number.
struct HealthConnectionLine: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let live: LiveState

    init(model: MonitorModel) {
        self.model = model
        self.live = model.live
    }

    var body: some View {
        Text(model.connected ? "Connected to masond. Event log at #\(live.lastSeq)." : "Not connected.")
            .font(theme.body())
    }
}

/// The running batches that offer Land now.
func landNowBatches(_ batches: [Mason_V1_BatchLine]) -> [Mason_V1_BatchLine] {
    batches.filter { $0.running && $0.allowedActions.contains("land_now") }
}

/// "Runs on" for one level (#834): the mode in force and where it came from, the four modes, and
/// "Follow MASON" / "Follow project" to clear the level's own choice. Owner devices that can act
/// only; a one-line confirm, then the pending label until the next view arrives.
struct PlacementControl: View {
    let model: MonitorModel
    let scope: PlacementScope
    /// The Projects card's layout: "Runs on" and the text wrap, Change sits under "Runs on".
    var stacked = false
    @Environment(\.theme) private var theme

    private var runsOn: some View {
        Text("Runs on").font(theme.body(.semibold)).reportFrame("runs-on")
    }

    private func placementText(_ p: Mason_V1_Placement) -> some View {
        Text(MonitorModel.placementText(p)).font(theme.body()).foregroundStyle(theme.muted)
            .fixedSize(horizontal: false, vertical: true)
            .reportFrame("placement-text")
            .accessibilityIdentifier("placement:\(id):text")
    }

    @ViewBuilder private func change(_ pending: String?) -> some View {
        if model.canSetPlacement(scope) {
            if let pending {
                Text(pending).font(theme.small()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("placement:\(id):pending")
            } else {
                Menu {
                    ForEach(placementModes, id: \.self) { m in
                        Button(m) { model.askPlacement(scope, mode: m) }
                    }
                    if let follow = scope.followLabel, model.canFollow(scope) {
                        Divider()
                        Button(follow) { model.askPlacement(scope, mode: "default") }
                    }
                } label: {
                    // The Projects card's Change is a touch target of its own.
                    if stacked { Text("Change").touchTarget() } else { Text("Change") }
                }
                .fixedSize()
                .reportFrame("change")
                .accessibilityIdentifier("placement:\(id)")
            }
        }
    }

    private var id: String {
        switch scope {
        case .global: return "global"
        case .project(let p): return "project:\(p)"
        case .task(let n): return "task:\(n)"
        }
    }

    var body: some View {
        if let p = model.placement(scope) {
            let pending = model.placementPendingLabel(scope)
            let asking = Binding(
                get: { model.placementAsk?.scope == scope },
                set: { if !$0 { model.cancelPlacement() } })
            Group {
                if stacked {
                    VStack(alignment: .leading, spacing: theme.spacingSmall) {
                        WrapLayout(spacing: theme.spacing) {
                            runsOn
                            placementText(p)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        change(pending)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                } else {
                    HStack(spacing: theme.spacing) {
                        runsOn
                        placementText(p)
                        change(pending)
                    }
                }
            }
            .alert(model.placementAsk?.confirmText ?? "", isPresented: asking) {
                Button("Change") { model.confirmPlacement() }
                Button("Cancel", role: .cancel) { model.cancelPlacement() }
            }
        }
    }
}

/// The Close window button of the next planned group: owner devices only (`shown`), one-line
/// confirm, then the pending label. It keeps the group's tests, which Land now skips.
struct CloseWindowButton: View {
    let model: MonitorModel
    let project: String
    let tasks: Int
    let shown: Bool

    var body: some View {
        if shown {
            let pending = model.closeWindowLabel(project: project)
            let ask = CloseWindowAsk(project: project, tasks: tasks)
            Button(pending ?? "Close window") { model.askCloseWindow(project: project, tasks: tasks) }
                .disabled(pending != nil)
                .accessibilityIdentifier("closewindow:\(project)")
                .alert(ask.confirmText, isPresented: Binding(get: { model.closeWindowAsk == ask }, set: { if !$0 { model.cancelCloseWindow() } })) {
                    Button("Close window") { model.confirmCloseWindow() }
                    Button("Cancel", role: .cancel) { model.cancelCloseWindow() }
                }
        }
    }
}

/// Tasks in a batch, then tasks still queued (in queue order).
func landingGroups(_ items: [Mason_V1_TaskLanding]) -> (landing: [Mason_V1_TaskLanding], queued: [Mason_V1_TaskLanding]) {
    (items.filter { $0.status == "in_batch" },
     items.filter { $0.status != "in_batch" }.sorted { $0.position < $1.position })
}

/// One running batch with its tasks (s788).
struct LandingBatchGroup {
    let batch: UInt64
    /// Absent when the daemon sent the task rows but not the batch line (an older daemon).
    let header: Mason_V1_BatchLine?
    let members: [Mason_V1_TaskLanding]
}

/// "Landing now": one group per running batch, in batch order, above the landing rows that
/// belong to no batch.
func landingLayout(_ items: [Mason_V1_TaskLanding], _ batches: [Mason_V1_BatchLine])
    -> (groups: [LandingBatchGroup], loose: [Mason_V1_TaskLanding]) {
    let landing = items.filter { $0.status == "in_batch" }
    let ids = Set(landing.map(\.batch).filter { $0 != 0 })
    let groups = ids.sorted().map { id in
        LandingBatchGroup(batch: id, header: batches.first { $0.id == id }, members: landing.filter { $0.batch == id })
    }
    return (groups, landing.filter { $0.batch == 0 })
}

/// "Batch #494 · 10 tasks · running suites · 17 min (usually ~6 min)", or with the suites in
/// flight "Batch #1010 · 6 tasks · running suites · cargo-workspace on GitHub · step 4 of 7
/// (cargo test) · 19 min".
func batchHeaderText(_ g: LandingBatchGroup) -> String {
    var parts = ["Batch #\(g.batch)"]
    parts.append(LandingCardText.batchSizeText(g.header, rows: g.members.count))
    guard let b = g.header else { return parts.joined(separator: " · ") }
    if b.suites.isEmpty || b.phaseWords.isEmpty {
        parts.append(b.stateText.isEmpty ? b.phase : b.stateText)
    } else {
        parts.append(b.phaseWords)
        for s in b.suites {
            parts.append("\(s.name) on \(s.place)")
            if !s.activity.isEmpty { parts.append(s.activity) }
            let count = batchSuiteCount(s)
            if !count.isEmpty { parts.append(count) }
        }
    }
    var time = "\(b.phaseMs / 60000) min"
    if b.typicalMs > 0 { time += " (usually ~\(max(1, b.typicalMs / 60000)) min)" }
    parts.append(time)
    return parts.joined(separator: " · ")
}

/// "1,212 of ~3,635 tests", "1,212 tests", or nothing before the first test is counted.
func batchSuiteCount(_ s: Mason_V1_BatchSuiteProgress) -> String {
    if s.done == 0 { return "" }
    if s.total == 0 { return "\(groupedDigits(s.done)) tests" }
    return "\(groupedDigits(s.done)) of \(s.totalExpected ? "~" : "")\(groupedDigits(s.total)) tests"
}

/// 1212 -> "1,212", whatever the locale: the daemon writes its numbers the same way.
private func groupedDigits(_ n: UInt64) -> String {
    let digits = Array(String(n))
    var out = ""
    for (i, c) in digits.enumerated() {
        if i > 0 && (digits.count - i) % 3 == 0 { out.append(",") }
        out.append(c)
    }
    return out
}

/// Stuck is the attention colour, a warning the slow (amber) one, else the normal text.
func batchSeverityColor(_ severity: String, _ theme: Theme) -> Color {
    switch severity {
    case "stuck": return theme.attention
    case "warn": return theme.slow
    default: return theme.text
    }
}

/// "▰▰▱▱" for phase 2 of 4.
func phaseBar(_ index: UInt32, _ total: UInt32) -> String {
    let n = Int(min(index, total))
    return String(repeating: "▰", count: n) + String(repeating: "▱", count: Int(total) - n)
}

/// "#5 Title: batch #3, running suites, phase 2 of 4 ▰▰▱▱, CI green, 4 min" or
/// "#6 Title: queued #1, behind 1 batch".
func landingItemText(_ i: Mason_V1_TaskLanding) -> String {
    // Under a batch header the row is only the task and its own standing (a daemon of protocol 2).
    if i.status == "in_batch" && !i.standing.isEmpty { return "\(i.key) \(i.title): \(i.standing)" }
    if i.status == "in_batch" {
        var t = "\(i.key) \(i.title): batch #\(i.batch), \(i.phase), phase \(i.phaseIndex) of \(i.phaseTotal) \(phaseBar(i.phaseIndex, i.phaseTotal))"
        if !i.ciState.isEmpty { t += ", CI \(i.ciState)" }
        return t + ", \(i.phaseMs / 60000) min"
    }
    return "\(i.key) \(i.title): queued #\(i.position), \(i.why)"
}

/// A detail page for one section of home (`mason://section/<name>`): only that section, with
/// the room to show a task's progress, step, why it waits, time in state, CPU share
/// and model on one wide row. The rows are the sidebar's, so they come in its order.
struct SectionPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let name: String
    /// A phone: each row is a column, not one wide line.
    var compact = false

    var body: some View {
        RestoringScroll(model: model, ready: model.home != nil) {
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                switch name {
                case "cpu":
                    CpuSection(model: model, cpu: model.cpu)
                case "disk":
                    DiskSection(model: model, disk: model.disk)
                case "compilation":
                    if let h = model.home, h.hasCompilation {
                        CompilationSection(model: model, c: h.compilation)
                    } else if model.home == nil {
                        section(MonitorModel.sectionTitle(name), theme: theme) {
                            ViewLoadingView(model: model, page: .home, name: MonitorModel.sectionTitle(name))
                        }
                    } else {
                        section(MonitorModel.sectionTitle(name), theme: theme) {
                            Text("Nothing is compiling.").font(theme.body()).foregroundStyle(theme.muted)
                        }
                    }
                case "intake":
                    IntakePage(model: model, compact: compact)
                case "needs_attention":
                    NeedsYouList(model: model, compact: compact)
                case "failed":
                    FailedList(model: model, compact: compact)
                default:
                    StageRows(model: model, name: name, compact: compact)
                }
            }
            .padding(theme.spacingLarge)
        }
        .accessibilityIdentifier("section-page:\(name)")
    }
}

/// One block per task that needs the owner: its link line, then the question with its options.
struct NeedsYouQuestions: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let items: [Mason_V1_AttentionItem]

    var body: some View {
        ForEach(items, id: \.task.id) { a in
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Button { model.go(.task(a.task.id)) } label: {
                    Text("\(a.task.project) \(a.task.key): \(a.task.title)")
                        .font(theme.body(.semibold)).foregroundStyle(theme.muted)
                }.buttonStyle(.plain)
                if a.hasCard { DecisionCardView(model: model, task: a.task.id, card: a.card) }
                if let w = model.waitingOnOwner(task: a.task.id) {
                    WaitingOnYou(label: w, task: a.task.id) { [model] in model.reopenInstructions(task: $0) }
                }
                if a.hasApproval { ApprovalView(model: model, task: a.task.id, approval: a.approval, project: a.task.project) }
                if a.hasOwnerAction { OwnerActionNeedView(model: model, task: a.task.id, need: a.ownerAction) }
            }
            .accessibilityIdentifier("needs-you:\(a.task.id)")
        }
    }
}

/// An owner-action task in Needs you: how far its steps are, the next one, and a button to the
/// task page, where the item cards (Done/Undo) live. The checklist itself is not copied here.
struct OwnerActionNeedView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let task: UInt64
    let need: Mason_V1_OwnerActionNeed

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            Text("Steps only you can do: \(need.done) of \(need.total) done")
                .font(theme.body(.semibold)).foregroundStyle(theme.attention)
                .accessibilityIdentifier("needs-you:owner-action:\(task)")
            if !need.name.isEmpty {
                let how = need.how.isEmpty ? "" : ": \(need.how)"
                Text("Next: \(need.name) (\(need.kind))\(how)")
                    .font(theme.body()).foregroundStyle(theme.attention)
            }
            Button("Open checklist") { model.go(.task(task)) }
                .accessibilityIdentifier("needs-you:open-checklist:\(task)")
        }
        .padding(theme.spacingSmall)
        .background(theme.attentionTint)
    }
}

/// The Needs you page: the questions as a plain vertical list (one column on a phone), no tiles.
struct NeedsYouList: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var compact = false

    var body: some View {
        let attention = model.needsYouItems
        section(MonitorModel.sectionTitle("needs_attention"), theme: theme, state: "needs_attention") {
            if let c = model.sectionCountText("needs_attention") {
                Text(c).font(theme.body()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("section-count:needs_attention")
            }
            if model.home == nil {
                ViewLoadingView(model: model, page: .home, name: MonitorModel.sectionTitle("needs_attention"))
            } else if attention.isEmpty {
                Text("Nothing here.").font(theme.body()).foregroundStyle(theme.muted)
            }
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                NeedsYouQuestions(model: model, items: attention)
            }
        }
    }
}

/// Task #2990: the visible height of the main pane, for the card lists that size themselves.
private struct TaskCardPageHeightKey: EnvironmentKey { static let defaultValue: CGFloat = 0 }
extension EnvironmentValues {
    var taskCardPageHeight: CGFloat {
        get { self[TaskCardPageHeightKey.self] }
        set { self[TaskCardPageHeightKey.self] = newValue }
    }
}

/// The card grid shared by the stage pages and Home: a grid of the size's width on a Mac, one fluid
/// column of the screen's width on a phone. The size is the view's fixed size, or when the view is on
/// Auto (the default) the one `TaskCardGrid.autoSize` picks from the grid's width, the room the list
/// may use and the number of cards (task #2990). A row that comes or goes fades, and the others slide
/// to their places (task #3769).
struct TaskCardGridView<Card: View>: View {
    @Environment(\.theme) private var theme
    let rows: [TaskRow]
    let model: MonitorModel
    let view: String
    let fallback: TaskCardSize
    var compact = false
    /// How many lists share the page's height (Home), and the least rows each gets.
    var share = 1
    var minRows = 1
    /// Which connection the rows came over, and whether the daemon has sent them at all.
    var epoch: UInt64 = 0
    var loaded = true
    let card: (TaskRow, CGFloat?, TaskCardSize) -> Card
    @Environment(\.motion) private var motion
    @State private var memory = CardGridMotionMemory()
    @Environment(\.taskCardPageHeight) private var pageHeight
    @State private var pageWidth: CGFloat = 0
    @State private var hold = TaskCardAutoHold()
    @State private var autoSize: TaskCardSize?
    /// The number of rows `autoSize` was picked for.
    @State private var autoCount: Int?

    init(rows: [TaskRow], model: MonitorModel, view: String, fallback: TaskCardSize, compact: Bool = false, share: Int = 1, minRows: Int = 1,
         epoch: UInt64 = 0, loaded: Bool = true,
         @ViewBuilder card: @escaping (TaskRow, CGFloat?, TaskCardSize) -> Card) {
        self.rows = rows; self.model = model; self.view = view; self.fallback = fallback; self.compact = compact
        self.share = share; self.minRows = minRows; self.epoch = epoch; self.loaded = loaded; self.card = card
    }

    private var isAuto: Bool { model.taskCardIsAuto(view: view, autoDefault: true) }
    /// The room the list may use: the page's height (an equal share on Home, less the fixed sections).
    private var room: CGFloat {
        share > 1 || minRows > 1 ? max(0, pageHeight - TaskCardGrid.homeFixedReserve) / CGFloat(max(1, share)) : pageHeight
    }
    private var choice: TaskCardSize {
        TaskCardGrid.autoSize(count: rows.count, width: pageWidth, height: room, minRows: minRows, zoom: theme.scale)
    }
    private var size: TaskCardSize {
        guard isAuto else { return model.taskCardSize(view: view, fallback: fallback) }
        // A new number of rows takes its size in the same pass, so both move together.
        if pageWidth > 0, let n = autoCount, n != rows.count { return choice }
        return autoSize ?? model.taskCardShownSize(view: view, fallback: fallback, autoDefault: true)
    }

    private func resolve() {
        guard isAuto, pageWidth > 0 else { return }
        let s = hold.update(choice: choice, count: rows.count)
        autoSize = s
        autoCount = rows.count
        model.reportTaskCardAutoSize(view: view, size: s)
    }

    var body: some View {
        let size = self.size
        let key = CardGridKey(rows)
        let animation = memory.step(key, project: model.project, epoch: epoch, loaded: loaded, motion: motion)
        Group {
            if compact {
                VStack(alignment: .leading, spacing: TaskCardGrid.gap) {
                    ForEach(rows, id: \.id) { r in
                        card(r, pageWidth > 0 ? pageWidth : size.box(zoom: theme.scale).width, size).transition(.opacity)
                    }
                }
                // minWidth 0: without it the frame never gets narrower than its cards, which have the
                // last measured width, so a narrower list would not be seen.
                .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            } else {
                LazyVGrid(columns: [GridItem(.adaptive(minimum: size.box(zoom: theme.scale).width, maximum: size.box(zoom: theme.scale).width), spacing: TaskCardGrid.gap, alignment: .topLeading)],
                          alignment: .leading, spacing: TaskCardGrid.gap) {
                    ForEach(rows, id: \.id) { r in card(r, nil, size).transition(.opacity) }
                }
            }
        }
        // Only the ids: a text push or a resize places the cards at once.
        .animation(animation, value: key)
        .background(GeometryReader { g in
            Color.clear.onAppear { pageWidth = g.size.width }.onChange(of: g.size.width) { _, w in pageWidth = w }
        })
        .onAppear { resolve() }
        .onChange(of: pageWidth) { _, _ in resolve() }
        .onChange(of: pageHeight) { _, _ in resolve() }
        .onChange(of: rows.count) { _, _ in resolve() }
        .onChange(of: model.prefsRevision) { _, _ in resolve() }
    }
}

/// The wide task rows of a stage page. Testing adds suite progress and Skip testing.
struct StageRows: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let name: String
    var compact = false

    var body: some View {
        let rows = model.sectionRows(name)
        let view = TaskCardGrid.sectionView(name)
        section(MonitorModel.sectionTitle(name), theme: theme, state: name, trailing: AnyView(
            TaskCardSizeControls(model: model, view: view, idPrefix: "cards:\(name)", fallback: TaskCardGrid.sectionDefault, autoDefault: true)
        )) {
            if name == "testing", !rows.isEmpty {
                Button(model.skipAllLabel(rows) ?? "Skip testing for all") { model.skipAllTests(rows) }
                    .buttonStyle(.bordered).accessibilityIdentifier("testing:skip-all")
                    .disabled(model.skipDisabledReason != nil || model.anySkipPending(rows))
                    .help(model.skipDisabledReason ?? "Skip testing for every task here that allows it")
                if let n = model.skipNotice ?? model.lastResult {
                    Text(n).font(theme.body()).foregroundStyle(theme.attention)
                        .accessibilityIdentifier("testing:skip-notice")
                }
            }
            if name == "landing", !rows.isEmpty {
                HStack {
                    ForEach(Array(Set(rows.map { $0.project })).sorted(), id: \.self) { p in
                        ExpressButton(model: model, project: p)
                    }
                }
                if let n = model.landNotice ?? model.lastResult {
                    Text(n).font(theme.body()).foregroundStyle(theme.attention)
                        .accessibilityIdentifier("landing:land-notice")
                }
            }
            if let c = model.sectionCountText(name) {
                Text(c).font(theme.body()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("section-count:\(name)")
            }
            if model.sidebar == nil {
                ViewLoadingView(model: model, page: .sidebar, name: MonitorModel.sectionTitle(name))
            } else if rows.isEmpty {
                Text("Nothing here.").font(theme.body()).foregroundStyle(theme.muted)
            }
            cards(rows, view: view)
        }
    }

    /// The cards: a grid of the size's width on a Mac, one fluid column of the screen's width on a phone.
    @ViewBuilder func cards(_ rows: [TaskRow], view: String) -> some View {
        TaskCardGridView(rows: rows, model: model, view: view, fallback: TaskCardGrid.sectionDefault, compact: compact,
                         epoch: model.sidebarEpoch, loaded: model.sidebar != nil) { r, width, size in
            card(r, size: size, width: width)
        }
    }

    /// One card; the page's per-card controls sit in its accessory slot.
    @ViewBuilder func card(_ r: TaskRow, size: TaskCardSize, width: CGFloat?) -> some View {
        let content = TaskCardContent(row: r, canAct: model.canAct, showAccount: true)
        TaskCard(content: content, size: size, width: width, model: model, open: { model.go(.task($0)) },
                 approve: Self.showsApprove(page: name, canAct: model.canAct, row: r) ? { model.approve($0) } : nil,
                 accessory: accessory(r))
            .accessibilityIdentifier("stage-row:\(name):\(r.id)")
    }

    func accessory(_ r: TaskRow) -> AnyView? {
        let skip = name == "testing" && model.canAct && r.allowedActions.contains("skip_test")
        guard skip else { return nil }
        return AnyView(VStack(alignment: .leading, spacing: 2) {
            if skip {
                Button(model.pendingLabel(task: r.id, action: "skip_test") ?? "Skip testing") { model.skipTest(r.id, step: r.step) }
                    .buttonStyle(.bordered).controlSize(.small).accessibilityIdentifier("testing:skip:\(r.id)")
                    .disabled(model.isBusy(task: r.id))
                if let e = model.actionError(task: r.id) {
                    Text(e).font(theme.small()).foregroundStyle(theme.attention)
                        .accessibilityIdentifier("testing:skip-error:\(r.id)")
                }
            }
        })
    }

    /// The detail line's text: the step, suite progress, why it waits, time in state and model.
    func detailText(_ r: TaskRow) -> String {
        [r.step.isEmpty ? "" : r.step,
         MonitorModel.suiteProgress(r),
         r.whyWaiting,
         Format.duration(ms: r.inState(now: model.daemonNow())),
         r.display.isEmpty ? r.model : r.display]
            .filter { !$0.isEmpty }.joined(separator: " · ")
    }

    /// Approve on a row of the proposed page: the sidebar row's rule.
    static func showsApprove(page: String, canAct: Bool, row: TaskRow) -> Bool {
        page == "proposed" && canAct && row.allowedActions.contains("approve")
    }
}


/// The task page's "Running on" line (#1156): where the task runs now, with the GitHub run's link.
struct RunningOnLine: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let text: String
    let runs: [HostRun]

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(text).font(theme.body()).foregroundStyle(theme.muted)
                .accessibilityIdentifier("running-on")
            ForEach(Array(runs.enumerated()), id: \.offset) { _, r in
                if let u = URL(string: r.url), Linkify.isWebURL(r.url) {
                    WebLink(title: "\(Hosts.hostName(r.host)): open on GitHub", url: u, font: theme.small())
                }
            }
        }
    }
}


/// One row of a test step's phase timeline: "run 5  cargo-workspace  run 45:50 on 1 of 8 runners" (#1587).
func stepPhaseText(_ p: Mason_V1_StepPhase) -> String {
    let s = Int(p.endMs >= p.startMs ? (p.endMs - p.startMs) / 1000 : 0)
    let span = s >= 3600
        ? String(format: "%d:%02d:%02d", s / 3600, s / 60 % 60, s % 60)
        : String(format: "%d:%02d", s / 60, s % 60)
    let what = p.phase == "wait" ? "waited" : p.phase
    let on = p.wanted > 0 ? " on \(p.granted) of \(p.wanted) runners" : ""
    return "run \(p.run)  \(p.suite)  \(what) \(span)\(on)"
}

/// The small notice on Home while any standing approval is on, with Turn off, so it is never forgotten.
struct StandingNotice: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        TimelineView(.periodic(from: .now, by: 30)) { _ in
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                ForEach(model.standingApprovals, id: \.project) { g in
                    HStack(spacing: theme.spacing) {
                        Text(g.notice(nowMs: model.daemonNow())).font(theme.small(.semibold))
                            .foregroundStyle(theme.attention)
                            .accessibilityIdentifier("home:standing:\(g.project)")
                        if model.canGrantStanding {
                            Button("Turn off") { model.clearStandingApproval(g.project) }
                                .accessibilityIdentifier("home:standing:\(g.project):off")
                        }
                    }
                }
            }
        }
    }
}


/// The detail page's "Priority" row: a menu while the daemon accepts a change and the viewer is the
/// owner, plain text otherwise. It shows `TaskRow.priority` only: a choice sends the command and the
/// row follows the daemon's next update. While the command is pending the menu is disabled and says
/// so; a refusal shows the daemon's message.
struct TaskPriorityRow: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let task: UInt64
    let level: String
    let canSet: Bool

    /// No row from an older daemon (empty level).
    static func shows(level: String) -> Bool { !level.isEmpty }
    /// A menu only while the daemon accepts a change and the viewer is the owner.
    static func isMenu(level: String, canSet: Bool, canAct: Bool) -> Bool { shows(level: level) && canSet && canAct }

    var body: some View {
        HStack(spacing: theme.spacingSmall) {
            Text("Priority").font(theme.body()).foregroundStyle(theme.muted)
            if canSet {
                Menu {
                    ForEach(TaskPriorityLevel.allCases, id: \.rawValue) { p in
                        Button {
                            if p.rawValue != level { model.setPriority(task, p.rawValue) }
                        } label: {
                            if p.rawValue == level {
                                Label(TaskPriorityLevel.title(p.rawValue), systemImage: "checkmark")
                            } else {
                                Text(TaskPriorityLevel.title(p.rawValue))
                            }
                        }
                    }
                } label: {
                    Text(TaskPriorityLevel.title(level)).font(theme.body(.semibold))
                        .foregroundStyle(theme.priorityColor(level))
                }
                .fixedSize()
                .disabled(model.pendingLabel(task: task, action: "set_priority") != nil)
                .accessibilityIdentifier("detail:priority-menu")
            } else {
                Text(TaskPriorityLevel.title(level)).font(theme.body(.semibold))
                    .foregroundStyle(theme.priorityColor(level))
                    .accessibilityIdentifier("detail:priority")
            }
            if let p = model.pendingLabel(task: task, action: "set_priority") {
                Text(p).font(theme.small()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("detail:priority-pending")
            }
            if let e = model.actionErrors[task], !e.isEmpty {
                Text(e).font(theme.small()).foregroundStyle(theme.attention)
                    .accessibilityIdentifier("detail:priority-error")
            }
        }
    }
}
