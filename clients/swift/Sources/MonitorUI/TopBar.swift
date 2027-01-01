// SPDX-License-Identifier: GPL-3.0-or-later

import MasonMascot
import MasonProtocol
import MonitorCore
import SwiftUI

/// The top bar, on every page: home over back and forward; the attention indicator
/// (only while something needs a look) over the project filter; LLM usage (5-hour
/// over weekly); one count tile per state; a 2x2 grid of add task, improve, mute, voice.
struct TopBar: View {
    @Environment(\.theme) var theme
    @Bindable var model: MonitorModel
    /// Called with the frames of the mascot and the tiles (tests only).
    var onProbe: (([String: CGRect]) -> Void)?
    @State private var adding = false
    @State private var improving = false
    @State private var voices = false
    @State private var notices = false

    #if DEBUG
    /// Body evaluations, for the offscreen test that counts them.
    nonisolated(unsafe) static var evaluations = 0
    #endif

    /// The icon buttons after Home: needs you (red with a badge while anything does), graph, timeline, projects, hosts.
    func pageShortcuts(columns: Int) -> some View {
        let rows = stride(from: 0, to: TopBarShortcut.all.count, by: columns).map { Array(TopBarShortcut.all[$0..<min($0 + columns, TopBarShortcut.all.count)]) }
        return VStack(alignment: .leading, spacing: theme.spacingSmall) { ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
          HStack(spacing: theme.spacingSmall) {
            ForEach(row, id: \.identifier) { sc in
                let look = sc.identifier == "nav:needs-you" ? TopBarShortcut.needsYouLook(attention: model.attention) : nil
                Button { model.go(sc.page) } label: {
                    Image(systemName: sc.symbol)
                        .foregroundStyle(look?.useAttentionColour == true ? theme.attention : Color.primary)
                        .overlay(alignment: .topTrailing) {
                            if let b = look?.badge {
                                Text(b).font(theme.small(.semibold)).foregroundStyle(theme.attention)
                                    .lineLimit(1).fixedSize().offset(x: 8, y: -8)
                            }
                        }
                        .fixedSize()
                }
                .buttonStyle(.bordered)
                .overlay(RoundedRectangle(cornerRadius: 6).stroke(sc.isSelected(current: model.page) ? Color.accentColor : Color.clear, lineWidth: 2))
                .touchTarget().hint(sc.help)
                .accessibilityIdentifier(sc.identifier)
                .accessibilityAddTraits(sc.isSelected(current: model.page) ? .isSelected : [])
            }
          }
        } }
        .fixedSize()
    }

    var body: some View {
        #if DEBUG
        let _ = { Self.evaluations += 1 }()
        #endif
        // Width is freed in a defined order: the mascot shrinks (to its minimum, inside
        // each form), then the count tiles wrap into two rows, and only then the usage
        // text and the info summary truncate. The last form is the fallback.
        ViewThatFits(in: .horizontal) {
            barContent(twoRows: false, squeeze: false)
            barContent(twoRows: true, squeeze: false)
            barContent(twoRows: true, squeeze: true)
        }
        .font(theme.body())
        .padding(theme.spacing)
        .fixedSize(horizontal: false, vertical: true)
        .background(theme.surface)
        .onPreferenceChange(Probe.self) { onProbe?($0) }
        .sheet(isPresented: $adding) { AddTaskSheet(model: model, isPresented: $adding) }
        .sheet(isPresented: $improving) { ImprovePopup(model: model, isPresented: $improving) }
        #if os(macOS)
        .sheet(isPresented: Binding(get: { model.addProject != nil }, set: { if !$0 { model.closeAddProject() } })) {
            AddProjectSheet(model: model)
        }
        #endif
    }

    /// The bar's row in one of its forms.
    @ViewBuilder private func barContent(twoRows: Bool, squeeze: Bool) -> some View {
        HStack(spacing: theme.spacing) {
            topBarMascot
            // Home on top; back and forward in a row under it; the page shortcuts after Home.
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                // One row after Home while there is room; two columns under Back and Forward in the
                // narrowest form, so the bar still fits the window's minimum width.
                if squeeze {
                    Button { model.goHome() } label: { Label("Home", systemImage: "house") }
                        .touchTarget().hint("Home").accessibilityIdentifier("nav:home")
                } else {
                    HStack(spacing: theme.spacingSmall) {
                        Button { model.goHome() } label: { Label("Home", systemImage: "house") }
                            .touchTarget().hint("Home").accessibilityIdentifier("nav:home")
                        #if os(macOS)
                        pageShortcuts(columns: 5)
                        #endif
                    }
                }
                HStack(spacing: theme.spacingSmall) {
                    Button { model.goBack() } label: { Image(systemName: "chevron.left") }
                        .keyboardShortcut("[", modifiers: .command).disabled(!model.canGoBack).touchTarget().hint("Back (⌘[)")
                        .accessibilityIdentifier("nav:back")
                    Button { model.goForward() } label: { Image(systemName: "chevron.right") }
                        .keyboardShortcut("]", modifiers: .command).disabled(!model.canGoForward).touchTarget().hint("Forward (⌘])")
                        .accessibilityIdentifier("nav:forward")
                }
                #if os(macOS)
                if squeeze { pageShortcuts(columns: 2) }
                #endif
            }
            .buttonStyle(.bordered)

            // The indicator (only while something needs a look) over the project filter; the
            // picker stands alone, centred, when nothing does.
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                if model.attention > 0 {
                    // Clicking it opens the first task that needs the owner.
                    Button { model.openFirstNeedingYou() } label: {
                        HStack(spacing: theme.spacingSmall) {
                            StateIcon(state: "needs_attention")
                            Text("\(model.attention) need\(model.attention == 1 ? "s" : "") you")
                                .font(theme.body(.semibold)).foregroundStyle(theme.attention)
                                .lineLimit(1).fixedSize()
                        }
                    }
                    .buttonStyle(.plain)
                    .touchTarget().hint("Open the first task that needs you")
                    .accessibilityIdentifier("attention")
                }

                // What the notification bar leaves out: progress and what is being handled.
                if !model.infoSummary.isEmpty {
                    Button { notices = true } label: {
                        Text(model.infoSummary).font(theme.small()).foregroundStyle(theme.muted).lineLimit(1)
                            .fixedSize(horizontal: !squeeze, vertical: false)
                    }
                    .buttonStyle(.plain)
                    .touchTarget().hint("Progress and what MASON is already handling")
                    .accessibilityIdentifier("info-status")
                    .popover(isPresented: $notices) {
                        VStack(alignment: .leading, spacing: theme.spacingSmall) {
                            ForEach(Array(model.infoNotices.enumerated()), id: \.offset) { _, t in
                                Text(t).font(theme.body()).textSelection(.enabled)
                            }
                        }
                        .padding(theme.spacing).frame(maxWidth: 420)
                    }
                }

                Picker("", selection: $model.project) {
                    Text("All projects").tag("")
                    ForEach(model.header?.projects ?? [], id: \.self) { Text($0).tag($0) }
                }
                .labelsHidden()
                .frame(width: 120 * min(CGFloat(theme.scale), 1.4))

                #if os(macOS)
                ProjectAddButtons(model: model)
                #endif
                #if !os(macOS)
                Button { model.go(.projects) } label: { Image(systemName: "square.grid.2x2") }
                    .buttonStyle(.bordered)
                    .touchTarget().hint(ProjectCardContent.buttonHint)
                    .accessibilityIdentifier(ProjectCardContent.buttonIdentifier)
                #endif
            }

            TopBarProviders(model: model)
            .layoutPriority(-1)

            Spacer(minLength: theme.spacing)

            // Tiles keep their size: they wrap into two rows, in reading order, before any text truncates.
            countTiles(twoRows: twoRows)

            // A 2x2 grid: add task and improve on top, mute and voice under. With no self
            // project the wand's cell stays empty so the others keep their places.
            Grid(horizontalSpacing: theme.spacingSmall, verticalSpacing: theme.spacingSmall) {
                GridRow {
                    Button { adding = true } label: { Image(systemName: "plus") }
                        .touchTarget().hint("Add task").accessibilityIdentifier("add-task")
                    if !model.selfProject.isEmpty {
                        Button { improving = true } label: { Image(systemName: "wand.and.stars") }
                            .touchTarget().hint("Improve the pipeline").accessibilityIdentifier("improve-pipeline")
                    } else {
                        Color.clear.frame(width: 1, height: 1)
                    }
                }
                GridRow {
                    Button { model.muted.toggle() } label: { Image(systemName: model.muted ? "speaker.slash" : "speaker.wave.2") }
                        .touchTarget().hint(model.muted ? "Unmute" : "Mute").accessibilityIdentifier("mute")
                    Button { voices = true } label: { Image(systemName: "waveform") }
                        .touchTarget().hint("Sounds and voice").accessibilityIdentifier("voice-settings")
                        .popover(isPresented: $voices) { SpeechSettingsView(model: model) }
                }
            }
            .buttonStyle(.bordered)
        }
    }

    /// The count tiles (and the pending tile) in one row, or split over two in reading order.
    @ViewBuilder private func countTiles(twoRows: Bool) -> some View {
        let counts = model.header?.counts ?? []
        let pending = model.header?.pendingIssues.count ?? 0
        let intake = model.intakeCount
        let all = counts.count + (pending > 0 ? 1 : 0) + (intake > 0 ? 1 : 0)
        let firstRow = twoRows ? (all + 1) / 2 : all
        if twoRows && all > 1 {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                tileRow(0..<firstRow, counts: counts, pending: pending, intake: intake)
                tileRow(firstRow..<all, counts: counts, pending: pending, intake: intake)
            }
        } else {
            tileRow(0..<all, counts: counts, pending: pending, intake: intake)
        }
    }

    private func tileRow(_ range: Range<Int>, counts: [Mason_V1_StateCount], pending: Int, intake: Int) -> some View {
        HStack(spacing: theme.spacingSmall) {
            ForEach(Array(range), id: \.self) { i in
                if i < counts.count {
                    CountTile(model: model, count: counts[i]).probe("tile:\(counts[i].state)")
                } else if i == counts.count && pending > 0 {
                    PendingTile(count: pending).probe("tile:not_imported")
                } else {
                    IntakeTile(count: intake).probe("tile:intake")
                        .onTapGesture { model.go(.section("intake")) }
                }
            }
        }
    }
}

extension TopBar {
    /// The picture for the state holding the most tasks: the task page's art at its full
    /// size (never taller than the bar's tile row pair, never under 48 pt), aspect kept. Decorative, but a button.
    @ViewBuilder var topBarMascot: some View {
        if let choice = model.topBarMascot, let img = Mascot.illustration(choice.id) {
            let side = topBarMascotSide(illustration: theme.illustration, bar: theme.tileHeight * 2 + theme.spacingSmall)
            let low = topBarMascotMinSide
            Button { model.topBarMascotClicked() } label: {
                img.resizable().interpolation(.high).aspectRatio(contentMode: .fit)
                    .frame(minWidth: low, idealWidth: low, maxWidth: side, minHeight: low, idealHeight: low, maxHeight: side)
            }
            .layoutPriority(-2)
            .probe("mascot")
            .buttonStyle(.plain)
            .touchTarget().hint(model.topBarMascotTooltip)
            .accessibilityLabel(model.topBarMascotTooltip)
            .accessibilityIdentifier("topbar-mascot:\(choice.id)")
        }
    }
}

/// The smallest the mascot is ever drawn.
let topBarMascotMinSide: CGFloat = 48

/// The illustration size, or the bar's height if that is less (the maximum; the minimum is 48 pt).
func topBarMascotSide(illustration: CGFloat, bar: CGFloat) -> CGFloat { min(illustration, bar) }

/// The measured heights of the rows (by key) and of the show-hidden button.
private struct RowHeights: PreferenceKey {
    static var defaultValue: [String: CGFloat] = [:]
    static func reduce(value: inout [String: CGFloat], nextValue: () -> [String: CGFloat]) { value.merge(nextValue()) { $1 } }
}
private struct ButtonWidth: PreferenceKey {
    static var defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = max(value, nextValue()) }
}

/// Lays its children out left to right, wrapping onto new lines at the proposed width, so a long run of task buttons never widens the dialog.
struct TaskFlow: Layout {
    var spacing: CGFloat = 4
    private func place(_ subviews: Subviews, width: CGFloat) -> (frames: [CGRect], size: CGSize) {
        var x: CGFloat = 0, y: CGFloat = 0, line: CGFloat = 0, widest: CGFloat = 0
        var frames: [CGRect] = []
        for v in subviews {
            let s = v.sizeThatFits(.unspecified)
            if x > 0, x + s.width > width { x = 0; y += line + spacing; line = 0 }
            frames.append(CGRect(x: x, y: y, width: s.width, height: s.height))
            x += s.width + spacing; line = max(line, s.height); widest = max(widest, x - spacing)
        }
        return (frames, CGSize(width: widest, height: y + line))
    }
    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        place(subviews, width: proposal.width ?? .infinity).size
    }
    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        let r = place(subviews, width: bounds.width)
        for (v, f) in zip(subviews, r.frames) {
            v.place(at: CGPoint(x: bounds.minX + f.minX, y: bounds.minY + f.minY), proposal: .unspecified)
        }
    }
}

/// Where the parts of the bar are, by accessibility id, for tests that render it offscreen.
private struct Probe: PreferenceKey {
    static var defaultValue: [String: CGRect] = [:]
    static func reduce(value: inout [String: CGRect], nextValue: () -> [String: CGRect]) { value.merge(nextValue()) { $1 } }
}

private extension View {
    func probe(_ id: String) -> some View {
        background(GeometryReader { g in Color.clear.preference(key: Probe.self, value: [id: g.frame(in: .global)]) })
    }
}

extension View {
    /// Allow on a pairing request opens the same sheet as Settings > Devices > "Pair a device…";
    /// the code and QR show only here.
    func pairSheet(model: MonitorModel) -> some View {
        sheet(isPresented: Binding(get: { model.pairSheetRole != nil }, set: { if !$0 { model.closePairSheet() } })) {
            PairSheet(model: model, close: { model.closePairSheet() }, startsAsViewer: model.pairSheetRole == "viewer")
        }
    }

    /// The held monitor restart's question (a restart would interrupt something).
    func monitorRestartAlert(model: MonitorModel) -> some View {
        alert("Restart the monitor?", isPresented: Binding(get: { model.pendingRestart?.asking == true }, set: { if !$0 { model.restartLater() } })) {
            Button("Restart Now") { model.restartNow() }
            Button("Later", role: .cancel) { model.restartLater() }
        } message: {
            Text(model.restartPromptText ?? "")
        }
    }

    /// The masond update's confirmation, shared by the desktop bar and the phone bar.
    func daemonUpdateAlert(model: MonitorModel) -> some View {
        alert("Update masond now?", isPresented: Binding(get: { model.confirmingDaemonUpdate }, set: { if !$0 { model.cancelDaemonUpdate() } })) {
            Button("Update now") { model.confirmDaemonUpdate() }
            Button("Keep waiting", role: .cancel) { model.cancelDaemonUpdate() }
        } message: {
            Text(BannersView.compactConfirm(model.daemonUpdateConfirm, listedIn: nil))
        }
    }
}

struct BannersView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    /// The window's height, for the cap on the scrolling bar.
    var windowHeight: CGFloat = 800
    /// Called with the frames of the bar's parts (tests only).
    var onProbe: (([String: CGRect]) -> Void)?
    /// The phone's full list: every row, no 3-row cap and no resize handle. The phone bar owns
    /// the session sheets and the masond-update alert, so this mode leaves them out.
    var fullList = false
    @State private var heights: [String: CGFloat] = [:]
    @State private var buttonWidth: CGFloat = 0
    /// The (i) popover of the masond update's advice is open.
    @State private var adviceOpen = false
    @State private var dragStart: CGFloat?

    var body: some View {
        if fullList {
            bar.sheet(isPresented: Binding(get: { detailRow != nil }, set: { if !$0 { model.notificationDetailKey = nil } })) {
                if let row = detailRow { detailSheet(row) }
            }
        } else {
            bar.sessionSheets(model: model)
                .pairSheet(model: model)
                .sheet(isPresented: Binding(get: { detailRow != nil }, set: { if !$0 { model.notificationDetailKey = nil } })) {
                    if let row = detailRow { detailSheet(row) }
                }
                .daemonUpdateAlert(model: model)
                .monitorRestartAlert(model: model)
        }
    }

    /// The row whose "?" dialog is open.
    private var detailRow: NotificationRow? {
        guard let key = model.notificationDetailKey else { return nil }
        return model.allNotificationRows().first { $0.key == key }
    }

    /// Whether a row gets the "?" button: it has more to say than its one line.
    private func showsDetails(_ row: NotificationRow) -> Bool {
        if row.kind == .pending { return false }
        if row.kind == .paused && row.bannerIndex == nil { return false }
        return row.hasDetails
    }

    /// Width and height bounds of the "?" dialog, in points before the theme scale.
    static let detailMinWidth: CGFloat = 420
    static let detailMaxWidth: CGFloat = 640
    static let detailMaxHeight: CGFloat = 560

    /// A short title: the text itself when short, else its first clause, at most two lines.
    static func detailTitle(_ text: String) -> String {
        if text.count <= 90 { return text }
        if let r = text.range(of: ": "), text.distance(from: text.startIndex, to: r.lowerBound) <= 90 {
            return String(text[..<r.lowerBound])
        }
        return String(text.prefix(90)) + "…"
    }

    /// A long "head: a, b, c, …" sentence as its head, one item per line and a closing tail.
    static func listParts(_ s: String) -> (head: String, items: [String], tail: String)? {
        guard let colon = s.range(of: ": ") else { return nil }
        var rest = String(s[colon.upperBound...])
        var tail = ""
        if let t = rest.range(of: ", or ", options: .backwards) {
            tail = "Or " + rest[t.upperBound...]
            rest = String(rest[..<t.lowerBound])
        }
        let items = rest.components(separatedBy: ", ").filter { !$0.isEmpty }
        guard items.count >= 4 else { return nil }
        return (String(s[..<colon.lowerBound]) + ":", items, tail)
    }

    /// The update warning without a check list the reader already has (`listedIn`), or, with no
    /// such text, without a list of more than five checks.
    static func compactConfirm(_ c: String, listedIn: String?) -> String {
        guard let colon = c.range(of: ": "), let semi = c.range(of: "; ", range: colon.upperBound..<c.endIndex) else { return c }
        let list = String(c[colon.upperBound..<semi.lowerBound])
        let long = listedIn.map { $0.contains(list) } ?? (list.components(separatedBy: ", ").count > 5)
        guard long else { return c }
        return String(c[..<colon.lowerBound]) + " (listed in the details); " + String(c[semi.upperBound...])
    }

    /// The text of the dialog: paragraphs, and a long list one item per line.
    @ViewBuilder private func detailBody(_ text: String, id: String, theme: Theme) -> some View {
        if let p = Self.listParts(text) {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Text(p.head)
                ForEach(Array(p.items.enumerated()), id: \.offset) { _, item in Text("• " + item) }
                if !p.tail.isEmpty { Text(p.tail).padding(.top, theme.spacingSmall) }
            }
            .fixedSize(horizontal: false, vertical: true)
            .accessibilityIdentifier(id)
        } else {
            Text(text).fixedSize(horizontal: false, vertical: true).accessibilityIdentifier(id)
        }
    }

    /// The dialog: a short title on top, the detail and task actions scrolling, the actions and Close below.
    func detailSheet(_ row: NotificationRow, theme themeOverride: Theme? = nil) -> some View {
        let theme = themeOverride ?? self.theme
        let close = { model.notificationDetailKey = nil }
        let body = row.detail.isEmpty ? row.text : row.detail
        let confirm = row.clientID == "daemon-update" && model.canUpdateDaemon && model.downloadURL.isEmpty
            ? Self.compactConfirm(model.daemonUpdateConfirm, listedIn: body) : ""
        let k = CGFloat(theme.scale)
        return VStack(alignment: .leading, spacing: theme.spacing) {
            Text(Self.detailTitle(row.text)).font(theme.title()).lineLimit(2)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("notification-detail-summary")
            ScrollView(.vertical) {
                VStack(alignment: .leading, spacing: theme.spacingLarge) {
                    detailBody(body, id: "notification-detail-text", theme: theme)
                        .font(theme.body(.regular)).textSelection(.enabled)
                    if !confirm.isEmpty {
                        Text(confirm).font(theme.small()).textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    if !row.command.isEmpty {
                        VStack(alignment: .leading, spacing: theme.spacingSmall) {
                            Text(row.command)
                                .font(.system(.body, design: .monospaced))
                                .textSelection(.enabled)
                                .fixedSize(horizontal: false, vertical: true)
                                .padding(theme.spacingSmall)
                                .frame(maxWidth: .infinity, alignment: .leading)
                                .background(Color.secondary.opacity(0.12))
                                .accessibilityIdentifier("notification-detail-command")
                            Button("Copy") { copyToPasteboard(row.command) }
                                .accessibilityIdentifier("notification-detail-copy")
                        }
                    }
                    if !row.taskNumbers.isEmpty {
                        TaskFlow(spacing: theme.spacingSmall) {
                            ForEach(row.taskNumbers, id: \.self) { n in
                                Button("#\(n)") {
                                    close()
                                    if let url = URL(string: "mason://task/\(n)") { model.open(url: url) }
                                }
                                .fixedSize()
                                .accessibilityLabel("Open task #\(n)")
                                .accessibilityIdentifier("open-task:\(n)")
                                .probe("open-task:\(n)")
                            }
                        }
                        .accessibilityIdentifier("notification-detail-tasks")
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(maxHeight: .infinity)
            .layoutPriority(0)
            HStack(spacing: theme.spacing) {
                if let button = row.button {
                    Button(button) { close(); press(row) }.accessibilityIdentifier("notification-detail-action")
                }
                if row.kind == .paused, let e = row.bannerIndex, let b = (model.header?.banners ?? []).indices.contains(e) ? model.header?.banners[e] : nil, model.canAct {
                    Button("Resume") { close(); model.resumePause(project: b.project, mode: b.mode) }
                        .accessibilityIdentifier("notification-detail-resume")
                }
                Spacer()
                Button("Close") { close() }.keyboardShortcut(.cancelAction)
                    .accessibilityIdentifier("notification-detail-close")
                    .probe("notification-detail-close")
            }
        }
        .onPreferenceChange(Probe.self) { onProbe?($0) }
        .padding(theme.spacingLarge)
        .frame(minWidth: Self.detailMinWidth, maxWidth: Self.detailMaxWidth * k,
               minHeight: 0, maxHeight: Self.detailMaxHeight * k)
        .accessibilityIdentifier("notification-detail")
    }

    /// A row not measured yet (it is just arriving) counts as tall as a measured one, so the bar
    /// does not first animate to a smaller height.
    private func rowHeight(_ r: NotificationRow) -> CGFloat { heights[r.key] ?? heights.values.min() ?? 0 }

    /// The chosen height, kept between one row and all rows (and the window's share).
    private func scrollHeight(_ rows: [NotificationRow]) -> CGFloat {
        // The 1 pt dividers between rows count toward the heights.
        let all = rows.map(rowHeight)
        let shown = rows.prefix(MonitorModel.visibleNotificationRows).map(rowHeight)
        let first = shown.reduce(0, +) + CGFloat(max(shown.count - 1, 0))
        let total = all.reduce(0, +) + CGFloat(max(all.count - 1, 0))
        let want = model.notificationHeight.map { CGFloat($0) } ?? first
        return CGFloat(MonitorModel.clampNotificationHeight(Double(want), oneRow: Double(all.first ?? 0),
                                                            total: Double(total), window: Double(windowHeight)))
    }

    var bar: some View {
        let rows = model.notificationRows()
        let hidden = model.hiddenNotificationCount()
        return ZStack(alignment: .topTrailing) {
            Group {
                if !fullList && rows.count > MonitorModel.visibleNotificationRows {
                    VStack(spacing: 0) {
                        ScrollView(.vertical) { stack(rows, hidden: hidden) }
                            .frame(height: scrollHeight(rows))
                            .accessibilityIdentifier("notifications-scroll")
                            .probe("notifications-scroll")
                        resizeHandle(rows)
                    }
                } else {
                    stack(rows, hidden: hidden)
                }
            }
            if hidden > 0 {
                Button("Show hidden notifications (\(hidden))") { model.showHiddenNotifications() }
                    .buttonStyle(.borderless)
                    .font(theme.small())
                    .padding(.horizontal, theme.spacing).padding(.vertical, theme.spacingSmall)
                    .fixedSize()
                    .background(GeometryReader { Color.clear.preference(key: ButtonWidth.self, value: $0.size.width) })
                    .accessibilityIdentifier("show-hidden-notifications")
                    .probe("show-hidden-notifications")
            }
        }
        .onPreferenceChange(RowHeights.self) { heights = $0 }
        .onPreferenceChange(ButtonWidth.self) { buttonWidth = $0 }
        .onPreferenceChange(Probe.self) { onProbe?($0) }
        // A row sliding in from the top stays inside the bar.
        .clipped()
    }

    private func stack(_ rows: [NotificationRow], hidden: Int) -> some View {
        VStack(spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.element.motionKey) { i, row in
                VStack(spacing: 0) {
                    // A 1 pt line between neighbouring rows, none above the first or below the last.
                    if i > 0 {
                        Rectangle().fill(theme.border).frame(height: 1)
                            .accessibilityHidden(true)
                            .probe("divider:\(i)")
                    }
                    rowView(row, inset: i == 0 && hidden > 0 ? buttonWidth : 0)
                        .background(GeometryReader { Color.clear.preference(key: RowHeights.self, value: [row.key: $0.size.height]) })
                }
                // A row slides out from behind the ones above it.
                .zIndex(Double(-i))
                .transition(.banner)
            }
        }
    }

    private func resizeHandle(_ rows: [NotificationRow]) -> some View {
        let step = rows.first.map(rowHeight) ?? 20
        return Capsule().fill(theme.muted.opacity(0.6)).frame(width: 36, height: 3)
            .frame(maxWidth: .infinity).frame(height: 10)
            .background(theme.surface)
            .contentShape(Rectangle())
            #if canImport(AppKit)
            .onHover { inside in if inside { NSCursor.resizeUpDown.push() } else { NSCursor.pop() } }
            #endif
            .gesture(DragGesture(minimumDistance: 1)
                .onChanged { g in
                    if dragStart == nil { dragStart = scrollHeight(rows) }
                    set(height: (dragStart ?? 0) + g.translation.height, rows: rows)
                }
                .onEnded { _ in dragStart = nil })
            .accessibilityElement()
            .accessibilityLabel("Resize notifications")
            .accessibilityValue("\(Int(scrollHeight(rows))) points")
            .accessibilityAdjustableAction { direction in
                switch direction {
                case .increment: set(height: scrollHeight(rows) + step, rows: rows)
                case .decrement: set(height: scrollHeight(rows) - step, rows: rows)
                @unknown default: break
                }
            }
            .accessibilityIdentifier("notifications-resize")
            .probe("notifications-resize")
    }

    private func set(height: CGFloat, rows: [NotificationRow]) {
        let all = rows.map(rowHeight)
        model.setNotificationHeight(MonitorModel.clampNotificationHeight(
            Double(height), oneRow: Double(all.first ?? 0), total: Double(all.reduce(0, +)) + Double(max(all.count - 1, 0)), window: Double(windowHeight)))
    }

    /// One row: its content, then the dismiss X; `inset` keeps it clear of the show-hidden button.
    func rowView(_ row: NotificationRow, inset: CGFloat) -> some View {
        let pending = row.kind == .pending
        return HStack(spacing: theme.spacing) {
            content(row).frame(maxWidth: .infinity, alignment: .leading)
            if showsDetails(row) {
                Button { model.notificationDetailKey = row.key } label: { Image(systemName: "questionmark.circle") }
                    .buttonStyle(.borderless)
                    .touchTarget().hint("Details")
                    .accessibilityLabel("Details")
                    .accessibilityIdentifier("details:\(row.key)")
                    .probe("details:\(row.key)")
            }
            Button { model.dismissNotification(row.key) } label: { Image(systemName: "xmark") }
                .buttonStyle(.borderless)
                .touchTarget().hint("Dismiss")
                .accessibilityLabel("Dismiss")
                .accessibilityIdentifier("dismiss:\(row.key)")
                .probe("dismiss:\(row.key)")
        }
        .padding(.leading, theme.spacingLarge).padding(.trailing, theme.spacingLarge + inset)
        .padding(.vertical, pending ? theme.spacingSmall : theme.spacing)
        .background(theme.slow.opacity(pending ? 0.12 : 0.18))
    }

    @ViewBuilder func content(_ row: NotificationRow) -> some View {
        switch row.kind {
        case .pending:
            if let p = (model.header?.pendingIssues ?? []).first(where: { Int($0.number) == row.issue }) {
                PendingIssueRow(issue: p)
            }
        case .paused:
            pauseContent(row)
        default:
            textRow(row)
        }
    }

    @ViewBuilder func textRow(_ row: NotificationRow) -> some View {
        HStack(spacing: theme.spacing) {
            if row.spoken { spokenMarker }
            bannerImage(row.daemonKind.flatMap { BannerIcons.id(forDaemonKind: $0) } ?? row.icon)
            Text(row.text).font(theme.body(.medium)).lineLimit(1).truncationMode(.tail)
                .frame(maxWidth: .infinity, alignment: .leading)
                .accessibilityLabel(row.detail.isEmpty ? row.text : row.text + ". " + row.detail)
                .accessibilityIdentifier(row.uiID + "-text")
                .probe(row.uiID + "-text")
            if row.clientID == "daemon-update" { adviceView }
            if row.daemonKind == PairRequest.kind, let b = row.bannerIndex.flatMap({ (model.header?.banners ?? []).indices.contains($0) ? model.header?.banners[$0] : nil }),
               let id = PairRequest.id(target: b.target) {
                Button("Owner") { model.allowPairRequest(id: id, role: "owner") }.accessibilityIdentifier("pair-request:\(id):owner")
                Button("Viewer") { model.allowPairRequest(id: id, role: "viewer") }.accessibilityIdentifier("pair-request:\(id):viewer")
                Button("Deny", role: .destructive) { model.denyPairRequest(id: id) }.accessibilityIdentifier("pair-request:\(id):deny")
                Button("Mute 1 h") { model.mutePairRequests() }.accessibilityIdentifier("pair-request:\(id):mute")
            }
            if row.kind == .spoken, row.parts.count > 1 {
                Menu("Open…") {
                    ForEach(Array(row.parts.enumerated()), id: \.offset) { _, part in
                        Button(part.title) { if let url = URL(string: part.target) { model.open(url: url) } }
                    }
                }
                .fixedSize()
                .accessibilityIdentifier(row.uiID + "-parts")
            } else if let button = row.button {
                let working = row.uiID.hasPrefix("notice:") && model.noticeWorking
                Button(working ? "Working…" : button) { press(row) }.disabled(working).accessibilityIdentifier(row.uiID)
            }
            if row.kind == .health, let n = model.handoffNotice, n.origin == .banner {
                Text(n.text).font(theme.body(.medium)).foregroundStyle(theme.muted).lineLimit(1)
                    .accessibilityIdentifier("handoff-notice")
                if n.briefFile != nil { Button("Copy brief") { model.copyBrief() } }
            }
            if row.uiID.hasPrefix("notice:"), let result = model.noticeResult {
                Text(result).font(theme.body(.medium)).foregroundStyle(theme.muted).lineLimit(1)
                    .accessibilityIdentifier("notice-result")
                    .task(id: result) {
                        try? await Task.sleep(nanoseconds: 6_000_000_000)
                        if model.noticeResult == result { model.noticeResult = nil }
                    }
            }
        }
        .accessibilityIdentifier(row.button == nil ? row.uiID : row.uiID + "-banner")
    }

    /// How much the pending masond update matters: a badge in words and colour, and a circled "i" that opens the daemon's reason.
    @ViewBuilder var adviceView: some View {
        let words = model.daemonAdviceBadge
        if !words.isEmpty {
            let colour: Color = switch model.daemonAdvice {
            case "none": theme.ok
            case "wait": theme.muted
            case "soon": theme.slow
            default: theme.attention
            }
            Text(words).font(theme.body(.medium)).foregroundStyle(colour)
                .padding(.horizontal, 8).padding(.vertical, 2)
                .overlay(RoundedRectangle(cornerRadius: 8).stroke(colour))
                .accessibilityIdentifier("daemon-update-advice")
            Button { adviceOpen = true } label: { Image(systemName: "info.circle") }
                .buttonStyle(.borderless)
                .accessibilityLabel("Why this update matters")
                .accessibilityIdentifier("daemon-update-why")
                .popover(isPresented: $adviceOpen) {
                    VStack(alignment: .leading, spacing: theme.spacing) {
                        Text(model.daemonAdviceHeadline).font(theme.body(.medium))
                        Text(model.daemonAdviceWhy).font(theme.body(.regular)).textSelection(.enabled)
                            .accessibilityIdentifier("daemon-update-why-text")
                    }
                    .padding(theme.spacingLarge).frame(minWidth: 420, maxWidth: 560)
                    .frame(maxHeight: 480 * CGFloat(theme.scale))
                }
        }
    }

    private func press(_ row: NotificationRow) {
        let b = row.bannerIndex.flatMap { i in (model.header?.banners ?? []).indices.contains(i) ? model.header?.banners[i] : nil }
        switch row.kind {
        case .push: if let b { model.chooseSSHKey(project: MonitorModel.pushAuthProject(b)) }
        case .health: if let b { model.openSession(b.session, from: .banner, kind: "health") }
        default:
            if row.kind == .spoken, let url = URL(string: row.spokenTarget) {
                model.open(url: url)
            } else if row.kind == .banner, let b, b.kind == "git_credentials" {
                if !b.actionLabel.isEmpty { model.useSSHInstead(project: MonitorModel.pushAuthProject(b)) }
            } else if row.kind == .banner, let b, MonitorModel.noticeActPath(b.action) != nil {
                model.actOnNotice(b.action)
            } else if row.kind == .banner, let b, !b.target.isEmpty, let url = URL(string: b.target) {
                model.open(url: url)
            } else if row.clientID == "daemon-update" {
                if model.downloadURL.isEmpty { model.pressUpdateDaemon() } else { model.openDownloadPage() }
            } else if row.clientID == "monitor-update" {
                if model.pendingRestart != nil { model.askRestart() } else if model.canCancelMonitorUpdate { model.cancelMonitorUpdate() } else { model.updateMonitor() }
            }
        }
    }

    /// A pause row: collapsed ones are icons, the expanded one a full banner with Resume and Collapse.
    func pauseContent(_ row: NotificationRow) -> some View {
        let banners = model.header?.banners ?? []
        return HStack(spacing: theme.spacing) {
            ForEach(row.collapsed.filter { banners.indices.contains($0) }, id: \.self) { i in collapsedPauseIcon(banners[i], index: i) }
            if let e = row.bannerIndex, banners.indices.contains(e) { expandedPause(banners[e], index: e) } else { Spacer(minLength: 0) }
        }
        .accessibilityIdentifier(row.uiID)
    }

    func collapsedPauseIcon(_ b: Mason_V1_Banner, index: Int) -> some View {
        bannerImage(BannerIcons.id(forDaemonKind: b.kind), hidden: false)
            .touchTarget().hint(b.text)
            .accessibilityLabel(b.text)
            .accessibilityAddTraits(.isButton)
            .accessibilityAction(named: "Expand") { model.setPauseCollapsed(project: b.project, mode: b.mode, false) }
            // A double click (double tap on touch) expands; one click does nothing, so the layout stays put.
            .onTapGesture(count: 2) { model.setPauseCollapsed(project: b.project, mode: b.mode, false) }
            .accessibilityIdentifier("paused-icon:\(index)")
    }

    func expandedPause(_ b: Mason_V1_Banner, index: Int) -> some View {
        HStack(spacing: theme.spacing) {
            bannerImage(BannerIcons.id(forDaemonKind: b.kind))
            Text(b.text).font(theme.body(.medium)).lineLimit(1).truncationMode(.tail)
                .accessibilityLabel(b.detail.isEmpty ? b.text : b.text + ". " + b.detail)
            Spacer()
            if model.canAct {
                Button("Resume") { model.resumePause(project: b.project, mode: b.mode) }
                    .accessibilityIdentifier("resume-pause:\(index)")
            }
            Button { model.setPauseCollapsed(project: b.project, mode: b.mode, true) } label: { Image(systemName: "chevron.up") }
                .buttonStyle(.borderless)
                .touchTarget().hint("Collapse")
                .accessibilityLabel("Collapse")
                .accessibilityIdentifier("collapse-pause:\(index)")
                .probe("collapse-pause:\(index)")
        }
        .accessibilityIdentifier("banner:\(index)")
    }

    /// The small speaker before a spoken row's title: the alert was spoken or sounded (#2985).
    var spokenMarker: some View {
        Image(systemName: "speaker.wave.2.fill")
            .foregroundStyle(theme.muted)
            .accessibilityLabel("Spoken alert")
            .accessibilityIdentifier("spoken-marker")
            .probe("spoken-marker")
    }

    /// The decorative image at the start of a banner; nothing for an unknown id.
    @ViewBuilder func bannerImage(_ id: String?, hidden: Bool = true) -> some View {
        if let id, let img = Mascot.bannerIcon(id) {
            img.resizable().interpolation(.high)
                .frame(width: theme.mascotBannerIcon, height: theme.mascotBannerIcon)
                .accessibilityHidden(hidden)
        }
    }
}

struct AddTaskSheet: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    @Binding var isPresented: Bool
    @State private var project = ""
    @State private var title = ""
    @State private var text = ""
    #if os(macOS)
    @State private var filing = NewTaskFiling()
    #endif

    private var chosenProject: String { project.isEmpty ? (model.header?.projects.first ?? "") : project }

    /// Filed already (a file then failed): the project, title and text are the task's now.
    private var isFiled: Bool {
        #if os(macOS)
        return filing.filed != nil || filing.busy
        #else
        return false
        #endif
    }

    private func add() {
        #if os(macOS)
        if filing.filed != nil || !filing.pending.isEmpty {
            Task {
                if await filing.file(project: chosenProject, title: title, body: text, store: model.attachments) {
                    isPresented = false
                }
            }
            return
        }
        #endif
        model.addTask(project: chosenProject, title: title, body: text)
        isPresented = false
    }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Add task").font(theme.title())
            Picker("Project", selection: $project) {
                ForEach(model.header?.projects ?? [], id: \.self) { Text($0).tag($0) }
            }
            .disabled(isFiled)
            TextField("Title", text: $title).textFieldStyle(.roundedBorder).disabled(isFiled)
            TextEditor(text: $text)
                .font(theme.body())
                .frame(minHeight: 120)
                .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(theme.border))
                .disabled(isFiled)
            #if os(macOS)
            if model.canAttach { NewTaskAttachments(filing: filing) }
            #endif
            HStack {
                Spacer()
                Button("Cancel") { isPresented = false }
                Button("Add") { add() }
                    .keyboardShortcut(.defaultAction)
                    .disabled(title.trimmingCharacters(in: .whitespaces).isEmpty || isBusy)
            }
        }
        .padding(theme.spacingLarge)
        .sheetWidth(460)
        #if os(macOS)
        .attachmentInput(enabled: model.canAttach && !filing.busy, pasting: true) { filing.add($0) }
        #endif
    }

    private var isBusy: Bool {
        #if os(macOS)
        return filing.busy
        #else
        return false
        #endif
    }
}

/// How many open issues the tracker has not imported; the list is below the top bar.
struct PendingTile: View {
    @Environment(\.theme) var theme
    let count: Int

    var body: some View {
        VStack(spacing: 0) {
            Text(String(count)).font(theme.count()).foregroundStyle(theme.attention)
            Text("not imported").font(theme.small()).foregroundStyle(theme.muted).lineLimit(1).fixedSize()
        }
        .padding(.horizontal, theme.spacing)
        .frame(minWidth: theme.tileMinWidth, minHeight: theme.tileHeight, maxHeight: theme.tileHeight)
        .fixedSize(horizontal: true, vertical: false)
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.attentionTint))
        .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(theme.attention, lineWidth: 1))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(count) not imported")
        .accessibilityIdentifier("tile:not_imported")
    }
}

/// The Intake tile (#1752): issues from the tracker waiting for the owner. A tap opens the page.
struct IntakeTile: View {
    @Environment(\.theme) var theme
    let count: Int

    var body: some View {
        VStack(spacing: 0) {
            Text(String(count)).font(theme.count()).foregroundStyle(theme.attention)
            Text("intake").font(theme.small()).foregroundStyle(theme.muted).lineLimit(1).fixedSize()
        }
        .padding(.horizontal, theme.spacing)
        .frame(minWidth: theme.tileMinWidth, minHeight: theme.tileHeight, maxHeight: theme.tileHeight)
        .fixedSize(horizontal: true, vertical: false)
        .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.attentionTint))
        .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(theme.attention, lineWidth: 1))
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(count) in intake")
        .accessibilityIdentifier("tile:intake")
    }
}

/// One issue the tracker did not import, with the reason.
struct PendingIssueRow: View {
    @Environment(\.theme) var theme
    let issue: Mason_V1_PendingIssue

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
            if let url = URL(string: issue.url), !issue.url.isEmpty {
                WebLink(title: "#\(issue.number)", url: url)
            } else {
                Text("#\(issue.number)")
            }
            Text(issue.title).lineLimit(1)
            Text(issue.reason).foregroundStyle(theme.muted)
            Spacer()
        }
        .font(theme.small())
        .accessibilityIdentifier("pending:\(issue.project):\(issue.number)")
    }
}

/// The theme's colour for a card tone: green, the slow amber, the attention red, or muted grey.
func providerToneColor(_ theme: Theme, _ tone: ProviderTone) -> Color {
    switch tone {
    case .ok: return theme.ok
    case .caution: return theme.slow
    case .error: return theme.attention
    case .neutral: return theme.muted
    }
}

/// "LLM providers:" on its own line over one small card per account (tasks 2188, 2261),
/// left-aligned with them so the label's width is not spent beside every card row. A view of
/// its own so a new usage view redraws these and not the bar. Any card or the label opens the
/// providers page.
struct TopBarProviders: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        let chips = ProviderChip.ordered(model.usage?.providers ?? [])
        if chips.isEmpty {
            HStack(alignment: .center, spacing: theme.spacingSmall) {
                if let note = model.usage?.note {
                    Text(note).font(theme.small()).foregroundStyle(theme.muted).lineLimit(1)
                }
            }
        } else {
            VStack(alignment: .leading, spacing: 2) {
                TopBarProvidersLabel(model: model)
                ForEach(chips) { c in ProviderChipView(chip: c) { model.go(.usage) } }
            }
        }
    }
}

/// The "LLM providers:" label over the cards; a click opens the providers page.
struct TopBarProvidersLabel: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        Button { model.go(.usage) } label: {
            Text("LLM providers:").font(theme.small()).foregroundStyle(theme.muted)
                .lineLimit(1).fixedSize()
        }
        .buttonStyle(.plain)
        .hint("Open the LLM Providers page")
        .accessibilityIdentifier("topbar-providers")
    }
}

/// One account card: its label and level symbol, filled and stroked in the level's colour.
struct ProviderChipView: View {
    @Environment(\.theme) var theme
    let chip: ProviderChip
    let open: () -> Void

    var body: some View {
        let color = providerToneColor(theme, chip.level.tone)
        Button(action: open) {
            HStack(spacing: 3) {
                Text(chip.label).lineLimit(1)
                Image(systemName: chip.level.symbol).foregroundStyle(color)
            }
            .font(theme.small(.medium))
            .foregroundStyle(theme.text)
            .padding(.horizontal, 5).padding(.vertical, 1)
            .background(RoundedRectangle(cornerRadius: theme.radius).fill(color.opacity(0.15)))
            .overlay(RoundedRectangle(cornerRadius: theme.radius).stroke(color, lineWidth: 1))
            .fixedSize()
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help(chip.levelText)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(chip.accessibilityLabel)
        .accessibilityAddTraits(.isButton)
        .accessibilityIdentifier("topbar-provider:\(chip.name)")
    }
}

#if os(macOS)
/// Desktop only: the iOS app shares this bar and offers no way to add a project. Two plain
/// buttons that carry their names; they keep their size so the provider cards squeeze first.
struct ProjectAddButtons: View {
    @Environment(\.openWindow) private var openWindow
    let model: MonitorModel

    var body: some View {
        if model.canAddProject {
            Button(NewProjectWords.addExistingButton) { model.openAddProject() }
                .buttonStyle(.bordered).fixedSize()
                .touchTarget().hint("Add a project that already exists").accessibilityIdentifier("add-project")
            Button(NewProjectWords.newProjectButton) { openWindow(id: NewProjectWindowID) }
                .buttonStyle(.bordered).fixedSize()
                .disabled(!model.canStartNewProject)
                .touchTarget().hint("Start a project from nothing").accessibilityIdentifier("new-project")
        }
    }
}
#endif
