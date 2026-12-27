// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MasonTokens
import MonitorCore
import SwiftUI

extension Theme {
    /// A card's colour by status: running green, waiting amber, problem red, done the muted neutral.
    func graph(_ tone: GraphTone) -> Color { graph(tone, waiting: false) }

    /// The same, at reduced saturation for a card whose task waits (#3057): `CardFade` keeps the
    /// hue and the lightness.
    func graph(_ tone: GraphTone, waiting: Bool) -> Color {
        let hex: String
        switch tone {
        case .running: hex = pick(MasonTokens.colorLightOk, MasonTokens.colorDarkOk)
        case .waiting: hex = pick(MasonTokens.colorLightSlow, MasonTokens.colorDarkSlow)
        case .problem: hex = pick(MasonTokens.colorLightAttention, MasonTokens.colorDarkAttention)
        case .done: hex = pick(MasonTokens.colorLightTextMuted, MasonTokens.colorDarkTextMuted)
        }
        return Color(hex: CardFade.hex(hex, waiting: waiting))
    }
}

/// The colour of the arrows behind the cards.
private func edgeColor(_ theme: Theme) -> Color { theme.text.opacity(0.55) }

/// The dash of a file-hold edge on the graph page (#2254).
let holdDash: [CGFloat] = [5, 3]
/// The dots of a diagnosis-wait edge: a different pattern from the dashed hold.
let waitDash: [CGFloat] = [1.5, 3.5]

/// The bright 2 pt tip at the edge of a running segment's fill: flashes when the step updates and
/// fades over its stale-after time. With Reduce Motion it does not flash; its opacity still follows
/// the fade. Nothing is announced: the view is hidden from accessibility.
struct GraphTipView: View {
    @Environment(\.accessibilityReduceMotion) var reduceMotion
    let tip: GraphProgressBar.Tip
    let width: CGFloat
    let theme: Theme
    /// How the tip follows a growing fill; nil places it at once.
    var move: Animation?

    var body: some View {
        TimelineView(.periodic(from: .now, by: 0.5)) { ctx in
            let now = UInt64(max(0, ctx.date.timeIntervalSince1970 * 1000))
            let flash = tip.flashing(nowMs: now, reduceMotion: reduceMotion)
            let o = tip.opacity(nowMs: now)
            // Drawn while faded out too, so the next update moves it rather than adding it.
            Rectangle().fill(Color.white.opacity(flash ? 1 : o)).frame(width: flash ? 3 : 2)
                .shadow(color: .white.opacity(flash ? 0.9 : 0), radius: 2)
                // The flash and the fade stay immediate: only the place moves.
                .animation(nil, value: tip.position)
                .opacity(o > 0 ? 1 : 0)
                .offset(x: min(max(0, width * CGFloat(tip.position) - 2), max(0, width - 2)))
                .animation(move, value: tip.position)
        }
        .accessibilityHidden(true)
    }
}

/// The task health badge (#2209): a circle ringed in the canvas colour, an icon per kind, or the
/// number of problems when there is more than one. Amber warns, red asks for action, gray informs.
struct TaskBadgeView: View {
    @Environment(\.theme) var theme
    let style: TaskBadgeStyle
    var diameter: CGFloat = TaskBadgeStyle.diameter

    var body: some View {
        ZStack {
            Circle().fill(theme.background)
            Circle().fill(fill).padding(diameter * 0.12)
            if let n = style.count {
                Text("\(n)").font(.system(size: diameter * 0.5, weight: .bold)).foregroundStyle(.white)
            } else {
                Image(systemName: style.symbol).font(.system(size: diameter * 0.5, weight: .bold)).foregroundStyle(.white)
            }
        }
        .frame(width: diameter, height: diameter)
        .accessibilityHidden(true)
    }

    private var fill: Color {
        switch style.level {
        case .warn: return theme.slow
        case .act: return theme.attention
        case .info: return theme.muted
        }
    }
}

/// The edges of a graph, one view each, so each can follow its cards (task #3762).
struct TaskGraphEdges: View {
    @Environment(\.theme) var theme
    let graph: TaskGraphView
    let geometry: TaskGraphGeometry
    /// The part of the canvas in view; nil until measured (all edges build).
    var visible: CGRect?

    struct Item: Identifiable {
        let id: GraphItemID
        let shape: TaskGraphEdgeShape
        let kind: String
    }

    /// The edges with both ends among the nodes whose box meets the visible rect plus the cards'
    /// margin. Pure.
    static func edgesToBuild(_ graph: TaskGraphView, geometry g: TaskGraphGeometry, visible: CGRect?) -> [Item] {
        var origins: [UInt64: CGPoint] = [:]
        for n in graph.nodes { origins[n.id] = g.cardRect(n).origin }
        let area = visible?.insetBy(dx: -TaskGraphCanvas.cullMargin, dy: -TaskGraphCanvas.cullMargin)
        return graph.identifiedEdges.compactMap { id, e in
            guard let a = origins[e.from], let b = origins[e.to] else { return nil }
            let shape = TaskGraphEdgeShape(part: .line, geometry: g, from: a, to: b, arc: e.arc)
            if let area, !shape.bounds.intersects(area) { return nil }
            return Item(id: id, shape: shape, kind: e.kind)
        }
    }

    var body: some View {
        let color = edgeColor(theme)
        let size = geometry.canvasSize
        ZStack(alignment: .topLeading) {
            ForEach(Self.edgesToBuild(graph, geometry: geometry, visible: visible)) { item in
                var head = item.shape
                head.part = .head
                return ZStack(alignment: .topLeading) {
                    item.shape.stroke(color, style: Self.style(item.kind))
                    head.fill(color)
                }
                .transition(.opacity)
            }
        }
        .frame(width: size.width, height: size.height, alignment: .topLeading)
        .allowsHitTesting(false)
    }

    /// A file hold is dashed: same colour, width and arrowhead as a blocker, but it is a wait that
    /// lapses by itself, not a dependency. A diagnosis wait is dotted.
    static func style(_ kind: String) -> StrokeStyle {
        switch kind {
        case GraphEdgeKind.hold: return StrokeStyle(lineWidth: 1.5, dash: holdDash)
        case GraphEdgeKind.wait: return StrokeStyle(lineWidth: 1.5, lineCap: .round, dash: waitDash)
        default: return StrokeStyle(lineWidth: 1.5)
        }
    }
}

/// A zone heading: the tile's state icon above the full name, left-aligned. The icon frame keeps
/// its size when the state is unknown, so headings stay level. The name wraps; it is never cut.
struct ZoneHeading: View {
    @Environment(\.theme) var theme
    let state: String
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: TaskGraphGeometry.headingIconGap * theme.scale) {
            Color.clear.frame(width: theme.mascotIconSmall, height: theme.mascotIconSmall)
                .overlay(alignment: .leading) { StateIcon(state: state) }
            Text(text).font(theme.small(.semibold)).foregroundStyle(theme.muted)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// A zone heading's text: the daemon's title and its count, in full.
func zoneHeadingLabel(_ title: String, _ count: UInt32) -> String { "\(title) \(count)" }

/// A band's label: its priority with a capital.
func bandTitle(_ priority: String) -> String { priority.prefix(1).uppercased() + priority.dropFirst() }

/// A board group's label: a cluster's label, then its project names when it has more than one;
/// a pool's "No dependencies · <project>".
func groupTitle(_ g: Mason_V1_GraphGroup) -> String {
    if g.kind == "pool" { return "No dependencies · \(g.label)" }
    return g.projects.count > 1 ? "\(g.label)\n\(g.projects.joined(separator: ", "))" : g.label
}

/// The zone headings and the "Landed N >" cell, at their canvas positions and nothing else.
struct TaskGraphHeadingCells: View {
    var model: MonitorModel?
    let graph: TaskGraphView
    let geometry: TaskGraphGeometry
    var openLanded: () -> Void = {}
    var body: some View {
        let g = geometry
        ZStack(alignment: .topLeading) {
            ForEach(graph.identifiedZones, id: \.id) { _, _, z in
                let r = g.zoneRect(first: Int(z.firstSlot), last: Int(z.lastSlot))
                ZoneHeading(state: z.state, text: zoneHeadingLabel(z.title, z.count))
                    .frame(width: r.width, height: r.height, alignment: .topLeading)
                    .modifier(ZoneHeadingTap(model: model, state: z.state))
                    .offset(x: r.minX, y: r.minY)
            }
            if graph.landedCount > 0 {
                let r = g.landedRect
                Button(action: openLanded) {
                    ZoneHeading(state: "landed", text: "Landed \(graph.landedCount) >")
                        .frame(width: r.width, height: r.height, alignment: .topLeading)
                }
                .buttonStyle(.plain)
                .offset(x: r.minX, y: r.minY)
                .accessibilityIdentifier("graph:landed")
            }
        }
        .frame(width: g.canvasSize.width, height: g.canvasSize.height, alignment: .topLeading)
        .graphLayoutMotion(graph, epoch: model?.taskGraphEpoch ?? 0)
    }
}

/// The priority labels of the bands (and the board layout's group labels), at their canvas positions and nothing else.
struct TaskGraphBandCells: View {
    @Environment(\.theme) var theme
    let graph: TaskGraphView
    let geometry: TaskGraphGeometry
    var epoch: UInt64 = 0

    var body: some View {
        let g = geometry
        ZStack(alignment: .topLeading) {
            ForEach(graph.identifiedBands, id: \.id) { _, _, b in
                let r = g.bandLabelRect(firstLane: Int(b.firstLane), lastLane: graph.groups.isEmpty ? nil : Int(b.lastLane))
                Text(bandTitle(b.priority)).font(theme.small()).foregroundStyle(theme.muted).lineLimit(1)
                    .frame(width: r.width, height: r.height, alignment: .leading)
                    .offset(x: r.minX, y: r.minY)
                    .accessibilityIdentifier("graph:band:\(b.priority)")
            }
            // The board layout's group labels sit after the band labels' column.
            ForEach(graph.identifiedGroups, id: \.id) { _, i, grp in
                let r = g.groupLabelRect(firstLane: Int(grp.firstLane), lastLane: Int(grp.lastLane))
                Text(groupTitle(grp)).font(theme.small()).foregroundStyle(theme.muted)
                    .lineLimit(g.vertical ? 3 : 6)
                    .frame(width: r.width, height: r.height, alignment: .topLeading)
                    .offset(x: r.minX, y: r.minY)
                    .accessibilityIdentifier("graph:group:\(i)")
            }
        }
        .frame(width: g.canvasSize.width, height: g.canvasSize.height, alignment: .topLeading)
        .graphLayoutMotion(graph, epoch: epoch)
    }
}

/// A strip pinned to one edge of the scroll view: `extent` thick, as long as the view, with the page
/// background behind it. `cells` is drawn at canvas positions, moved back by the scroll offset of the
/// strip's free axis only.
private struct PinnedStrip<Cells: View>: View {
    @Environment(\.theme) var theme
    let leading: Bool
    let extent: CGFloat
    let shift: CGPoint
    @ViewBuilder let cells: Cells

    var body: some View {
        Color.clear
            .frame(width: leading ? extent : nil, height: leading ? nil : extent)
            .background(theme.background.allowsHitTesting(false))
            .overlay(alignment: .topLeading) { cells.offset(x: shift.x, y: shift.y) }
            .clipped()
            .frame(maxWidth: leading ? nil : .infinity, maxHeight: leading ? .infinity : nil,
                   alignment: .topLeading)
    }
}

/// The zone headings pinned over the scrolled graph (the left column, or the top row): they follow
/// the scroll only along their own length. `scroll` is how far the graph is scrolled.
struct TaskGraphHeadings: View {
    var model: MonitorModel?
    let graph: TaskGraphView
    var size: TaskCardSize = .s
    var vertical = false
    var scroll: CGPoint = .zero
    var openLanded: () -> Void = {}
    @Environment(\.theme) var theme

    var body: some View {
        let g = TaskGraphGeometry(graph, vertical: vertical, textZoom: theme.scale, size: size)
        PinnedStrip(leading: vertical, extent: g.headingStripExtent, shift: g.pinnedShift(scroll: scroll, headings: true)) {
            TaskGraphHeadingCells(model: model, graph: graph, geometry: g, openLanded: openLanded)
        }
    }
}

/// The priority band labels pinned over the scrolled graph, on the other edge than the headings.
struct TaskGraphBandLabels: View {
    let graph: TaskGraphView
    var size: TaskCardSize = .s
    var vertical = false
    var scroll: CGPoint = .zero
    var epoch: UInt64 = 0
    @Environment(\.theme) var theme

    var body: some View {
        let g = TaskGraphGeometry(graph, vertical: vertical, textZoom: theme.scale, size: size)
        if g.bandStripExtent > 0 {
            PinnedStrip(leading: !vertical, extent: g.bandStripExtent, shift: g.pinnedShift(scroll: scroll, headings: false)) {
                TaskGraphBandCells(graph: graph, geometry: g, epoch: epoch)
            }
        }
    }
}

/// Both pinned layers; the state labels are above the band labels where the two meet.
struct TaskGraphPinnedLayers: View {
    var model: MonitorModel?
    let graph: TaskGraphView
    var size: TaskCardSize = .s
    var vertical = false
    var scroll: CGPoint = .zero
    var openLanded: () -> Void = {}

    var body: some View {
        ZStack(alignment: .topLeading) {
            TaskGraphBandLabels(graph: graph, size: size, vertical: vertical, scroll: scroll,
                                epoch: model?.taskGraphEpoch ?? 0)
            TaskGraphHeadings(model: model, graph: graph, size: size, vertical: vertical, scroll: scroll, openLanded: openLanded)
        }
    }
}

/// The whole graph at full size, in the order: zone headings and separators, edges, cards.
/// Cards come last, so edges are never drawn above one. With `labels` off the zone and band labels
/// are left out (the scroller pins them over the scroll view instead); the space for them stays.
struct TaskGraphCanvas: View {
    @Environment(\.theme) var theme
    var model: MonitorModel?
    let graph: TaskGraphView
    var size: TaskCardSize = .s
    var vertical = false
    var labels = true
    var open: (UInt64) -> Void = { _ in }
    var openLanded: () -> Void = {}
    /// The part of the canvas in view, in canvas coordinates; nil until measured (all cards build).
    var visible: CGRect?

    /// The cards to build for a visible rect: those whose frame meets it plus a margin. Pure.
    static func cardsToBuild(_ nodes: [Mason_V1_GraphNode], geometry g: TaskGraphGeometry, visible: CGRect?) -> [Mason_V1_GraphNode] {
        guard let v = visible else { return nodes }
        let area = v.insetBy(dx: -cullMargin, dy: -cullMargin)
        return nodes.filter { g.cardRect($0).intersects(area) }
    }
    /// How far past the viewport cards are still built, so a short scroll shows no blank.
    static let cullMargin: CGFloat = 400

    var body: some View {
        let g = TaskGraphGeometry(graph, vertical: vertical, textZoom: theme.scale, size: self.size)
        let size = g.canvasSize
        let m = TaskGraphGeometry.margin
        ZStack(alignment: .topLeading) {
            if labels {
                TaskGraphHeadingCells(model: model, graph: graph, geometry: g, openLanded: openLanded)
                TaskGraphBandCells(graph: graph, geometry: g, epoch: model?.taskGraphEpoch ?? 0)
            }
            ForEach(graph.identifiedZones, id: \.id) { _, i, z in
                if i > 0 {
                    separator(vertical ? CGRect(x: m, y: g.separatorY(beforeSlot: Int(z.firstSlot)), width: size.width - m, height: 1)
                                       : CGRect(x: g.separatorX(beforeSlot: Int(z.firstSlot)), y: m, width: 1, height: size.height - m))
                }
            }
            if graph.landedCount > 0 {
                separator(vertical ? CGRect(x: m, y: g.separatorY(beforeSlot: g.slotCount), width: size.width - m, height: 1)
                                   : CGRect(x: g.separatorX(beforeSlot: g.slotCount), y: m, width: 1, height: size.height - m))
            }
            // A group rule at a band's first lane is left to the band's own, darker rule.
            ForEach(graph.identifiedGroups, id: \.id) { _, i, grp in
                if i > 0 && !graph.bands.contains(where: { $0.firstLane == grp.firstLane }) {
                    separator(g.groupRuleRect(firstLane: Int(grp.firstLane)))
                }
            }
            ForEach(graph.identifiedBands, id: \.id) { _, i, b in
                if i > 0 {
                    if graph.groups.isEmpty {
                        separator(vertical ? CGRect(x: g.bandSeparatorX(firstLane: Int(b.firstLane)), y: m, width: 1, height: size.height - 2 * m)
                                           : CGRect(x: m, y: g.bandSeparatorY(firstLane: Int(b.firstLane)), width: size.width - 2 * m, height: 1))
                    } else {
                        strongSeparator(g.bandRuleRect(firstLane: Int(b.firstLane)))
                    }
                }
            }
            TaskGraphEdges(graph: graph, geometry: g, visible: visible)
            ForEach(Self.cardsToBuild(graph.nodes, geometry: g, visible: visible), id: \.id) { n in
                let r = g.cardRect(n)
                EquatableGraphCard(value: GraphCardValue(node: n, cells: model?.restingCells(task: n.id) ?? [], size: self.size),
                                   model: model, open: open)
                    .equatable()
                    // The card's own animations (its colour) must not retime its move.
                    .geometryGroup()
                    .offset(x: r.minX, y: r.minY)
                    .transition(.opacity)
                    // A card fading out stays above the edges.
                    .zIndex(1)
            }
        }
        .frame(width: size.width, height: size.height, alignment: .topLeading)
        .graphLayoutMotion(graph, epoch: model?.taskGraphEpoch ?? 0)
    }

    /// A band rule: longer and darker than a group rule.
    private func strongSeparator(_ r: CGRect) -> some View {
        Rectangle().fill(theme.text.opacity(0.7)).frame(width: r.width, height: r.height).offset(x: r.minX, y: r.minY)
    }

    private func separator(_ r: CGRect) -> some View {
        Rectangle().fill(theme.border).frame(width: r.width, height: r.height).offset(x: r.minX, y: r.minY)
    }
}

/// Task #2145: "-" and "+" (card size, `TaskCardSizeControls`) and rotate (orientation), small bordered icon buttons in a row.
struct TaskGraphControls: View {
    @Environment(\.motion) private var motion
    let model: MonitorModel

    var body: some View {
        // A rotate or a new size moves every card (task #3765).
        let animation = motion.move(count: model.taskGraph?.nodes.count ?? 0)
        HStack(spacing: 6) {
            TaskCardSizeControls(model: model, view: "graph", legacyScaleKey: MonitorModel.GraphKeys.scale, idPrefix: "graph",
                                 animation: animation)
            Picker("Layout", selection: Binding(get: { model.taskGraphLayout }, set: { model.setTaskGraphLayout($0) })) {
                ForEach(TaskGraphLayoutChoice.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            .pickerStyle(.menu).labelsHidden().fixedSize()
            .help("Graph layout: Auto, Timeline or Board")
            .accessibilityLabel("Graph layout")
            .accessibilityIdentifier("graph:layout")
            let vertical = model.taskGraphVertical
            Button { motion.run(animation) { model.toggleTaskGraphVertical() } } label: {
                Image(systemName: vertical ? "rectangle.landscape.rotate" : "rectangle.portrait.rotate")
            }
            .help(vertical ? "Show the graph horizontally" : "Show the graph vertically")
            .accessibilityLabel(vertical ? "Show the graph horizontally" : "Show the graph vertically")
            .accessibilityIdentifier("graph:rotate")
        }
        .buttonStyle(.bordered).controlSize(.small)
    }
}

/// The full page of the task graph.
struct TaskGraphPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var compact = false

    private var pad: CGFloat { compact ? theme.spacing : theme.spacingLarge }

    var body: some View {
        let graph = model.taskGraph
        let shown = graph.map { !$0.nodes.isEmpty } ?? false
        VStack(alignment: .leading, spacing: 0) {
            // The title row and the three buttons stay put: they are outside the scroll views.
            HStack {
                if !compact { Text("Task graph").font(theme.title()).foregroundStyle(theme.text) }
                Spacer(minLength: 0)
                Button { model.go(.timeline) } label: { Label("Timeline", systemImage: "chart.bar.xaxis") }
                    .buttonStyle(.bordered).controlSize(.small)
                    .accessibilityIdentifier("graph:timeline")
                if shown { TaskGraphControls(model: model) }
            }
            .padding([.horizontal, .top], pad)
            .padding(.bottom, shown || !compact ? theme.spacing : 0)
            .frame(maxWidth: .infinity)
            // One tree for both orientations, so a rotate keeps every card's identity (task #3765).
            // Vertical: the graph scrolls down and sideways inside the page, never widening it, and
            // the page itself holds still. Horizontal: the page scrolls, and its position is kept.
            let upright = shown && model.taskGraphVertical
            RestoringScroll(model: model, ready: graph != nil, scrolls: !upright) {
                VStack(alignment: .leading, spacing: upright ? 0 : theme.spacing) {
                    if let g = graph, shown {
                        GraphScroller(model: model, graph: g, size: model.taskGraphSize, vertical: upright,
                                      fresh: model.history.restore <= 0, pinch: compact, open: { model.go(.task($0)) },
                                      openLanded: { model.go(.landed) })
                            .padding(.horizontal, upright ? pad : 0)
                        hidden(g)
                    } else {
                        Text("Nothing to show").font(theme.body()).foregroundStyle(theme.muted)
                            .accessibilityIdentifier("graph:empty")
                    }
                }
                .padding(.horizontal, upright ? 0 : pad)
                .padding(.bottom, upright ? 0 : pad)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }

    @ViewBuilder private func hidden(_ g: TaskGraphView) -> some View {
        if g.hiddenHistory > 0 {
            Text("\(g.hiddenHistory) older failed tasks not shown")
                .font(theme.small()).foregroundStyle(theme.muted)
                .padding([.horizontal, .bottom], pad)
                .accessibilityIdentifier("graph:hidden")
        }
    }
}

/// The canvas' origin in the scroll view's space: the scroll offset, negated.
struct GraphScrollOffsetKey: PreferenceKey {
    static var defaultValue: CGPoint { .zero }
    static func reduce(value: inout CGPoint, nextValue: () -> CGPoint) { value = nextValue() }
}

/// The canvas in a scroll view (both ways, in either orientation) that opens on the
/// first running card. After a change of size or orientation the card that was nearest the scroll
/// origin is brought back to it.
struct GraphScroller: View {
    var model: MonitorModel?
    let graph: TaskGraphView
    let size: TaskCardSize
    let vertical: Bool
    let fresh: Bool
    /// The phone: a finished pinch steps the card size.
    var pinch = false
    let open: (UInt64) -> Void
    var openLanded: () -> Void = {}
    @Environment(\.theme) var theme
    @Environment(\.motion) private var motion
    private static let space = "graph-scroll"
    @State private var placed = false
    /// The slot nearest the scroll origin, and the layout it was read in.
    @State private var origin: (slot: Int, shape: Shape)?
    /// The loaded window of the canvas: moves only when the viewport leaves it, so a scroll does
    /// not rebuild the canvas on every frame.
    @State private var loaded: LoadedWindow?
    /// How far the graph is scrolled; the pinned labels follow it along their own length.
    @State private var scroll: CGPoint = .zero

    /// What a loaded window was measured in: after a rotate or a new size it says nothing.
    private struct Shape: Equatable { var vertical: Bool; var size: TaskCardSize }
    private struct Viewport: Equatable { var rect: CGRect; var shape: Shape }
    private struct LoadedWindow { var rect: CGRect; var shape: Shape }

    var body: some View {
        let g = TaskGraphGeometry(graph, vertical: vertical, textZoom: theme.scale, size: size)
        let shape = Shape(vertical: vertical, size: size)
        // Until the new layout is measured every card is built, so none is dropped and made again.
        let visible = loaded.flatMap { $0.shape == shape ? $0.rect : nil }
        ScrollViewReader { proxy in
            ScrollView([.horizontal, .vertical]) {
                TaskGraphCanvas(model: model, graph: graph, size: size, vertical: vertical, labels: false,
                                open: open, openLanded: openLanded, visible: visible)
                    .background(GeometryReader { p in
                        Color.clear.preference(key: GraphScrollOffsetKey.self, value: p.frame(in: .named(Self.space)).origin)
                    })
                    .onGeometryChange(for: Viewport.self) { proxy in
                        // The viewport in canvas coordinates: `bounds(of:)` already answers in them.
                        Viewport(rect: proxy.bounds(of: .scrollView) ?? .zero, shape: shape)
                    } action: { view in
                        guard view.rect.width > 0, view.rect.height > 0 else { return }
                        // A new layout's first offsets say nothing until `keep` has put the slot back.
                        if origin == nil || origin?.shape == view.shape {
                            let along = view.shape.vertical ? view.rect.minY : view.rect.minX
                            origin = (g.slot(atOrigin: along), view.shape)
                        }
                        if let l = loaded, l.shape == view.shape, l.rect.contains(view.rect) { return }
                        loaded = LoadedWindow(rect: view.rect.insetBy(dx: -TaskGraphCanvas.cullMargin, dy: -TaskGraphCanvas.cullMargin),
                                              shape: view.shape)
                    }
                    .background(alignment: .topLeading) {
                        // One anchor per slot, since cards are placed by offset.
                        // `AnyLayout` keeps the anchors themselves through a rotate.
                        let row = vertical ? AnyLayout(VStackLayout(spacing: 0)) : AnyLayout(HStackLayout(spacing: 0))
                        row {
                            anchors(g, length: g.slotStep, vertical: vertical)
                        }
                        .scrollTargetLayout()
                        .padding(vertical ? .top : .leading, TaskGraphGeometry.margin + g.gutter)
                    }
            }
            .coordinateSpace(name: Self.space)
            .onPreferenceChange(GraphScrollOffsetKey.self) { o in scroll = CGPoint(x: -o.x, y: -o.y) }
            .overlay(alignment: .topLeading) {
                TaskGraphPinnedLayers(model: model, graph: graph, size: size, vertical: vertical, scroll: scroll,
                                      openLanded: openLanded)
            }
            .simultaneousGesture(MagnifyGesture().onEnded { v in
                guard pinch, let model else { return }
                let n = TaskGraphPinch.steps(scale: Double(v.magnification))
                if n == 0 { return }
                motion.run(motion.move(count: graph.nodes.count)) {
                    model.stepTaskCardSize(view: "graph", up: n > 0, legacyScaleKey: MonitorModel.GraphKeys.scale)
                }
            })
            .task(id: graph.nodes.count) {
                guard fresh, !placed, let s = graph.openingSlot else { return }
                placed = true
                proxy.scrollTo("graph-slot-\(s)", anchor: vertical ? .top : .leading)
            }
            .onChange(of: shape) { _, new in keep(proxy, shape: new) }
        }
    }

    @ViewBuilder
    private func anchors(_ g: TaskGraphGeometry, length: CGFloat, vertical v: Bool) -> some View {
        ForEach(0..<g.slotCount, id: \.self) { i in
            Color.clear.frame(width: v ? 1 : length, height: v ? length : 1).id("graph-slot-\(i)")
        }
    }

    /// Brings the remembered slot back to the origin, moving with the cards.
    private func keep(_ proxy: ScrollViewProxy, shape: Shape) {
        guard let slot = origin?.slot else { return }
        let animation = motion.move(count: graph.nodes.count)
        // On the next turn, once the new layout is in place.
        DispatchQueue.main.async {
            origin = (slot, shape)
            motion.run(animation) {
                proxy.scrollTo("graph-slot-\(slot)", anchor: shape.vertical ? .top : .leading)
            }
        }
    }
}

/// The miniature graph of Home: the page's canvas at `TaskCardSize.xs`, always horizontal, in a
/// two-way scroll view of fixed height that opens on the first running card. It never writes the
/// page's size, orientation or scroll history.
struct TaskGraphMiniView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var graph: TaskGraphView?

    init(model: MonitorModel) { self.model = model; self.graph = model.taskGraph }
    init(model: MonitorModel, graph: TaskGraphView?) { self.model = model; self.graph = graph }

    /// What a click on a card does.
    func openTask(_ id: UInt64) { model.go(.task(id)) }

    var body: some View {
        let h = TaskGraphMini.height(scale: theme.scale)
        if let graph, !graph.nodes.isEmpty {
            GraphScroller(model: model, graph: graph, size: TaskGraphMini.size, vertical: TaskGraphMini.vertical,
                          fresh: true, open: { openTask($0) }, openLanded: { model.go(.landed) })
                .frame(maxWidth: .infinity).frame(height: h)
                .accessibilityIdentifier("home:graph-strip")
        } else {
            Text("Nothing to show").font(theme.small()).foregroundStyle(theme.muted)
                .frame(maxWidth: .infinity, minHeight: h, alignment: .leading)
                .accessibilityIdentifier("home:graph-strip")
        }
    }
}
