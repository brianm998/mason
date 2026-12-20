// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The iPhone task page's pieces (task 2315). `TaskDetailPage` with `compact: true` is the page;
/// this file holds what is phone-only: the decision entry and its full-screen sheet, the
/// collapsible sections and the following log tail. The bottom action bar is `ActionButtons`
/// drawn with `asBottomBar`. Mac and iPad draw the desktop page and none of this.
enum PhoneTaskPage {
    /// Sections that start collapsed on the phone; the rest start open.
    static let startsOpen = ["Plan": true, "Steps": true, "Tokens": true, "Log": true]
}

/// A pending decision on the phone: the ask and a Decide button; the card itself is full screen.
struct PhoneDecisionEntry: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let task: UInt64
    let card: Mason_V1_DecisionCard
    @State private var open = false

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            HStack(alignment: .firstTextBaseline, spacing: theme.spacingSmall) {
                StateIcon(state: "needs_attention")
                LinkedText(model: model, text: card.ask, font: theme.title()).fixedSize(horizontal: false, vertical: true)
            }
            if !card.why.isEmpty {
                LinkedText(model: model, text: card.why, color: theme.muted)
                    .lineLimit(3).fixedSize(horizontal: false, vertical: true)
            }
            Button { open = true } label: {
                Text(model.canAct ? "Decide" : "View decision").pill(prominent: true).frame(maxWidth: .infinity)
            }
            .buttonStyle(.plain).touchTarget()
            .accessibilityIdentifier("phone-decision:\(task)")
        }
        .sheet(isPresented: $open) {
            NavigationStack {
                ScrollView {
                    DecisionCardView(model: model, task: task, card: card)
                        .padding(theme.spacingLarge)
                }
                .scrollDismissesKeyboard(.interactively)
                .background(theme.background)
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) {
                        Button("Done") { open = false }.accessibilityIdentifier("phone-decision:\(task):done")
                    }
                }
                #if os(iOS)
                .navigationBarTitleDisplayMode(.inline)
                #endif
            }
            .environment(\.theme, theme)
            #if os(iOS)
            .presentationDetents([.large])
            #endif
        }
    }
}

/// A section with a title row that folds its content away.
struct PhoneCollapsibleSection<Content: View>: View {
    @Environment(\.theme) var theme
    let title: String
    @State private var open: Bool
    @ViewBuilder let content: () -> Content

    init(_ title: String, open: Bool = true, @ViewBuilder content: @escaping () -> Content) {
        self.title = title
        _open = State(initialValue: open)
        self.content = content
    }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Button { open.toggle() } label: {
                HStack(spacing: theme.spacingSmall) {
                    Text(title).font(theme.title()).foregroundStyle(theme.text)
                    Image(systemName: open ? "chevron.down" : "chevron.right").font(theme.body(.semibold))
                        .foregroundStyle(theme.muted).accessibilityHidden(true)
                    Spacer(minLength: 0)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain).touchTarget()
            .accessibilityLabel("\(title), \(open ? "expanded" : "collapsed")")
            .accessibilityIdentifier("phone-section:\(title)")
            if open { content() }
        }
    }
}

/// The log's last lines. It follows the bottom until the owner scrolls up; then Jump to latest.
struct LogTailView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let live: LiveState
    @State private var follow = LogTailFollow()
    @State private var viewport: CGFloat = 0
    @State private var metrics = ChatScrollMetrics()

    private static let space = "log-tail-scroll"
    private static let bottom = "log-tail-bottom"

    var body: some View {
        let lines = LogTail.lines(live.liveLog)
        if !lines.isEmpty {
            PhoneCollapsibleSection("Log") {
                ScrollViewReader { proxy in
                    ScrollView {
                        VStack(alignment: .leading, spacing: 0) {
                            LinkedText(model: model, text: lines.joined(separator: "\n"), font: theme.mono(), selectable: true)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            Color.clear.frame(height: 1).id(Self.bottom)
                        }
                        .padding(theme.spacing)
                        .background(GeometryReader { g in
                            Color.clear.preference(
                                key: ChatScrollKey.self,
                                value: ChatScrollMetrics(offset: -g.frame(in: .named(Self.space)).minY, content: g.size.height))
                        })
                    }
                    .coordinateSpace(name: Self.space)
                    .background(GeometryReader { g in Color.clear.preference(key: ChatViewportKey.self, value: g.size.height) })
                    .frame(height: 240)
                    .background(RoundedRectangle(cornerRadius: theme.radius).fill(theme.surface))
                    .overlay(alignment: .bottom) {
                        if follow.showsJump {
                            Button {
                                if follow.jumped() { proxy.scrollTo(Self.bottom, anchor: .bottom) }
                            } label: {
                                Label("Jump to latest", systemImage: "arrow.down")
                                    .font(theme.small(.semibold))
                                    .padding(.horizontal, theme.spacing).padding(.vertical, theme.spacing / 2)
                                    .background(Capsule().fill(theme.surface))
                                    .overlay(Capsule().stroke(theme.border))
                            }
                            .buttonStyle(.plain).touchTarget()
                            .padding(.bottom, theme.spacing)
                            .accessibilityIdentifier("log-jump-latest")
                        }
                    }
                    .onPreferenceChange(ChatViewportKey.self) { viewport = $0 }
                    .onPreferenceChange(ChatScrollKey.self) { metrics = $0 }
                    .onChange(of: metrics) { old, m in
                        follow.scrolled(offset: Double(m.offset), content: Double(m.content), viewport: Double(viewport))
                        if m.content > old.content, follow.contentChanged().scroll { proxy.scrollTo(Self.bottom, anchor: .bottom) }
                    }
                    .onAppear { proxy.scrollTo(Self.bottom, anchor: .bottom) }
                }
                .accessibilityIdentifier("log-tail")
            }
        }
    }
}

/// The task page's Priority row: a button that opens a bottom sheet of the four levels while the
/// daemon accepts a change and the viewer is the owner, plain text otherwise. It shows the
/// daemon's level only: a refused change leaves it as it was and the daemon's message shows.
struct PhonePriorityRow: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let task: UInt64
    let priority: String
    let canSet: Bool
    @State private var open = false

    var body: some View {
        let row = PriorityRow.make(priority: priority, canSet: canSet, isOwner: model.canAct)
        switch row {
        case .hidden:
            EmptyView()
        case .text(let p):
            line(p, chevron: false).accessibilityIdentifier("detail:priority")
        case .menu(let current, let levels):
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Button { open = true } label: { line(current, chevron: true) }
                    .buttonStyle(.plain).touchTarget()
                    .disabled(model.isBusy(task: task))
                    .accessibilityLabel("Priority, \(current.label). Change")
                    .accessibilityIdentifier("detail:priority")
                if let e = model.actionError(task: task) {
                    Text(e).font(theme.small()).foregroundStyle(theme.attention).accessibilityIdentifier("detail:priority-error")
                }
            }
            .confirmationDialog("Priority", isPresented: $open, titleVisibility: .visible) {
                ForEach(levels, id: \.self) { l in
                    Button(l == current ? "\(l.label) \u{2713}" : l.label) {
                        if l != current { model.setPriority(task, l.rawValue) }
                    }
                }
                Button("Cancel", role: .cancel) {}
            }
        }
    }

    private func line(_ p: TaskPriority, chevron: Bool) -> some View {
        HStack(spacing: theme.spacingSmall) {
            Text("Priority").font(theme.body()).foregroundStyle(theme.muted)
            Text(p.label).font(theme.body(.semibold)).foregroundStyle(theme.priority(p))
            if chevron { Image(systemName: "chevron.down").font(theme.small()).foregroundStyle(theme.muted).accessibilityHidden(true) }
        }
        .contentShape(Rectangle())
    }
}
