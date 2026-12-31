// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// The iPhone's root (#2313): a tab bar of Home, Tasks, Landing and More, each its own
/// NavigationStack over `model.phoneTabs`. The Home tab's badge is the attention count.
struct PhoneTabRoot: View {
    @Environment(\.theme) var theme
    @Bindable var model: MonitorModel
    let windowHeight: CGFloat
    let setHeight: (CGFloat) -> Void
    let openAttention: () -> Void
    let add: () -> Void
    let improve: () -> Void
    /// The space the whole tab view is given, measured once on a background that fills the
    /// proposal (never on content whose width depends on it, which looped: #2752).
    @State private var tabSize = CGSize(width: 0, height: 1)
    /// Called with each new measured size (tests count these writes).
    var onMeasure: (CGSize) -> Void = { _ in }

    var body: some View {
        tabs
            .background {
                Color.clear.onGeometryChange(for: CGSize.self) { $0.size } action: { size in
                    if tabSize != size {
                        tabSize = size
                        onMeasure(size)
                    }
                    setHeight(size.height)
                }
            }
            // The model's page follows what the selected tab shows.
            .onChange(of: model.phoneTabs.selected) { _, _ in syncModel() }
            .onChange(of: model.phoneTabs.current.stack) { _, _ in syncModel() }
            .onChange(of: model.page) { _, page in model.phoneTabs.follow(page) }
    }

    #if canImport(UIKit)
    private var tabs: some View {
        TabView(selection: $model.phoneTabs.selected) {
            ForEach(PhoneTab.allCases, id: \.self) { tab in
                tabStack(tab)
                    .tabItem { Label(tab.title, systemImage: tab.icon) }
                    .badge(tab == .home ? (PhoneTab.attentionBadge(model.attention) ?? 0) : 0)
                    .tag(tab)
            }
        }
    }
    #else
    /// macOS only draws the phone for tests and offscreen pictures, where a native tab view does
    /// not render offscreen: the selected tab's stack over a plain bar with the same items.
    private var tabs: some View {
        VStack(spacing: 0) {
            tabStack(model.phoneTabs.selected)
            Divider()
            HStack {
                ForEach(PhoneTab.allCases, id: \.self) { tab in
                    VStack(spacing: 2) {
                        Image(systemName: tab.icon)
                        Text(tab.title).font(.caption2)
                    }
                    .overlay(alignment: .topTrailing) {
                        if tab == .home, let n = PhoneTab.attentionBadge(model.attention) {
                            Text("\(n)").font(.caption2).foregroundStyle(.white)
                                .padding(.horizontal, 4).background(Capsule().fill(.red)).offset(x: 10, y: -4)
                        }
                    }
                    .foregroundStyle(tab == model.phoneTabs.selected ? Color.accentColor : Color.secondary)
                    .frame(maxWidth: .infinity)
                    .contentShape(Rectangle())
                    .onTapGesture { model.phoneTabs.selected = tab }
                }
            }
            .padding(.vertical, 6)
        }
    }
    #endif

    private func syncModel() {
        let tab = model.phoneTabs.selected
        let page = model.phoneTabs.stack(tab).last ?? (tab == .landing ? .landing : .home)
        if model.page != page { model.go(page) }
    }

    private func path(_ tab: PhoneTab) -> Binding<[Page]> {
        Binding(get: { model.phoneTabs.stack(tab) }, set: { model.phoneTabs.replace($0, in: tab) })
    }

    private func tabStack(_ tab: PhoneTab) -> some View {
        NavigationStack(path: splitPath(tab)) {
            content(tab)
            .onChange(of: model.phoneTabs.stack(tab)) { _, stack in
                // A tap in the split's list pushed a page: keep only that one.
                if isSplit, stack.count > 1, let last = stack.last { model.phoneTabs.selectInSplit(last) }
            }
            .phoneChrome(model: model, title: tab == .home ? "MASON" : tab.title, open: openAttention, add: add, improve: improve)
            .toolbar {
                if tab == .home {
                    ToolbarItem(placement: .secondaryAction) {
                        NavigationLink { PhoneChatsScreen(model: model) } label: { Image(systemName: "bubble.left.and.bubble.right") }
                            .accessibilityLabel("Chats").accessibilityIdentifier("phone-chats")
                    }
                }
            }
            .navigationDestination(for: Page.self) { page in
                PhoneDetailScreen(model: model, page: page)
                    .phoneChrome(model: model, title: phoneTitle(page, model: model), open: openAttention, add: add, improve: improve)
            }
        }
    }

    private var shape: PhoneLandscape.Shape {
        PhoneLandscape.shape(width: tabSize.width, height: tabSize.height)
    }

    private var isSplit: Bool {
        if case .split = shape { return true }
        return false
    }

    /// In the split the right pane shows the page, so the navigation path stays empty.
    private func splitPath(_ tab: PhoneTab) -> Binding<[Page]> {
        isSplit ? .constant([]) : path(tab)
    }

    @ViewBuilder private func content(_ tab: PhoneTab) -> some View {
        switch PhoneLandscape.shape(width: tabSize.width, height: tabSize.height) {
        case .split(let listWidth, _):
            HStack(spacing: 0) {
                VStack(spacing: 0) {
                    PhoneNotificationBar(model: model, windowHeight: windowHeight)
                    root(tab)
                }
                .bannerMotion(model) { BannerMotionKey(phone: model.phoneNotificationSummary()) }
                .frame(width: listWidth)
                Divider()
                if let page = PhoneLandscape.detail(stack: model.phoneTabs.stack(tab)) {
                    PhoneDetailScreen(model: model, page: page).frame(maxWidth: .infinity)
                } else {
                    Text("Choose an item").foregroundStyle(.secondary)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        case .stack(let contentWidth):
            VStack(spacing: 0) {
                PhoneNotificationBar(model: model, windowHeight: windowHeight)
                root(tab)
            }
            .bannerMotion(model) { BannerMotionKey(phone: model.phoneNotificationSummary()) }
            .frame(maxWidth: contentWidth)
            .frame(maxWidth: .infinity)
        }
    }

    @ViewBuilder private func root(_ tab: PhoneTab) -> some View {
        switch tab {
        case .home:
            PhoneDetailScreen(model: model, page: .home)
        case .tasks:
            PhoneTasksScreen(model: model, add: add)
        case .landing:
            RestoringScroll(model: model, ready: model.landing != nil) {
                VStack(alignment: .leading, spacing: 0) {
                    LandingPage(model: model, compact: true, scrolls: false)
                    LandedPage(model: model, compact: true, scrolls: false)
                }
            }
            .background(theme.background)
        case .more:
            PhoneMoreScreen(model: model, improve: improve)
        }
    }
}

/// The Tasks tab: the state sections as collapsible lists with counts, searched by title, key and
/// project, with the project filter and Add task in the bar.
struct PhoneTasksScreen: View {
    @Environment(\.motion) private var motion
    @State private var memory = SidebarMotionMemory()
    @Bindable var model: MonitorModel
    let add: () -> Void
    @State private var query = ""
    @State private var collapsed: Set<String> = []
    /// A swiped Cancel waiting for its confirmation.
    @State private var cancelAsk: UInt64?

    var body: some View {
        let shape = SidebarMotionInput(model: model, query: query, collapsed: collapsed)
        let animation = memory.step(shape, motion: motion)
        return List {
            if model.sidebar == nil {
                ViewLoadingView(model: model, page: .sidebar).listRowSeparator(.hidden)
            }
            ForEach(model.sidebar?.sections ?? [], id: \.state) { sec in
                let rows = sec.rows.filter { PhoneSearch.matches($0, query: query) }
                if query.isEmpty || !rows.isEmpty {
                    Section {
                        if !collapsed.contains(sec.state) || !query.isEmpty {
                            ForEach(rows, id: \.id) { r in
                                RowView(
                                    row: r, selected: false, canAct: model.canAct, clock: model.live, store: model.progress,
                                    approving: model.pendingLabel(task: r.id, action: "approve"), busy: model.isBusy(task: r.id),
                                    showMarks: true, account: ProviderCards.accountLabel(r, accounts: model.accountCount),
                                    go: { model.phoneTabs.show($0) }, approve: { [model] id in model.approve(id) }
                                )
                                .equatable()
                                .transition(.opacity)
                                .listRowSeparator(.hidden)
                                .listRowInsets(EdgeInsets())
                                .swipeActions(edge: .trailing, allowsFullSwipe: false) {
                                    ForEach(PhoneSwipe.items(canAct: model.canAct, allowedActions: r.allowedActions), id: \.title) { item in
                                        switch item {
                                        case .landNow:
                                            Button { model.perform(.landNow, task: r.id) } label: { Text("Land now") }
                                                .tint(.green)
                                                .accessibilityIdentifier("swipe:\(r.id):land_now")
                                        case .cancel:
                                            Button(role: .destructive) { cancelAsk = r.id } label: { Text("Cancel") }
                                                .accessibilityIdentifier("swipe:\(r.id):cancel")
                                        default: EmptyView()
                                        }
                                    }
                                }
                            }
                        }
                    } header: { header(sec, shown: rows.count) }
                }
            }
        }
        .animation(animation, value: shape.ids)
        .searchable(text: $query, prompt: "Title, #id or project")
        .confirmationDialog("Cancel this task?", isPresented: Binding(
            get: { cancelAsk != nil }, set: { if !$0 { cancelAsk = nil } }
        ), titleVisibility: .visible) {
            Button("Cancel task", role: .destructive) {
                if let id = cancelAsk { model.perform(.cancel, task: id) }
                cancelAsk = nil
            }
            Button("Keep", role: .cancel) { cancelAsk = nil }
        }
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button(action: add) { Image(systemName: "plus") }
                    .accessibilityLabel("Add task").accessibilityIdentifier("phone-add-task")
            }
        }
        .accessibilityIdentifier("phone-tasks")
    }

    private func header(_ sec: SidebarSection, shown: Int) -> some View {
        let open = !collapsed.contains(sec.state)
        return HStack(spacing: 4) {
            Button {
                motion.run(motion.normal) {
                    if open { collapsed.insert(sec.state) } else { collapsed.remove(sec.state) }
                }
            } label: {
                HStack(spacing: 4) {
                    Image(systemName: "chevron.right").rotationEffect(.degrees(open ? 90 : 0))
                        .font(.footnote).accessibilityHidden(true)
                    PhoneStateIcon(state: sec.state)
                    Text("\(sec.title) (\(query.isEmpty ? model.countText(sec) : String(shown)))")
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("section-toggle:\(sec.state)")
            Spacer(minLength: 0)
            if let page = Page.sectionPage(sec.state) {
                Button { model.phoneTabs.show(page) } label: { Image(systemName: "chevron.right") }
                    .accessibilityLabel("Open \(sec.title)")
                    .accessibilityIdentifier("section-open:\(sec.state)")
            }
        }
    }
}

/// The More tab: the pages that are not daily work, then Mute and Improve.
struct PhoneMoreScreen: View {
    @Bindable var model: MonitorModel
    let improve: () -> Void

    /// The rows that open a page, in the order they show.
    struct PageRow {
        let title: String
        let icon: String
        let id: String
        let page: Page
    }

    static let pageRows: [PageRow] = [
        PageRow(title: "Projects", icon: "square.grid.2x2", id: "more:projects", page: .projects),
        PageRow(title: "LLM Providers", icon: "gauge", id: "more:usage", page: .usage),
        PageRow(title: "Releases", icon: "shippingbox", id: "more:releases", page: .releases),
        PageRow(title: "Health", icon: "heart.text.square", id: "more:health", page: .health),
        PageRow(title: "Settings", icon: "gearshape", id: "more:settings", page: .settings),
    ]

    func open(_ row: PageRow) { model.phoneTabs.show(row.page) }

    var body: some View {
        List {
            NavigationLink { PhoneChatsScreen(model: model) } label: {
                Label("Chats", systemImage: "bubble.left.and.bubble.right")
            }
            .accessibilityIdentifier("more:chats")
            ForEach(Self.pageRows, id: \.id) { row in
                PhoneNavRow(title: row.title, icon: row.icon, id: row.id) { open(row) }
            }
            Toggle("Mute", isOn: $model.muted).accessibilityIdentifier("more:mute")
            if !model.selfProject.isEmpty {
                Button("Improve the pipeline", action: improve).accessibilityIdentifier("more:improve")
            }
        }
    }
}
