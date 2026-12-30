// SPDX-License-Identifier: GPL-3.0-or-later

import MasonMascot
import MasonTokens
import MonitorCore
import SwiftUI

/// The phone's root (Part 17, #2313): a tab bar (Home, Tasks, Landing, More), each tab its own
/// stack; choosing a row pushes its page on the tab that owns it, with Back to return. The navigation bar carries a compact
/// status line (connection, paused, the attention count); banners sit above the list.
/// Every page the Mac monitor has is here but the pipeline editor (`PhoneLayout.phoneHasNo`).
/// Speech is off on the phone: this app never installs a speech sink or claims to speak.
public struct PhoneRootView: View {
    let model: MonitorModel
    @Environment(\.colorScheme) private var scheme
    @State private var adding = false
    @State private var windowHeight: CGFloat = 800
    @State private var improving = false
    #if !canImport(AppKit)
    @Environment(\.scenePhase) private var scenePhase
    #endif

    public init(model: MonitorModel, pushed: [Page] = [], tab: PhoneTab? = nil) {
        self.model = model
        if let tab { model.phoneTabs.selected = tab }
        for page in pushed { model.phoneTabs.show(page) }
    }

    /// The model's navigation, shared with the pad layout.
    public var body: some View {
        let theme = Theme(dark: scheme == .dark, scale: model.textScale)
        Group {
            if model.header == nil {
                PhoneStartView(model: model)
            } else {
                stack
            }
        }
        .rootDialogs(model)
        .environment(\.theme, theme)
        .environment(\.features, .phone)
        .foregroundStyle(theme.text)
        #if !canImport(AppKit)
        .onChange(of: scenePhase, initial: true) { _, phase in SharedTick.shared.setVisible(phase == .active) }
        #endif
        .onAppear {
            SharedTick.shared.model = model
            // Arriving from the pad layout: show the page it was on.
            var n = model.phoneTabs
            n.follow(model.page)
            if n != model.phoneTabs { model.phoneTabs = n }
        }
        .onOpenURL { url in if let p = Page.from(url: url) { model.open(url: url); model.phoneTabs.follow(p) } }
    }

    private var stack: some View {
        PhoneTabRoot(model: model, windowHeight: windowHeight, setHeight: { windowHeight = $0 },
                     openAttention: openAttention, add: { adding = true }, improve: { improving = true })
            .sheet(isPresented: $adding) { AddTaskSheet(model: model, isPresented: $adding) }
            .sheet(isPresented: $improving) { ImprovePopup(model: model, isPresented: $improving, allowsReview: false) }
    }

    /// The attention count in the status line opens the first task that needs the owner.
    private func openAttention() {
        if let t = model.firstNeedingYou { select(.task(t)) } else { select(.home) }
    }

    private func select(_ page: Page) { model.phoneTabs.show(page) }
}

/// The title of a pushed page.
@MainActor
func phoneTitle(_ page: Page, model: MonitorModel) -> String {
    switch page {
    case .home: return "Home"
    case .task(let id):
        if let r = model.taskDetail?.row, r.id == id, !r.key.isEmpty { return r.key }
        return "#\(id)"
    case .landing: return "Landing"
    case .landed: return "Landed"
    case .releases: return "Releases"
    case .release(let id): return "Release #\(id)"
    case .downloads: return "Downloads"
    case .diagnosis(let id): return "Diagnosis \(id)"
    case .landingBatch(let id): return "Batch #\(id)"
    case .landingHistory(let p): return "\(p) batches"
    case .landingDebts(let p): return "\(p) debts"
    case .landingQueue(let p): return "Landing queue: \(p)"
    case .usage: return "LLM Providers"
    case .health: return "Health"
    case .settings: return "Settings"
    case .pipeline: return "Pipeline"
    case .graph: return "Task graph"
    case .timeline: return "Timeline"
    case .projects: return "Projects"
    case .hosts: return "Hosts"
    case .section(let name): return MonitorModel.sectionTitle(name)
    }
}

extension MonitorModel {
    /// A pause banner is up.
    var isPaused: Bool { (header?.banners ?? []).contains { $0.kind == "paused" } }
}

/// The compact status line: the connection, paused, and the attention count. A tap on it opens
/// the first task that needs the owner while any does.
struct PhoneStatusLine: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let open: () -> Void

    var text: String {
        PhoneLayout.statusLine(connected: model.connected, reconnecting: model.reconnecting,
                               paused: model.isPaused, attention: model.attention)
    }

    var body: some View {
        Button(action: open) {
            Text(text).font(.footnote)
                .foregroundStyle(model.attention > 0 ? theme.attention : theme.muted)
                .lineLimit(1).minimumScaleFactor(0.7)
        }
        .buttonStyle(.plain)
        .allowsHitTesting(model.attention > 0)
        .accessibilityIdentifier("phone-status")
    }
}

extension View {
    /// The navigation bar every phone screen has: a title, the status line, and a menu with the
    /// project filter, add task, improve and mute.
    func phoneChrome(model: MonitorModel, title: String, open: @escaping () -> Void,
                     add: @escaping () -> Void, improve: @escaping () -> Void) -> some View {
        modifier(PhoneChrome(model: model, title: title, open: open, add: add, improve: improve))
    }
}

struct PhoneChrome: ViewModifier {
    @Bindable var model: MonitorModel
    let title: String
    let open: () -> Void
    let add: () -> Void
    let improve: () -> Void
    @Environment(\.iosChrome) var ios

    func body(content: Content) -> some View {
        content
            .navigationTitle(title)
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .toolbar {
                if ios != nil { ToolbarItem(placement: .navigation) { ConnectionPillView(model: model) } }
                ToolbarItem(placement: .principal) { PhoneStatusLine(model: model, open: open) }
                ToolbarItem(placement: .primaryAction) {
                    Menu {
                        Picker("Project", selection: $model.project) {
                            Text("All projects").tag("")
                            ForEach(model.header?.projects ?? [], id: \.self) { Text($0).tag($0) }
                        }
                        .onChange(of: model.project) { _, _ in model.subscribe?() }
                        Button("Add task", action: add)
                        if !model.selfProject.isEmpty { Button("Improve the pipeline", action: improve) }
                        Toggle("Mute", isOn: $model.muted)
                    } label: { Image(systemName: "ellipsis.circle") }
                    .accessibilityLabel("Menu")
                    .accessibilityIdentifier("phone-menu")
                }
            }
    }
}

/// Shown until the first header arrives: the whole start image fitted to the screen width on a
/// plain deep-blue ground (the robot is left, the word right, so no crop), the real connection
/// status beneath it, and no progress bar. Later disconnects never bring it back.
struct PhoneStartView: View {
    let model: MonitorModel
    @ScaledMetric(relativeTo: .body) private var gap = CGFloat(MasonTokens.sizeSpacingLarge)

    var body: some View {
        VStack(spacing: gap) {
            if let img = Mascot.brand("start_image") {
                img.resizable().scaledToFit().frame(maxWidth: .infinity).accessibilityHidden(true)
            }
            Text(status).foregroundStyle(.white).accessibilityIdentifier("start-status")
            if let retry = model.retryLink, model.linkStatus?.hasPrefix("Can't reach") == true {
                Button("Retry") { retry() }.buttonStyle(.borderedProminent).accessibilityIdentifier("start-retry")
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Color(red: 2 / 255, green: 46 / 255, blue: 134 / 255).ignoresSafeArea())
    }

    private var status: String {
        if let link = model.linkStatus { return link }
        if model.connected { return "Connecting…" }
        return model.reconnecting ? "Daemon restarting, reconnecting…" : "Looking for the daemon…"
    }
}

/// A task state's mascot image on the phone: 20 pt in tiles and section headers, 24 pt trailing
/// on rows, growing with Dynamic Type. Decorative, never tinted; an unknown state draws nothing.
struct PhoneStateIcon: View {
    let state: String
    @ScaledMetric private var small = CGFloat(MasonTokens.sizeMascotIconSmall)
    @ScaledMetric private var large = CGFloat(MasonTokens.sizeMascotIcon)
    var trailing = false

    init(state: String, trailing: Bool = false) {
        self.state = state
        self.trailing = trailing
    }

    var body: some View {
        if let image = Mascot.icon(state, size: trailing ? MasonTokens.sizeMascotIcon : MasonTokens.sizeMascotIconSmall) {
            let side = trailing ? large : small
            image.resizable().frame(width: side, height: side).accessibilityHidden(true)
        }
    }
}

/// A row of the sidebar that pushes a page: a label, its icon and a chevron.
struct PhoneNavRow: View {
    let title: String
    let icon: String
    let id: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack {
                Label(title, systemImage: icon)
                Spacer(minLength: 0)
                Image(systemName: "chevron.right").font(.footnote).foregroundStyle(.secondary).accessibilityHidden(true)
            }
        }
        .accessibilityIdentifier(id)
    }
}

/// One task in a section: the key and title (wrapping, never cut), its activity and why it
/// waits beneath, and the state icon at the end.
struct PhoneTaskRow: View {
    let row: TaskRow
    /// When set, the wait line's task numbers are links (the row then is not a Button: a link
    /// inside a button's label cannot be clicked on its own).
    var model: MonitorModel? = nil

    var body: some View {
        HStack(alignment: .top) {
            VStack(alignment: .leading, spacing: 2) {
                Text("\(row.key) \(row.title)").fixedSize(horizontal: false, vertical: true)
                if !row.activity.isEmpty {
                    if let model {
                        LinkedText(model: model, text: row.activity, font: .caption, color: .secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    } else {
                        Text(row.activity).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    }
                }
                if let badge = diagnosisBadge(row.diagnosis) {
                    Text(badge).font(.caption).foregroundStyle(.secondary)
                }
                if row.hasWait {
                    Text(QueueWait.badge(row.wait.cause)).font(.caption.weight(.semibold)).foregroundStyle(.orange)
                        .accessibilityIdentifier("wait:badge")
                }
                if !row.whyWaiting.isEmpty {
                    if let model {
                        LinkedText(model: model, text: row.whyWaiting, font: .caption, color: .secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    } else {
                        // A bare row (no model): previews and layout tests.
                        Text(row.whyWaiting).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    }
                }
            }
            Spacer(minLength: 0)
            PhoneStateIcon(state: row.state, trailing: true)
        }
    }
}
