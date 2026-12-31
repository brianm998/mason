// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MasonTokens
import MonitorCore
import SwiftUI

/// Frames of the top bar, the two panes and the sidebar toggle in the window's space (tests only).
struct PaneProbe: PreferenceKey {
    static var defaultValue: [String: CGRect] = [:]
    static func reduce(value: inout [String: CGRect], nextValue: () -> [String: CGRect]) { value.merge(nextValue()) { $1 } }
}

extension View {
    func paneProbe(_ id: String) -> some View {
        background(GeometryReader { g in Color.clear.preference(key: PaneProbe.self, value: [id: g.frame(in: .named(RootView.windowSpace))]) })
    }
}

#if os(macOS)
/// The button that hides and shows the left panel: at the panel's upper right while it is shown,
/// over the main view's upper left while it is hidden (see `MainPane`).
struct SidebarToggleButton: View {
    let model: MonitorModel

    var body: some View {
        Button { model.toggleSidebar() } label: { Image(systemName: "sidebar.left") }
            .buttonStyle(.borderless)
            .touchTarget().hint("\(model.sidebarToggleTitle) (⌃⌘S)")
            .accessibilityLabel("\(model.sidebarToggleTitle) (⌃⌘S)")
            .accessibilityIdentifier("sidebar-toggle")
            .fixedSize()
            .paneProbe("sidebar-toggle")
    }
}
#endif

/// The sidebar, on every page. Pinned above the list: a Home row and search. In the
/// scrolling part: one collapsible section per state (the daemon's order and sorting),
/// then the other pages. `width` is the drawn width, already fitted to the window.
struct SidebarPane: View {
    @Environment(\.theme) var theme
    @Environment(\.motion) private var motion
    @State private var memory = SidebarMotionMemory()
    let model: MonitorModel
    let width: CGFloat?

    #if DEBUG
    /// Body evaluations, for the offscreen test that counts them.
    nonisolated(unsafe) static var evaluations = 0
    #endif

    var body: some View {
        #if DEBUG
        let _ = { Self.evaluations += 1 }()
        #endif
        let entries = model.sidebarEntries
        let shape = SidebarMotionInput(model: model, entries: entries)
        let animation = memory.step(shape, motion: motion)
        return VStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 0) {
                #if os(macOS)
                // The toggle has its own spot at the trailing end of the header row.
                HStack(spacing: 0) {
                    homeRow
                    SidebarToggleButton(model: model).padding(.trailing, theme.spacing)
                }
                #else
                homeRow
                #endif
                SearchBox(model: model).padding(theme.spacing)
            }
            Divider()
            ScrollViewReader { proxy in
                ScrollView {
                    // Lazy: only the rows near the viewport exist. Entries keep their `SidebarEntry.id`
                    // through ForEach, so rows keep identity and `scrollTo` reaches an unrealised header.
                    LazyVStack(alignment: .leading, spacing: 0) {
                        if model.searchMatchesNothing {
                            VStack(spacing: theme.spacing) {
                                MascotPicture(id: "no_results", points: MasonTokens.sizeMascotStatus)
                                Text(searchNoMatchText).font(theme.body()).foregroundStyle(theme.muted)
                                    .accessibilityIdentifier("search:no-results")
                            }.frame(maxWidth: .infinity).padding(theme.spacing)
                        }
                        if model.sidebar == nil {
                            ViewLoadingView(model: model, page: .sidebar).padding(theme.spacing)
                        }
                        ForEach(entries) { e in
                            entry(e).transition(.opacity)
                        }
                    }
                    // By the ids only: a row's new text does not animate the list.
                    .animation(animation, value: shape.ids)
                    .frame(width: width, alignment: .leading)
                }
                // A new project is a new scroll view: top offset, no stale content-height estimate from the
                // old list (#926). Later sidebar updates keep the project, so they keep the realised rows.
                .id(model.project)
                .onChange(of: model.scrollTarget) { _, target in scroll(target, proxy, appeared: false) }
                // The panel was hidden when the tile was clicked: it appears with the target already set.
                .onAppear { scroll(model.scrollTarget, proxy, appeared: true) }
            }
            ActiveSessionsPanel(model: model)
        }
        .frame(width: width)
        .background(theme.surface.opacity(0.6))
        .paneProbe("sidebar-pane")
    }

    /// Scrolls to a section a tile asked for, once: on a later turn, when the expanded section's rows
    /// are laid out (`SidebarScroll`). The pinned area is outside the ScrollView, so the top is below it.
    private func scroll(_ target: String?, _ proxy: ScrollViewProxy, appeared: Bool) {
        guard let t = target else { return }
        model.scrollTarget = nil
        let plan = SidebarScroll(motion: motion, appeared: appeared, unfolds: model.scrollTargetUnfolds)
        let tick = memory.nextScroll()
        DispatchQueue.main.asyncAfter(deadline: .now() + .milliseconds(plan.delayMs)) { [motion, memory] in
            // A later click has its own scroll.
            guard tick == memory.scrollTick else { return }
            motion.run(plan.animation) { proxy.scrollTo(SidebarEntry.headerId(t), anchor: .top) }
        }
    }

    @ViewBuilder func entry(_ e: SidebarEntry) -> some View {
        switch e {
        case .header(let sec): SectionHeader(model: model, section: sec)
        case .row(let r):
            RowView(
                row: r, selected: model.page == .task(r.id), canAct: model.canAct, clock: model.live, store: model.progress,
                approving: model.pendingLabel(task: r.id, action: "approve"), busy: model.isBusy(task: r.id),
                account: ProviderCards.accountLabel(r, accounts: model.accountCount),
                waiting: model.waitingOnOwner(task: r.id), reopen: { [model] id in model.reopenInstructions(task: id) },
                go: { [model] p in model.go(p) }, approve: { [model] id in model.approve(id) },
                menuAct: { [model] item, id in model.perform(item, task: id) }
            ).equatable()
        case .rule: Divider().padding(.vertical, theme.spacing)
        case .releasesRow(let project, let train, let count): releasesRow(project, train, count)
        case .pageLink(let title, let page):
            pageLink(title, icon: Self.icon(page), page: page)
        }
    }

    @ViewBuilder func releasesRow(_ project: String, _ train: Mason_V1_TrainReleases, _ count: Int) -> some View {
        let dot = Releases.statusDot(train)
        Button { model.openReleases(project: project) } label: {
            HStack(alignment: .top, spacing: theme.spacingSmall) {
                Circle().fill(Self.dotColor(dot, theme)).frame(width: 8, height: 8).padding(.top, 5)
                Text(Releases.sidebarLine(project: project, train: train, trainCount: count))
                    .font(theme.body()).fixedSize(horizontal: false, vertical: true)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.horizontal, theme.spacing).padding(.vertical, theme.spacingSmall + 2)
            .background(model.page == .releases ? theme.accent.opacity(0.18) : Color.clear)
        }
        .buttonStyle(.plain).touchTarget()
        .accessibilityIdentifier(Releases.sidebarId(project))
    }

    static func dotColor(_ d: Releases.Dot, _ theme: Theme) -> Color {
        switch d {
        case .idle: return theme.muted
        case .running: return theme.accent
        case .failed: return theme.attention
        case .unconfirmed: return theme.slow
        case .unconfigured: return theme.muted.opacity(0.4)
        }
    }

    static func icon(_ p: Page) -> String {
        switch p {
        case .landing: return "arrow.down.to.line"
        case .releases: return "shippingbox"
        case .timeline: return "chart.bar.xaxis"
        case .projects: return "square.grid.2x2"
        case .hosts: return "server.rack"
        case .usage: return "gauge"
        case .pipeline: return "point.3.connected.trianglepath.dotted"
        case .settings: return "gearshape"
        default: return "heart.text.square"
        }
    }

    var homeRow: some View {
        Button { model.goHome() } label: {
            Label("Home", systemImage: "house")
                .font(theme.body(.semibold))
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(theme.spacing)
                .background(model.page == .home ? theme.accent.opacity(0.18) : Color.clear)
        }
        .buttonStyle(.plain).touchTarget()
        .accessibilityIdentifier("sidebar:home")
    }

    #if DEBUG
    /// Page-link titles whose body has run, for the offscreen scroll test.
    nonisolated(unsafe) static var realisedLinks = Set<String>()
    #endif

    @ViewBuilder func pageLink(_ title: String, icon: String, page: Page) -> some View {
        #if DEBUG
        let _ = { Self.realisedLinks.insert(title) }()
        #endif
        Button { model.go(page) } label: {
            Label(title, systemImage: icon)
                .font(theme.body())
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, theme.spacing).padding(.vertical, theme.spacingSmall + 2)
                .background(model.page == page ? theme.accent.opacity(0.18) : Color.clear)
        }
        .buttonStyle(.plain).touchTarget()
        .accessibilityIdentifier("sidebar:\(title.lowercased().replacingOccurrences(of: " ", with: "-"))")
    }
}

struct SearchBox: View {
    @Environment(\.theme) var theme
    @Bindable var model: MonitorModel
    @FocusState private var focused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            HStack {
                Image(systemName: "magnifyingglass").foregroundStyle(theme.muted)
                TextField("Search: name, title, body", text: $model.search.text)
                    .focused($focused)
                    .onChange(of: model.searchFocusTick) { _, _ in focused = true }
                    .textFieldStyle(.plain)
                    .font(theme.body())
                    .accessibilityIdentifier("search")
            }
            .padding(theme.spacingSmall + 2)
            .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.background))
            .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(theme.border))
            HStack(spacing: theme.spacing) {
                Toggle("name", isOn: $model.search.inName)
                Toggle("title", isOn: $model.search.inTitle)
                Toggle("body", isOn: $model.search.inBody)
            }
            .toggleStyle(.checkbox)
            .font(theme.small())
        }
    }
}

struct SectionHeader: View {
    @Environment(\.theme) var theme
    @Environment(\.motion) private var motion
    let model: MonitorModel
    let section: SidebarSection

    #if DEBUG
    /// Section states whose header body has run, for the offscreen scroll test.
    nonisolated(unsafe) static var realised = Set<String>()
    /// Body evaluations, for the offscreen test that counts them.
    nonisolated(unsafe) static var evaluations = 0
    #endif

    var body: some View {
        #if DEBUG
        let _ = { Self.realised.insert(section.state); Self.evaluations += 1 }()
        #endif
        let open = model.isExpanded(section)
        let count = model.countText(section)
        HStack(spacing: 0) {
        Button { motion.run(motion.normal) { model.toggle(section) } } label: {
            HStack(spacing: theme.spacingSmall) {
                Image(systemName: "chevron.right").rotationEffect(.degrees(open ? 90 : 0)).frame(width: theme.cell)
                StateIcon(state: section.state)
                Text(section.title).font(theme.body(.semibold)).lineLimit(1).truncationMode(.tail)
                Spacer(minLength: 0)
                Text(count)
                    .font(theme.body(.semibold)).lineLimit(1).fixedSize().layoutPriority(1)
                    .foregroundStyle(section.state == "needs_attention" && section.count > 0 ? theme.attention : theme.muted)
            }
            .padding(.leading, theme.spacing).padding(.vertical, theme.spacingSmall + 2)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain).touchTarget()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(section.title), \(count), \(open ? "expanded" : "collapsed")")
        .accessibilityIdentifier("section:\(section.state)")
        if let page = Page.sectionPage(section.state) {
            Button { model.go(page) } label: {
                Image(systemName: "chevron.right").font(theme.body(.semibold)).foregroundStyle(theme.muted)
                    .padding(.horizontal, theme.spacing).padding(.vertical, theme.spacingSmall + 2)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain).touchTarget().hint("Open the \(section.title) page")
            .accessibilityLabel("Open \(section.title)")
            .accessibilityIdentifier("section-open:\(section.state)")
        } else {
            Color.clear.frame(width: theme.spacing)
        }
        }
    }
}

/// A sidebar row: key and title, project, activity, time in state, progress
/// cells, the model when one is running, and a link for each blocker.
struct RowView: View, Equatable {
    @Environment(\.theme) var theme
    let row: TaskRow
    let selected: Bool
    let canAct: Bool
    /// Read for the clock offset only; never observed, so a change to it does not redraw the row.
    let clock: LiveState
    let store: ProgressStore
    /// Task #522: what the row's Approve says while its command is pending (nil: nothing pending).
    var approving: String? = nil
    var busy = false
    /// The phone's list also shows the test-immune and diagnosis marks the Mac sidebar leaves to the task page.
    var showMarks = false
    /// Task 2180: the account the task runs on, set only when there is more than one account.
    var account: String? = nil
    /// The owner option whose dialog was opened and not sent: "waiting on you: <label>" in red.
    var waiting: String? = nil
    var reopen: (UInt64) -> Void = { _ in }
    let go: (Page) -> Void
    let approve: (UInt64) -> Void
    /// Land now and Cancel from the context menu.
    var menuAct: (TaskMenuItem, UInt64) -> Void = { _, _ in }

    /// Rows are redrawn only when what they show changes; the closures and the clock do not count.
    static func == (a: RowView, b: RowView) -> Bool {
        a.row == b.row && a.selected == b.selected && a.canAct == b.canAct && a.approving == b.approving && a.busy == b.busy && a.showMarks == b.showMarks
            && a.account == b.account && a.waiting == b.waiting
            && a.clock === b.clock && a.store === b.store
    }

    #if DEBUG
    /// Body evaluations, for the offscreen test that counts them.
    nonisolated(unsafe) static var evaluations = 0
    #endif

    /// The menu's items that only need the row's own closures act here; the rest go to the model
    /// through `act` (set by the sidebar), so the row stays free of the model.
    private func run(_ item: TaskMenuItem) {
        switch item {
        case .open: go(.task(row.id))
        case .copyId: CommandPasteboard.copy(String(row.id))
        case .copyLink: CommandPasteboard.copy(TaskMenu.link(id: row.id))
        case .landNow, .cancel: menuAct(item, row.id)
        }
    }

    var body: some View {
        #if DEBUG
        let _ = { Self.evaluations += 1 }()
        #endif
        VStack(alignment: .leading, spacing: 0) {
            Button { go(.task(row.id)) } label: { cardLabel }
            .buttonStyle(.plain).touchTarget()
            .pointingHand()
            #if !canImport(AppKit)
            .hoverEffect(.highlight)
            #endif
            .contextMenu {
                ForEach(TaskMenu.items(canAct: canAct, allowedActions: Array(row.allowedActions)), id: \.title) { item in
                    Button(item.title) { run(item) }
                }
            }
            if row.issue != 0 || !row.blockers.isEmpty { issueBlock }
            if let waiting {
                WaitingOnYou(label: waiting, task: row.id, reopen: reopen)
                    .padding(.horizontal, TaskCardLayout.leftPad).padding(.top, 3)
            }
        }
        .padding(.horizontal, theme.spacing).padding(.vertical, SidebarCardLook.gap / 2)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(spokenLabel)
        .accessibilityIdentifier("row:\(row.state):\(row.id)")
    }

    private var spokenLabel: String {
        var label: String = "\(row.key) \(row.title), \(row.project), \(row.state)"
        if !row.waitingOn.isEmpty { label += ", " + CardFade.phrase(waitingOn: row.waitingOn) }
        if let badge = TaskBadgeStyle(row.hasBadge ? row.badge : nil) { label += ", " + badge.spoken }
        return label
    }

    private var issueBlock: some View {
        VStack(alignment: .leading, spacing: 2) {
            if row.issue != 0 {
                HStack(spacing: theme.spacing) {
                    if let url = URL(string: row.issueURL), !row.issueURL.isEmpty {
                        WebLink(title: "issue #\(row.issue)", url: url, font: theme.small())
                            .accessibilityIdentifier("issue:\(row.id)")
                    } else {
                        Text("issue #\(row.issue)").font(theme.small()).foregroundStyle(theme.muted)
                    }
                    if row.state == "proposed" && canAct && row.allowedActions.contains("approve") {
                        Button { approve(row.id) } label: { Text(approving ?? "Approve").pill(prominent: true) }
                            .buttonStyle(.plain).touchTarget()
                            .disabled(busy)
                            .accessibilityIdentifier("row:\(row.id):approve")
                    }
                }
            }
            if !row.blockers.isEmpty {
                BlockerLine(label: "blocked by", ids: row.blockers, font: theme.small(), limit: 3,
                            moreTask: row.id) { go(.task($0)) }
                    .accessibilityIdentifier("row:\(row.id):blocked-by")
            }
        }
        .padding(.horizontal, TaskCardLayout.leftPad).padding(.top, 3)
    }

    private var cardLabel: some View {
        let status = TaskCardContent.status(forState: row.state)
        let tone = GraphTone(status: status)
        let badge = TaskBadgeStyle(row.hasBadge ? row.badge : nil)
        let shape = RoundedRectangle(cornerRadius: SidebarCardLook.radius)
        return VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 2) {
                HStack(alignment: .firstTextBaseline, spacing: theme.spacingSmall) {
                    Text(row.key).font(theme.body(.semibold)).underline().fixedSize()
                    Text(row.title).font(theme.body()).underline().lineLimit(2)
                }
                Text("\(row.project), \(activity)")
                    .font(theme.small()).opacity(0.9).lineLimit(2)
                if let mark = MonitorModel.runOnMarker(row) {
                    Text(mark).font(theme.small()).opacity(0.9)
                        .accessibilityIdentifier("row:\(row.id):run-on")
                }
                if let account {
                    Text(account).font(theme.small()).opacity(0.9).lineLimit(1)
                        .accessibilityIdentifier("row:\(row.id):account")
                }
                if !row.proposal.isEmpty {
                    Text(row.proposal).font(theme.small()).opacity(0.9)
                        .accessibilityIdentifier("row:\(row.id):proposal")
                }
                if showMarks, let marks = TaskCardContent(row: row).marks {
                    Text(marks).font(theme.small()).opacity(0.9)
                        .accessibilityIdentifier("row:\(row.id):marks")
                }
                metaLine
                LiveProgress(live: store.entry(row.id), fallback: row.progress) { cells in
                    if let c = cells.running { ProgressLine(clock: clock, cell: c, tint: theme.background) }
                }
            }
            .padding(.leading, TaskCardLayout.leftPad).padding(.top, TaskCardLayout.topPad)
            .padding(.trailing, TaskCardLayout.rightPad).padding(.bottom, 4)
            .frame(maxWidth: .infinity, alignment: .leading)
            LiveProgress(live: store.entry(row.id), fallback: row.progress) { cells in
                if let bar = GraphProgressBar(cells: cells, status: status) {
                    CardBarView(bar: bar, showCount: false, theme: theme,
                                context: ProgressMotionContext(task: row.id, stamp: store.entry(row.id).stamp))
                } else {
                    Color.clear.frame(height: TaskCardLayout.barBlock(hasCount: false))
                }
            }
        }
        .foregroundStyle(theme.background)
        .background(shape.fill(theme.graph(tone, waiting: !row.waitingOn.isEmpty)))
        .clipShape(shape)
        .overlay(alignment: .topTrailing) {
            if let badge {
                TaskBadgeView(style: badge, diameter: 14).padding(3)
                    .accessibilityIdentifier("row:\(row.id):badge")
            }
        }
        .overlay { if selected { shape.strokeBorder(theme.accent, lineWidth: SidebarCardLook.ring) } }
        .contentShape(Rectangle())
    }

    /// The time / typical / cells / model / icon line, in one `MetaLayout` (one measurement per
    /// row). Pieces give way in order as the panel narrows: the model first, then the typical
    /// range, then the cells wrap under the time.
    var metaLine: some View {
        MetaLayout(spacing: theme.spacing, lineSpacing: 2) {
            durationText.metaRole(.duration)
            if !row.typical.isEmpty {
                Text(row.typical).font(theme.small()).opacity(0.9).lineLimit(1)
                    .droppable().metaRole(.typical)
            }
            if !row.display.isEmpty || !row.model.isEmpty {
                Text(row.display.isEmpty ? row.model : row.display)
                    .font(theme.small()).opacity(0.9).lineLimit(1)
                    .droppable().metaRole(.model)
            }
            StateIcon(state: row.state).metaRole(.icon)
        }
    }

    var durationText: some View {
        RowDuration(row: row, clock: clock, color: theme.background.opacity(0.9), bold: row.slow)
    }

    var activity: String { QueueWait.line(row) }

}

/// Pinned at the bottom of the sidebar, under the list: every open owner session the owner is
/// part of (a task's, the pipeline's health), each with a marker while it is replying or waits
/// for the owner. Hidden when there are none. Clicking one opens its dialog.
struct ActiveSessionsPanel: View {
    @Environment(\.theme) var theme
    @Environment(\.features) var features
    #if os(macOS)
    @Environment(\.openWindow) private var openWindow
    #endif
    let model: MonitorModel

    /// A New Project session opens the wizard's window; the others their chat dialog.
    private func openSession(_ s: Mason_V1_ActiveSession) {
        #if os(macOS)
        if s.kind == "newproject" || model.newProject?.session == s.id {
            model.resumeNewProject(s.id)
            openWindow(id: NewProjectWindowID)
            return
        }
        #endif
        model.openSession(s.id, from: .panel, kind: s.kind)
    }

    /// The panel's own lines, the banner's, and those of a popup or sheet that has closed.
    private func showsHere(_ n: HandoffNotice) -> Bool {
        switch n.origin {
        case .panel, .banner: return true
        case .review: return model.reviewPopup == nil
        case .history: return !model.sessionHistoryOpen
        case .task, .help, .diagnosis: return false
        }
    }

    var body: some View {
        let sessions = model.header?.activeSessions ?? []
        if features.agentSessions, let title = ActiveSessions.title(sessions) {
            VStack(alignment: .leading, spacing: 0) {
                Divider()
                Text(title).font(theme.small(.semibold)).foregroundStyle(theme.muted)
                    .padding(.horizontal, theme.spacing).padding(.top, theme.spacing)
                    .accessibilityIdentifier("active-sessions-title")
                ForEach(sessions, id: \.id) { s in
                    Button { openSession(s) } label: {
                        HStack(spacing: theme.spacing) {
                            Text(s.label).font(theme.body()).lineLimit(1)
                            Spacer(minLength: 0)
                            let marker = ActiveSessions.marker(s)
                            if !marker.isEmpty {
                                Text(marker).font(theme.small()).foregroundStyle(s.working ? theme.accent : theme.attention)
                            }
                        }
                        .padding(.horizontal, theme.spacing).padding(.vertical, theme.spacing / 2)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).touchTarget()
                    .accessibilityIdentifier("active-session:\(s.id)")
                    if !s.handoffApp.isEmpty {
                        HandoffControls(model: model, session: s.id, origin: .panel)
                            .padding(.horizontal, theme.spacing).padding(.bottom, theme.spacingSmall)
                    }
                }
                HandoffNoticeLine(model: model) { showsHere($0) }
                    .padding(.horizontal, theme.spacing)
                Button { model.showSessionHistory() } label: {
                    Text("History…").font(theme.small()).foregroundStyle(theme.link)
                        .padding(.horizontal, theme.spacing).padding(.vertical, theme.spacing / 2)
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain).touchTarget()
                .accessibilityIdentifier("active-sessions-history")
            }
            .padding(.bottom, theme.spacing)
        }
    }
}

/// The owner-session dialog (s364, s1661): the chat, then End session and Close. The button row
/// and the chat header stay inside the sheet at any size; the sheet opens, and grows, to give the
/// transcript its normal height while the screen has room (s4806).
struct OwnerSessionSheet: View {
    @Environment(\.theme) var theme
    @Environment(\.features) var features
    let model: MonitorModel
    /// How far the transcript is below its normal height.
    @State private var lacking: CGFloat = 0

    var body: some View {
        let fit = ChatSheetFit.frame(for: features)
        VStack(alignment: .leading, spacing: theme.spacing) {
            // Takes what the button row leaves; what still does not fit is cut from the bottom.
            ChatView(model: model)
                .environment(\.chatInSheet, true)
                .frame(minHeight: 0, maxHeight: .infinity, alignment: .top)
                .clipped()
            HStack {
                Spacer(minLength: 0)
                Button("End session") { model.endOwnerSession() }
                    .disabled(!(model.ownerSession.map(ChatControls.canEnd) ?? false))
                    .accessibilityIdentifier("chat-end")
                // While a turn runs Esc is Stop's.
                Button("Close") { model.closeOwnerSession() }
                    .keyboardShortcut(model.ownerSession.map(ChatControls.escapeStops) == true ? nil : .cancelAction)
                    .accessibilityIdentifier("chat-close")
                    .chatSheetPart(.close)
            }
            .fixedSize(horizontal: false, vertical: true)
            .chatSheetPart(.buttons)
            .layoutPriority(1)
        }
        .padding(theme.spacingLarge)
        // The ideal width too, so the height asked for counts a header that wraps at that width.
        .frame(minWidth: fit.width, idealWidth: fit.width, minHeight: fit.height)
        .frame(maxWidth: fit.width == nil ? .infinity : nil, maxHeight: fit.height == nil ? .infinity : nil)
        .chatSheetPart(.sheet)
        .onPreferenceChange(ChatSheetFramesKey.self) { frames in
            lacking = frames[.transcript].map { max(0, (ChatTranscriptView.normalHeight - $0.height).rounded(.up)) } ?? 0
        }
        #if os(macOS)
        .background { if fit.height != nil { SheetGrower(lacking: lacking) } }
        #endif
        .accessibilityIdentifier("owner-session-sheet")
    }
}

#if os(macOS)
/// A sheet's window does not follow its content, so this makes it taller by what the content
/// lacks. It acts only when that changes, and never while the owner is resizing.
private struct SheetGrower: NSViewRepresentable {
    let lacking: CGFloat

    final class GrowerView: NSView {
        var lacking: CGFloat = 0 {
            didSet { if lacking != oldValue { schedule() } }
        }

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            schedule()
        }

        /// The first measurement can arrive before the sheet is attached to its parent, so a
        /// few later turns try again.
        private func schedule(tries: Int = 10) {
            guard lacking > 0, tries > 0 else { return }
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.05) { [weak self] in
                guard let self, self.lacking > 0 else { return }
                guard let window = self.window, let parent = window.sheetParent,
                      let screen = window.screen ?? parent.screen
                else { return self.schedule(tries: tries - 1) }
                guard !window.inLiveResize else { return }
                var frame = window.frame
                // The top edge stays where it is, so the room is what is left below it.
                let height = ChatSheetFit.grown(
                    frame.height, by: self.lacking, room: frame.maxY - screen.visibleFrame.minY)
                guard height > frame.height else { return }
                frame.origin.y -= height - frame.height
                frame.size.height = height
                window.setFrame(frame, display: true, animate: false)
            }
        }
    }

    func makeNSView(context: Context) -> GrowerView { GrowerView() }
    func updateNSView(_ view: GrowerView, context: Context) { view.lacking = lacking }
}
#endif

/// Task #2218: the sidebar task card's own measures (the rest come from `TaskCardLayout`).
enum SidebarCardLook {
    /// The gap between two cards, the same at every width.
    static let gap: CGFloat = 6
    /// The selected card's accent ring.
    static let ring: CGFloat = 2
    static let radius: CGFloat = 6
}

/// What the meta line shows at a width: the pieces give way in this order.
enum MetaFit: Int, Comparable {
    case all, noModel, noTypical, wrapped
    static func < (a: MetaFit, b: MetaFit) -> Bool { a.rawValue < b.rawValue }

    /// The first variant whose pieces fit `available` on one line; `wrapped` when none does.
    /// Widths are ideal widths; a piece that is absent has width nil.
    static func choose(
        available: CGFloat, spacing: CGFloat, duration: CGFloat, typical: CGFloat?, cells: CGFloat?,
        model: CGFloat?, icon: CGFloat
    ) -> MetaFit {
        func fits(_ parts: [CGFloat?]) -> Bool {
            let w = parts.compactMap { $0 }
            return w.reduce(0, +) + spacing * CGFloat(max(0, w.count - 1)) <= available
        }
        if fits([duration, typical, cells, model, icon]) { return .all }
        if fits([duration, typical, cells, icon]) { return .noModel }
        if fits([duration, cells, icon]) { return .noTypical }
        return .wrapped
    }
}

enum MetaRole: Int { case duration, typical, cells, model, icon }

struct MetaRoleKey: LayoutValueKey { static let defaultValue = MetaRole.duration }

extension View {
    func metaRole(_ r: MetaRole) -> some View { layoutValue(key: MetaRoleKey.self, value: r) }

    /// A piece the meta line may drop: it sizes to its content when asked for its ideal size, but
    /// is clipped to whatever width it is given, so a zero width shows nothing.
    func droppable() -> some View {
        fixedSize().frame(minWidth: 0, maxWidth: .greatestFiniteMagnitude, alignment: .leading).clipped()
    }
}

/// One layout for the row's meta line, replacing four alternative variants.
struct MetaLayout: Layout {
    let spacing: CGFloat
    let lineSpacing: CGFloat

    struct Cache {
        var ideal: [CGSize] = []
        var roles: [MetaRole] = []
        func width(_ r: MetaRole) -> CGFloat? { roles.firstIndex(of: r).map { ideal[$0].width } }
    }

    func makeCache(subviews: Subviews) -> Cache {
        Cache(ideal: subviews.map { $0.sizeThatFits(.unspecified) }, roles: subviews.map { $0[MetaRoleKey.self] })
    }

    func fit(_ c: Cache, width: CGFloat) -> MetaFit {
        MetaFit.choose(
            available: width, spacing: spacing, duration: c.width(.duration) ?? 0, typical: c.width(.typical),
            cells: c.width(.cells), model: c.width(.model), icon: c.width(.icon) ?? 0)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) -> CGSize {
        let ideals = cache.ideal
        let full = ideals.map(\.width).reduce(0, +) + spacing * CGFloat(max(0, ideals.count - 1))
        let w: CGFloat
        if let pw = proposal.width, pw.isFinite { w = pw } else { w = full }
        let mode = fit(cache, width: w)
        return CGSize(width: w, height: height(cache, mode))
    }

    private func height(_ c: Cache, _ mode: MetaFit) -> CGFloat {
        func h(_ r: MetaRole) -> CGFloat { c.roles.firstIndex(of: r).map { c.ideal[$0].height } ?? 0 }
        let top = max(h(.duration), h(.icon))
        switch mode {
        case .wrapped: return c.roles.contains(.cells) ? top + lineSpacing + h(.cells) : top
        case .noTypical: return max(top, h(.cells))
        case .noModel: return max(top, h(.cells), h(.typical))
        case .all: return max(top, h(.cells), h(.typical), h(.model))
        }
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) {
        let mode = fit(cache, width: bounds.width)
        let rowH = mode == .wrapped
            ? max(cache.roles.firstIndex(of: .duration).map { cache.ideal[$0].height } ?? 0,
                  cache.roles.firstIndex(of: .icon).map { cache.ideal[$0].height } ?? 0)
            : bounds.height
        var x = bounds.minX
        for (i, sv) in subviews.enumerated() {
            let role = cache.roles[i]
            let size = cache.ideal[i]
            let shown: Bool
            switch role {
            case .typical: shown = mode <= .noModel
            case .model: shown = mode == .all
            default: shown = true
            }
            if !shown {
                sv.place(at: CGPoint(x: bounds.minX, y: bounds.minY), anchor: .topLeading, proposal: ProposedViewSize(width: 0, height: size.height))
                continue
            }
            let one = ProposedViewSize(size)
            switch role {
            case .icon:
                sv.place(at: CGPoint(x: bounds.maxX, y: bounds.minY + rowH / 2), anchor: .trailing, proposal: one)
            case .cells where mode == .wrapped:
                sv.place(at: CGPoint(x: bounds.minX, y: bounds.minY + rowH + lineSpacing), anchor: .topLeading, proposal: one)
            default:
                sv.place(at: CGPoint(x: x, y: bounds.minY + rowH / 2), anchor: .leading, proposal: one)
                x += size.width + spacing
            }
        }
    }
}

/// The time in state, counted from the row's `stateSinceMs` on the shared one-second tick.
struct RowDuration: View {
    @Environment(\.theme) var theme
    let row: TaskRow
    let clock: LiveState
    let color: Color
    /// A slow task's time is bold (the card's colour is already the status colour).
    var bold = false
    @ObservedObject private var ticker = SharedTick.shared

    var body: some View {
        Text(Format.duration(ms: row.inState(now: clock.daemonNow(ticker.now))))
            .font(theme.small(bold ? .bold : .regular)).foregroundStyle(color)
            .lineLimit(1).fixedSize()
            .onAppear { SharedTick.shared.join() }
            .onDisappear { SharedTick.shared.leave() }
    }
}

/// "waiting on you: <label>" in red with "Open instructions", while an owner option's dialog is
/// opened and not sent.
struct WaitingOnYou: View {
    @Environment(\.theme) var theme
    let label: String
    let task: UInt64
    let reopen: (UInt64) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(OwnerStepsRules.waitingLine(label)).font(theme.small(.semibold)).foregroundStyle(theme.attention)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("waiting:\(task)")
            Button("Open instructions") { reopen(task) }
                .buttonStyle(.plain).font(theme.small(.semibold)).underline().foregroundStyle(theme.attention)
                .accessibilityIdentifier("waiting:\(task):open-instructions")
        }
    }
}
