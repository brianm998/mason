// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// Task #2216: the one task card. Filled with the status colour, text in the canvas colour, the
/// progress bar along the bottom, the health badge in the corner. The first line is the key and
/// the project; what else shows is `TaskCardLayout.fit`'s answer for the size and the width.
///
/// Two layouts: fixed (`width` nil: exactly the size's box, for the graph) and fluid (a given
/// width, the height from the lines that fit it, for lists). An optional accessory sits under the
/// bar for a view's own controls. A tap opens the task page; links inside open their own targets.
struct TaskCard: View {
    @Environment(\.theme) var theme
    @Environment(\.motion) private var motion
    let content: TaskCardContent
    var size: TaskCardSize = .s
    var width: CGFloat?
    var model: MonitorModel?
    /// The graph node behind the card, for the hover panel and the spoken label.
    var node: Mason_V1_GraphNode?
    var open: (UInt64) -> Void = { _ in }
    var approve: ((UInt64) -> Void)?
    var accessory: AnyView?

    init(content: TaskCardContent, size: TaskCardSize = .s, width: CGFloat? = nil, model: MonitorModel? = nil,
         node: Mason_V1_GraphNode? = nil, open: @escaping (UInt64) -> Void = { _ in },
         approve: ((UInt64) -> Void)? = nil, accessory: AnyView? = nil) {
        self.content = content; self.size = size; self.width = width; self.model = model
        self.node = node; self.open = open; self.approve = approve; self.accessory = accessory
    }

    /// A graph card: fixed size, the content from the node.
    init(node: Mason_V1_GraphNode, size: TaskCardSize = .s, model: MonitorModel? = nil, open: @escaping (UInt64) -> Void = { _ in }) {
        self.init(content: TaskCardContent(node: node), size: size, model: model, node: node, open: open)
    }

    private var style: TaskBadgeStyle? { TaskBadgeStyle(content.badge) }
    private var zoom: CGFloat { CGFloat(theme.scale) }
    private var boxWidth: CGFloat { width ?? size.box(zoom: theme.scale).width }

    var body: some View {
        // One lookup per render: the bar and the spoken label share it (task #2845).
        let resting = model?.restingCells(task: content.id) ?? []
        return card(resting: resting)
            .contentShape(Rectangle())
            .onTapGesture { open(content.id) }
            .pointingHand()
            #if !canImport(AppKit)
            .hoverEffect(.highlight)
            #endif
            .contextMenu { taskMenu }
            .accessibilityElement(children: accessory == nil && approve == nil ? .ignore : .contain)
            .accessibilityLabel(spokenLabel(resting))
            .accessibilityAddTraits(.isButton)
            .accessibilityIdentifier("graph:card:\(content.id)")
    }

    /// Open, Land now and Cancel (when the device can act and the daemon offers them), Copy id, Copy link.
    @ViewBuilder private var taskMenu: some View {
        let items = TaskMenu.items(canAct: model?.canAct ?? false, allowedActions: content.allowedActions)
        ForEach(items, id: \.title) { item in
            Button(item.title) { run(item) }
        }
    }

    private func run(_ item: TaskMenuItem) {
        if let model { model.perform(item, task: content.id) } else if item == .open { open(content.id) }
    }

    @ViewBuilder private func card(resting: [ProgressCell]) -> some View {
        if let node {
            core(resting: resting).graphHoverPanel(node: node, model: model, open: open)
        } else {
            core(resting: resting)
        }
    }

    private func core(resting: [ProgressCell]) -> some View {
        let tone = GraphTone(status: content.status)
        return VStack(alignment: .leading, spacing: 0) {
            inner(resting: resting)
                .frame(width: boxWidth, height: width == nil ? size.box(zoom: theme.scale).height : nil, alignment: .topLeading)
                .background(RoundedRectangle(cornerRadius: 6).fill(theme.graph(tone, waiting: content.isWaiting))
                    .animation(motion.normal, value: CardFillKey(status: content.status, waiting: content.isWaiting)))
                .overlay(alignment: .topTrailing) {
                    if style == nil {
                        Circle().fill(theme.background).frame(width: 6, height: 6).padding(.top, 6).padding(.trailing, 6)
                    }
                }
                .clipShape(RoundedRectangle(cornerRadius: 6))
                .overlay(alignment: .topTrailing) {
                    if let style {
                        TaskBadgeView(style: style).offset(x: TaskBadgeStyle.diameter / 2, y: -TaskBadgeStyle.diameter / 2)
                    }
                }
            if let accessory { accessory.frame(width: boxWidth, alignment: .leading) }
        }
    }

    @ViewBuilder private func inner(resting: [ProgressCell]) -> some View {
        if let model {
            LiveProgress(live: model.progress.entry(content.id), fallback: resting) { cells in
                column(bar: GraphProgressBar(cells: cells, status: content.status),
                       context: ProgressMotionContext(task: content.id, stamp: model.progress.entry(content.id).stamp))
            }
        } else {
            column(bar: nil)
        }
    }

    private func spokenLabel(_ resting: [ProgressCell]) -> String {
        let running = model == nil ? "" : (GraphProgressBar(cells: resting, status: content.status)?.spoken ?? "")
        let badge = style.map { " " + $0.spoken + "." } ?? ""
        let prio = content.spokenPriority.isEmpty ? "" : " \(content.spokenPriority)."
        if let node { return GraphHoverPanel(node).accessibilityLabel(key: node.key, running: running) + prio + badge }
        let word = GraphHoverPanel.word(GraphTone(status: content.status))
        return "\(content.key) \(content.title). \(word)" + (content.activity.isEmpty ? "." : ", \(content.activity).")
            + (content.waitingPhrase.isEmpty ? "" : " \(content.waitingPhrase).")
            + (running.isEmpty ? "" : " \(running).") + prio + badge
    }

    /// Text on top, the bar block under it: one column, so no two lines share pixels.
    private func column(bar: GraphProgressBar?, context: ProgressMotionContext = .init()) -> some View {
        var c = content
        c.countText = bar?.countText ?? ""
        let fit = TaskCardLayout.fit(content: c, size: size, width: boxWidth, zoom: theme.scale)
        return VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 0) {
                keyLine.frame(height: (TaskCardLayout.keyLine * zoom), alignment: .topLeading)
                lines(c, fit)
            }
            .padding(.leading, (TaskCardLayout.leftPad * zoom)).padding(.top, (TaskCardLayout.topPad * zoom))
            .padding(.trailing, (TaskCardLayout.rightPad * zoom))
            .frame(maxWidth: .infinity, maxHeight: width == nil ? .infinity : nil, alignment: .topLeading)
            .clipped()
            .foregroundStyle(theme.background)
            if let bar {
                CardBarView(bar: bar, showCount: fit.showCount, theme: theme, context: context)
            } else {
                Color.clear.frame(height: TaskCardLayout.barBlock(hasCount: false) * zoom)
            }
        }
    }

    private var keyLine: some View {
        HStack(spacing: 4) {
            Text(content.key).font(theme.body(.semibold)).lineLimit(1).layoutPriority(1)
            Text(content.project).font(theme.body()).lineLimit(1).truncationMode(.tail).opacity(0.85)
            if size == .xs, content.showsPriorityMark {
                Circle().fill(theme.priorityColor(content.priority)).frame(width: 6 * zoom, height: 6 * zoom)
                    .accessibilityIdentifier("card:\(content.id):priority-mark")
            } else if let w = content.priorityWord(size: size) {
                Text(w).font(theme.body(.semibold)).lineLimit(1).fixedSize()
                    .foregroundStyle(theme.priorityColor(content.priority))
                    .accessibilityIdentifier("card:\(content.id):priority")
            }
            if let g = content.github.first {
                Spacer(minLength: 0)
                GithubChip(link: g)
            }
        }
    }

    private func small(_ s: String, lines n: Int = 1, opacity: Double = 0.9) -> some View {
        Text(s).font(theme.body()).lineLimit(n).truncationMode(.tail).opacity(opacity)
            .frame(maxWidth: .infinity, minHeight: (TaskCardLayout.textLine * zoom) * CGFloat(n),
                   maxHeight: (TaskCardLayout.textLine * zoom) * CGFloat(n), alignment: .topLeading)
    }

    @ViewBuilder private func lines(_ c: TaskCardContent, _ fit: TaskCardLayout.Fit) -> some View {
        ForEach(fit.lines, id: \.self) { line in
            switch line {
            case .title:
                Text(c.title).font(theme.body()).lineLimit(fit.titleLines).truncationMode(.tail)
                    .frame(maxWidth: .infinity, minHeight: (TaskCardLayout.textLine * zoom) * CGFloat(fit.titleLines),
                           maxHeight: (TaskCardLayout.textLine * zoom) * CGFloat(fit.titleLines), alignment: .topLeading)
            case .activity: small(c.activity)
            case .time: CardTimeLine(content: c, model: model)
            case .model: small(c.model)
            case .step: small("step: \(c.step)")
            case .check: small(c.check)
            case .doing: small(c.doing)
            case .runOn: small(c.runOn).accessibilityIdentifier("card:\(c.id):run-on")
            case .account: small(c.account).accessibilityIdentifier("card:\(c.id):account")
            case .blockers: CardLinksLine(label: "blocked by", links: c.blockers, open: open)
            case .issue: CardIssueLine(content: c)
            case .approve:
                Button { approve?(c.id) } label: { Text("Approve").font(theme.body(.semibold)).underline() }
                    .buttonStyle(.plain).disabled(approve == nil)
                    .frame(height: (TaskCardLayout.approveLine * zoom), alignment: .leading)
                    .accessibilityIdentifier("card:\(c.id):approve")
            case .summary: small(c.summary, lines: fit.summaryLines, opacity: 0.85)
            case .blocks: CardLinksLine(label: "blocks", links: c.blocks, open: open)
            case .proposal: small(c.proposal)
            case .marks: small(c.marks ?? "")
            }
        }
    }
}

/// What a card's fill colour follows: a change of it blends.
private struct CardFillKey: Equatable {
    var status: String
    var waiting: Bool
}

/// The time in state and the usual time, on the shared one-second tick.
private struct CardTimeLine: View {
    @Environment(\.theme) private var theme
    private var zoom: CGFloat { CGFloat(theme.scale) }
    let content: TaskCardContent
    let model: MonitorModel?
    @ObservedObject private var ticker = SharedTick.shared

    var body: some View {
        let now = model.map { $0.live.daemonNow(ticker.now) } ?? 0
        Text(content.timeText(now: now) ?? "").font(theme.body()).lineLimit(1).opacity(0.9)
            .frame(maxWidth: .infinity, minHeight: (TaskCardLayout.textLine * zoom), maxHeight: (TaskCardLayout.textLine * zoom), alignment: .topLeading)
            .onAppear { SharedTick.shared.join() }
            .onDisappear { SharedTick.shared.leave() }
    }
}

/// "blocked by #1 (landed) #2": each task a link to its page.
private struct CardLinksLine: View {
    @Environment(\.theme) private var theme
    private var zoom: CGFloat { CGFloat(theme.scale) }
    let label: String
    let links: [TaskCardLink]
    let open: (UInt64) -> Void

    var body: some View {
        HStack(spacing: 4) {
            Text(label).font(theme.body()).opacity(0.9).lineLimit(1).fixedSize()
            ForEach(links.prefix(6), id: \.id) { l in
                Button { open(l.id) } label: { Text(l.text).font(theme.body()).underline().lineLimit(1).fixedSize() }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier("card:link:\(l.id)")
            }
            Spacer(minLength: 0)
        }
        .frame(height: (TaskCardLayout.textLine * zoom), alignment: .topLeading)
        .clipped()
    }
}

/// "issue #12", a link when the tracker has a page.
private struct CardIssueLine: View {
    @Environment(\.theme) private var theme
    private var zoom: CGFloat { CGFloat(theme.scale) }
    @Environment(\.openURL) private var openURL
    let content: TaskCardContent

    var body: some View {
        Group {
            if let url = URL(string: content.issueURL), !content.issueURL.isEmpty {
                Button { openURL(url) } label: { Text("issue #\(content.issue)").underline() }
                    .buttonStyle(.plain)
            } else {
                Text("issue #\(content.issue)")
            }
        }
        .font(theme.body()).lineLimit(1)
        .frame(maxWidth: .infinity, minHeight: (TaskCardLayout.textLine * zoom), maxHeight: (TaskCardLayout.textLine * zoom), alignment: .topLeading)
        .accessibilityIdentifier("card:\(content.id):issue")
    }
}

/// The bar along the bottom of a card: one segment per cell, the card's own background colour at
/// full strength for the fill and about 30% for the track; the running cell's count above it
/// when the size shows it.
struct CardBarView: View {
    let bar: GraphProgressBar
    let showCount: Bool
    let theme: Theme
    var context = ProgressMotionContext()
    private var zoom: CGFloat { CGFloat(theme.scale) }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if showCount {
                Text(bar.countText).font(theme.small()).lineLimit(1).foregroundStyle(theme.background)
                    .frame(height: (TaskCardLayout.countLine * zoom), alignment: .topLeading)
            }
            HStack(spacing: GraphProgressBar.gap) {
                ForEach(Array(bar.segments.enumerated()), id: \.offset) { i, seg in
                    ProgressMotion(fraction: seg.fraction,
                                   context: ProgressMotionContext(task: context.task, step: "\(i)/\(bar.segments.count)",
                                                                  stamp: context.stamp)) { step in
                        GeometryReader { geo in
                            ZStack(alignment: .leading) {
                                Rectangle().fill(theme.background.opacity(0.3))
                                // Always drawn, one view for both kinds, so its width can grow.
                                Rectangle().fill(theme.background.opacity(seg.kind == .typical ? 0.6 : 1))
                                    .frame(width: geo.size.width * CGFloat(seg.fraction))
                                    .animation(step.grow, value: seg.fraction)
                                ForEach(Array(seg.ticks.enumerated()), id: \.offset) { _, t in
                                    Rectangle().fill(theme.background.opacity(0.55)).frame(width: 0.5)
                                        .offset(x: geo.size.width * CGFloat(t))
                                }
                                if let tip = seg.tip {
                                    GraphTipView(tip: tip, width: geo.size.width, theme: theme, move: step.grow)
                                }
                            }
                        }
                    }
                }
            }
            .frame(height: (TaskCardLayout.barHeight * zoom))
        }
        .padding(.horizontal, (TaskCardLayout.leftPad * zoom)).padding(.bottom, (TaskCardLayout.bottomPad * zoom))
        .accessibilityIdentifier("graph:bar")
    }
}

/// "-" and "+" (smaller and larger cards) for a view's card size, kept in the preferences under
/// a key per view, and "A" (Auto, task #2990) for the lists that size themselves. Small bordered
/// buttons; "-" and "+" are disabled at their end.
struct TaskCardSizeControls: View {
    let model: MonitorModel
    /// The view's key in the preferences.
    let view: String
    /// The older scale preference that stands in until the size is first changed.
    var legacyScaleKey: String?
    /// Prefix of the buttons' accessibility identifiers ("graph" gives "graph:smaller").
    var idPrefix = "cards"
    /// The size when none was kept.
    var fallback: TaskCardSize = .s
    /// Whether the view offers Auto, and starts in it when no size was kept.
    var autoDefault = false
    /// How a step is animated; nil changes the size at once.
    var animation: Animation?

    private func step(up: Bool) {
        Motion().run(animation) {
            model.stepTaskCardSize(view: view, up: up, legacyScaleKey: legacyScaleKey, fallback: fallback, autoDefault: autoDefault)
        }
    }

    var body: some View {
        let isAuto = autoDefault && model.taskCardIsAuto(view: view, legacyScaleKey: legacyScaleKey, autoDefault: true)
        HStack(spacing: 6) {
            Button { step(up: false) } label: { Image(systemName: "minus") }
                .disabled(!model.canStepTaskCardSize(view: view, up: false, legacyScaleKey: legacyScaleKey, fallback: fallback, autoDefault: autoDefault))
                .help("Smaller cards").accessibilityLabel("Smaller cards")
                .accessibilityIdentifier("\(idPrefix):smaller")
            Button { step(up: true) } label: { Image(systemName: "plus") }
                .disabled(!model.canStepTaskCardSize(view: view, up: true, legacyScaleKey: legacyScaleKey, fallback: fallback, autoDefault: autoDefault))
                .help("Larger cards").accessibilityLabel("Larger cards")
                .accessibilityIdentifier("\(idPrefix):bigger")
            if autoDefault {
                Button { model.setTaskCardAuto(view: view) } label: { Text("A").fontWeight(isAuto ? .bold : .regular) }
                    .background(isAuto ? Color.accentColor.opacity(0.35) : Color.clear, in: RoundedRectangle(cornerRadius: 5))
                    .help("Size the cards to the space").accessibilityLabel("Automatic card size")
                    .accessibilityAddTraits(isAuto ? .isSelected : [])
                    .accessibilityIdentifier("\(idPrefix):auto")
            }
        }
        .buttonStyle(.bordered).controlSize(.small)
    }
}

/// What a graph card draws from: its node, its resting cells, the size, and the selection. Two
/// equal values draw the same card, so `.equatable()` skips the rebuild (task #2845).
struct GraphCardValue: Equatable {
    var node: Mason_V1_GraphNode
    var cells: [ProgressCell]
    var size: TaskCardSize
    var selected: Bool = false
}

/// A graph card that is rebuilt only when its `GraphCardValue` changes. The model, `open` and
/// the theme are not part of the value: the model is one object for the app's life and `open`
/// closes over it.
struct EquatableGraphCard: View, Equatable {
    let value: GraphCardValue
    let model: MonitorModel?
    let open: (UInt64) -> Void
    #if DEBUG
    @State private var identity = GraphCardIdentity()
    #endif

    static func == (a: Self, b: Self) -> Bool { a.value == b.value }

    var body: some View {
        #if DEBUG
        let _ = {
            GraphCardBuilds.n += 1
            if !identity.counted { identity.counted = true; GraphCardBuilds.identities += 1 }
        }()
        #endif
        TaskCard(node: value.node, size: value.size, model: model, open: open)
    }
}

#if DEBUG
/// Card bodies built, for the offscreen test that counts them.
enum GraphCardBuilds { nonisolated(unsafe) static var n = 0; nonisolated(unsafe) static var identities = 0 }

/// Kept by `@State`, so a card that keeps its identity is counted once. `@State` makes a new one
/// on every parent rebuild and drops it, so the count is taken from the body, not from `init`.
private final class GraphCardIdentity {
    var counted = false
}
#endif
