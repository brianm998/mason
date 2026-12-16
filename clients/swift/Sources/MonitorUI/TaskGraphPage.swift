// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

extension Theme {
    /// A card's colour by status: running green, waiting amber, problem red, done the muted neutral.
    func graph(_ tone: GraphTone) -> Color {
        switch tone {
        case .running: return ok
        case .waiting: return slow
        case .problem: return attention
        case .done: return muted
        }
    }
}

/// The colour of the arrows behind the cards.
private func edgeColor(_ theme: Theme) -> Color { theme.text.opacity(0.55) }

/// The dash of a file-hold edge on the graph page (#2254).
let holdDash: [CGFloat] = [5, 3]

/// The bright 2 pt tip at the edge of a running segment's fill: flashes when the step updates and
/// fades over its stale-after time. With Reduce Motion it does not flash; its opacity still follows
/// the fade. Nothing is announced: the view is hidden from accessibility.
struct GraphTipView: View {
    @Environment(\.accessibilityReduceMotion) var reduceMotion
    let tip: GraphProgressBar.Tip
    let width: CGFloat
    let theme: Theme

    var body: some View {
        TimelineView(.periodic(from: .now, by: 0.5)) { ctx in
            let now = UInt64(max(0, ctx.date.timeIntervalSince1970 * 1000))
            let flash = tip.flashing(nowMs: now, reduceMotion: reduceMotion)
            let o = tip.opacity(nowMs: now)
            if o > 0 {
                Rectangle().fill(Color.white.opacity(flash ? 1 : o)).frame(width: flash ? 3 : 2)
                    .offset(x: min(max(0, width * CGFloat(tip.position) - 2), max(0, width - 2)))
                    .shadow(color: .white.opacity(flash ? 0.9 : 0), radius: 2)
            }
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

/// The edges of a graph, all in one layer.
struct TaskGraphEdges: View {
    @Environment(\.theme) var theme
    let graph: TaskGraphView
    let geometry: TaskGraphGeometry

    var body: some View {
        Canvas { ctx, _ in
            let color = edgeColor(theme)
            for e in geometry.edges(of: graph) {
                var line = Path()
                line.move(to: e.start)
                if let c = e.control { line.addQuadCurve(to: e.end, control: c) } else { line.addLine(to: e.end) }
                // A file hold is dashed: same colour, width and arrowhead as a blocker, but it is
                // a wait that lapses by itself, not a dependency.
                let style = e.isHold
                    ? StrokeStyle(lineWidth: 1.5, dash: holdDash) : StrokeStyle(lineWidth: 1.5)
                ctx.stroke(line, with: .color(color), style: style)
                var head = Path()
                head.move(to: e.end); head.addLine(to: e.wingA); head.addLine(to: e.wingB); head.closeSubpath()
                ctx.fill(head, with: .color(color))
            }
        }
        .allowsHitTesting(false)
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

/// The whole graph at full size, in the order: zone headings and separators, edges, cards.
/// Cards come last, so edges are never drawn above one.
struct TaskGraphCanvas: View {
    @Environment(\.theme) var theme
    var model: MonitorModel?
    let graph: TaskGraphView
    var size: TaskCardSize = .s
    var vertical = false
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
            ForEach(Array(graph.zones.enumerated()), id: \.offset) { i, z in
                let r = g.zoneRect(first: Int(z.firstSlot), last: Int(z.lastSlot))
                ZoneHeading(state: z.state, text: zoneHeadingLabel(z.title, z.count))
                    .frame(width: r.width, height: r.height, alignment: .topLeading)
                    .modifier(ZoneHeadingTap(model: model, state: z.state))
                    .offset(x: r.minX, y: r.minY)
                if i > 0 {
                    separator(vertical ? CGRect(x: m, y: g.separatorY(beforeSlot: Int(z.firstSlot)), width: size.width - m, height: 1)
                                       : CGRect(x: g.separatorX(beforeSlot: Int(z.firstSlot)), y: m, width: 1, height: size.height - m))
                }
            }
            if graph.landedCount > 0 {
                let r = g.landedRect
                separator(vertical ? CGRect(x: m, y: g.separatorY(beforeSlot: g.slotCount), width: size.width - m, height: 1)
                                   : CGRect(x: g.separatorX(beforeSlot: g.slotCount), y: m, width: 1, height: size.height - m))
                Button(action: openLanded) {
                    ZoneHeading(state: "landed", text: "Landed \(graph.landedCount) >")
                        .frame(width: r.width, height: r.height, alignment: .topLeading)
                }
                .buttonStyle(.plain)
                .offset(x: r.minX, y: r.minY)
                .accessibilityIdentifier("graph:landed")
            }
            ForEach(Array(graph.bands.enumerated()), id: \.offset) { i, b in
                let r = g.bandLabelRect(firstLane: Int(b.firstLane))
                Text(bandTitle(b.priority)).font(theme.small()).foregroundStyle(theme.muted).lineLimit(1)
                    .frame(width: r.width, height: r.height, alignment: .leading)
                    .offset(x: r.minX, y: r.minY)
                    .accessibilityIdentifier("graph:band:\(b.priority)")
                if i > 0 {
                    separator(vertical ? CGRect(x: g.bandSeparatorX(firstLane: Int(b.firstLane)), y: m, width: 1, height: size.height - 2 * m)
                                       : CGRect(x: m, y: g.bandSeparatorY(firstLane: Int(b.firstLane)), width: size.width - 2 * m, height: 1))
                }
            }
            ForEach(Array(graph.groups.enumerated()), id: \.offset) { i, grp in
                let r = g.groupLabelRect(firstLane: Int(grp.firstLane), lastLane: Int(grp.lastLane))
                Text(groupTitle(grp)).font(theme.small()).foregroundStyle(theme.muted)
                    .lineLimit(vertical ? 3 : 6)
                    .frame(width: r.width, height: r.height, alignment: .topLeading)
                    .offset(x: r.minX, y: r.minY)
                    .accessibilityIdentifier("graph:group:\(i)")
                if i > 0 {
                    separator(vertical ? CGRect(x: g.groupSeparatorX(firstLane: Int(grp.firstLane)), y: m, width: 1, height: size.height - 2 * m)
                                       : CGRect(x: m, y: g.groupSeparatorY(firstLane: Int(grp.firstLane)), width: size.width - 2 * m, height: 1))
                }
            }
            TaskGraphEdges(graph: graph, geometry: g).frame(width: size.width, height: size.height)
            ForEach(Self.cardsToBuild(graph.nodes, geometry: g, visible: visible), id: \.id) { n in
                let r = g.cardRect(n)
                EquatableGraphCard(value: GraphCardValue(node: n, cells: model?.restingCells(task: n.id) ?? [], size: self.size),
                                   model: model, open: open)
                    .equatable()
                    .offset(x: r.minX, y: r.minY)
            }
        }
        .frame(width: size.width, height: size.height, alignment: .topLeading)
    }

    private func separator(_ r: CGRect) -> some View {
        Rectangle().fill(theme.border).frame(width: r.width, height: r.height).offset(x: r.minX, y: r.minY)
    }
}

/// Task #2145: "-" and "+" (card size, `TaskCardSizeControls`) and rotate (orientation), small bordered icon buttons in a row.
struct TaskGraphControls: View {
    let model: MonitorModel

    var body: some View {
        HStack(spacing: 6) {
            TaskCardSizeControls(model: model, view: "graph", legacyScaleKey: MonitorModel.GraphKeys.scale, idPrefix: "graph")
            Picker("Layout", selection: Binding(get: { model.taskGraphLayout }, set: { model.setTaskGraphLayout($0) })) {
                ForEach(TaskGraphLayoutChoice.allCases, id: \.self) { Text($0.title).tag($0) }
            }
            .pickerStyle(.menu).labelsHidden().fixedSize()
            .help("Graph layout: Auto, Timeline or Board")
            .accessibilityLabel("Graph layout")
            .accessibilityIdentifier("graph:layout")
            let vertical = model.taskGraphVertical
            Button { model.toggleTaskGraphVertical() } label: {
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
            if let g = graph, shown, model.taskGraphVertical {
                // Vertical: the graph scrolls down and sideways inside the page, never widening it.
                GraphScroller(model: model, graph: g, size: model.taskGraphSize, vertical: true,
                              fresh: model.history.restore <= 0, pinch: compact, open: { model.go(.task($0)) },
                              openLanded: { model.go(.landed) })
                    .padding(.horizontal, pad)
                hidden(g)
            } else {
                RestoringScroll(model: model, ready: graph != nil) {
                    VStack(alignment: .leading, spacing: theme.spacing) {
                        if let g = graph, shown {
                            GraphScroller(model: model, graph: g, size: model.taskGraphSize, vertical: false,
                                          fresh: model.history.restore <= 0, pinch: compact, open: { model.go(.task($0)) },
                                          openLanded: { model.go(.landed) })
                            hidden(g)
                        } else {
                            Text("Nothing to show").font(theme.body()).foregroundStyle(theme.muted)
                                .accessibilityIdentifier("graph:empty")
                        }
                    }
                    .padding([.horizontal, .bottom], pad)
                }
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
    @State private var placed = false
    @State private var nearOrigin: String?
    /// The loaded window of the canvas: moves only when the viewport leaves it, so a scroll does
    /// not rebuild the canvas on every frame.
    @State private var loaded: CGRect?

    var body: some View {
        let g = TaskGraphGeometry(graph, vertical: vertical, textZoom: theme.scale, size: size)
        ScrollViewReader { proxy in
            ScrollView([.horizontal, .vertical]) {
                TaskGraphCanvas(model: model, graph: graph, size: size, vertical: vertical, open: open, openLanded: openLanded,
                                visible: loaded)
                    .onGeometryChange(for: CGRect.self) { proxy in
                        // The viewport in canvas coordinates.
                        let content = proxy.frame(in: .scrollView)
                        let view = proxy.bounds(of: .scrollView) ?? .zero
                        return CGRect(x: view.minX - content.minX, y: view.minY - content.minY,
                                      width: view.width, height: view.height)
                    } action: { view in
                        guard view.width > 0, view.height > 0 else { return }
                        if let l = loaded, l.contains(view) { return }
                        loaded = view.insetBy(dx: -TaskGraphCanvas.cullMargin, dy: -TaskGraphCanvas.cullMargin)
                    }
                    .background(alignment: .topLeading) {
                        // One anchor per slot, since cards are placed by offset.
                        if vertical {
                            VStack(spacing: 0) {
                                anchors(g, length: g.slotStep, vertical: true)
                            }.scrollTargetLayout().padding(.top, TaskGraphGeometry.margin + g.gutter)
                        } else {
                            HStack(spacing: 0) {
                                anchors(g, length: g.slotStep, vertical: false)
                            }.scrollTargetLayout().padding(.leading, TaskGraphGeometry.margin + g.gutter)
                        }
                    }
            }
            .scrollPosition(id: $nearOrigin, anchor: vertical ? .top : .leading)
            .simultaneousGesture(MagnifyGesture().onEnded { v in
                guard pinch, let model else { return }
                let n = TaskGraphPinch.steps(scale: Double(v.magnification))
                if n != 0 { model.stepTaskCardSize(view: "graph", up: n > 0, legacyScaleKey: MonitorModel.GraphKeys.scale) }
            })
            .task(id: graph.nodes.count) {
                guard fresh, !placed, let s = graph.openingSlot else { return }
                placed = true
                proxy.scrollTo("graph-slot-\(s)", anchor: vertical ? .top : .leading)
            }
            .onChange(of: size) { _, _ in keep(proxy) }
            .onChange(of: vertical) { _, _ in keep(proxy) }
        }
    }

    @ViewBuilder
    private func anchors(_ g: TaskGraphGeometry, length: CGFloat, vertical v: Bool) -> some View {
        ForEach(0..<g.slotCount, id: \.self) { i in
            Color.clear.frame(width: v ? 1 : length, height: v ? length : 1).id("graph-slot-\(i)")
        }
    }

    /// Brings the remembered slot back to the origin once the new layout is in place.
    private func keep(_ proxy: ScrollViewProxy) {
        guard let id = nearOrigin else { return }
        DispatchQueue.main.async { proxy.scrollTo(id, anchor: vertical ? .top : .leading) }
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
