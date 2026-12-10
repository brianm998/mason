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

/// One card: the key line (key, then the project, cut with an ellipsis when it does not fit), the
/// title, a status dot. At the original size and below the title is one line (none when it does not
/// fit between the key line and the bar); at larger sizes the title wraps to as many lines as fit,
/// then the status text.
/// The fill is opaque, so an edge behind it never shows through.
struct TaskGraphCard: View {
    @Environment(\.theme) var theme
    let node: Mason_V1_GraphNode
    var scale: Double = 1
    var model: MonitorModel?
    var open: (UInt64) -> Void = { _ in }

    private var style: TaskBadgeStyle? { TaskBadgeStyle(node.hasBadge ? node.badge : nil) }

    var body: some View {
        let tone = GraphTone(status: node.status)
        let w = TaskGraphGeometry.cardWidth * CGFloat(scale), h = TaskGraphGeometry.cardHeight * CGFloat(scale)
        ZStack(alignment: .topLeading) {
            RoundedRectangle(cornerRadius: 6).fill(theme.graph(tone))
            if let model {
                LiveProgress(live: model.progress.entry(node.id), fallback: model.restingCells(task: node.id)) { cells in
                    column(bar: GraphProgressBar(cells: cells, status: node.status))
                }
            } else {
                column(bar: nil)
            }
            if style == nil {
                Circle().fill(theme.background).frame(width: 6, height: 6)
                    .offset(x: w - 12, y: 6)
            }
        }
        .frame(width: w, height: h)
        .clipShape(RoundedRectangle(cornerRadius: 6))
        .overlay(alignment: .topTrailing) {
            if let style {
                let d = TaskBadgeStyle.diameter * CGFloat(scale)
                TaskBadgeView(style: style, diameter: d)
                    .offset(x: d / 2, y: -d / 2)
            }
        }
        .graphHoverPanel(node: node, model: model, open: open)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(GraphHoverPanel(node).accessibilityLabel(key: node.key, running: spoken)
            + (style.map { " " + $0.spoken + "." } ?? ""))
        .accessibilityIdentifier("graph:card:\(node.id)")
    }

    /// What the running step says, for the accessibility label.
    private var spoken: String {
        guard let model else { return "" }
        return GraphProgressBar(cells: model.restingCells(task: node.id), status: node.status)?.spoken ?? ""
    }

    private var keyLine: some View {
        HStack(spacing: 4) {
            Text(node.key).font(.system(size: 11, weight: .semibold)).lineLimit(1).layoutPriority(1)
            Text(node.project).font(.system(size: 9)).lineLimit(1).truncationMode(.tail).opacity(0.85)
        }
    }

    /// Text on top, the bar block under it: one column, so no two lines share pixels.
    private func column(bar: GraphProgressBar?) -> some View {
        let showCount = bar != nil && scale >= GraphProgressBar.countFromScale && !(bar?.countText.isEmpty ?? true)
        let layout = TaskGraphGeometry.cardLayout(
            scale: scale, titleLines: TaskGraphGeometry.titleLinesNeeded(node.title, scale: scale), hasStatus: !node.statusText.isEmpty, hasCount: showCount)
        return VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 1) {
                keyLine
                if layout.titleLines > 0 {
                    Text(node.title).font(.system(size: 10)).lineLimit(layout.titleLines).truncationMode(.tail)
                }
                if layout.showStatus {
                    Text(node.statusText).font(.system(size: 9)).lineLimit(1).opacity(0.9)
                }
            }
            .padding(.leading, 6).padding(.top, TaskGraphGeometry.cardTopPad).padding(.trailing, 14)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .clipped()
            .foregroundStyle(theme.background)
            if let bar {
                GraphBarView(bar: bar, scale: scale, theme: theme)
            }
        }
    }
}

/// The bar along the bottom of a card: one segment per cell, the card's own background colour at
/// full strength for the fill and about 30% for the track. At scale 1.5 and up the running cell's
/// count is written above it.
struct GraphBarView: View {
    let bar: GraphProgressBar
    let scale: Double
    let theme: Theme

    var body: some View {
        let s = CGFloat(scale)
        VStack(alignment: .leading, spacing: 1) {
            if scale >= GraphProgressBar.countFromScale && !bar.countText.isEmpty {
                Text(bar.countText).font(.system(size: 9)).lineLimit(1).foregroundStyle(theme.background)
            }
            HStack(spacing: GraphProgressBar.gap) {
                ForEach(Array(bar.segments.enumerated()), id: \.offset) { _, seg in
                    GeometryReader { geo in
                        ZStack(alignment: .leading) {
                            Rectangle().fill(theme.background.opacity(0.3))
                            if seg.fraction > 0 {
                                Rectangle().fill(theme.background.opacity(seg.kind == .typical ? 0.6 : 1))
                                    .frame(width: geo.size.width * CGFloat(seg.fraction))
                            }
                            ForEach(Array(seg.ticks.enumerated()), id: \.offset) { _, t in
                                Rectangle().fill(theme.background.opacity(0.55)).frame(width: 0.5)
                                    .offset(x: geo.size.width * CGFloat(t))
                            }
                            if let tip = seg.tip {
                                GraphTipView(tip: tip, width: geo.size.width, theme: theme)
                            }
                        }
                    }
                }
            }
            .frame(height: GraphProgressBar.height * s)
        }
        .padding(.horizontal, 6 * s).padding(.bottom, TaskGraphGeometry.cardBottomPad)
        .accessibilityIdentifier("graph:bar")
    }
}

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
                ctx.stroke(line, with: .color(color), lineWidth: 1.5)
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

/// The whole graph at full size, in the order: zone headings and separators, edges, cards.
/// Cards come last, so edges are never drawn above one.
struct TaskGraphCanvas: View {
    @Environment(\.theme) var theme
    var model: MonitorModel?
    let graph: TaskGraphView
    var scale: Double = 1
    var vertical = false
    var open: (UInt64) -> Void = { _ in }
    var openLanded: () -> Void = {}

    var body: some View {
        let g = TaskGraphGeometry(graph, scale: scale, vertical: vertical, textZoom: theme.scale)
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
            TaskGraphEdges(graph: graph, geometry: g).frame(width: size.width, height: size.height)
            ForEach(graph.nodes, id: \.id) { n in
                let r = g.cardRect(n)
                Button { open(n.id) } label: { TaskGraphCard(node: n, scale: scale, model: model, open: open) }
                    .buttonStyle(.plain)
                    .offset(x: r.minX, y: r.minY)
            }
        }
        .frame(width: size.width, height: size.height, alignment: .topLeading)
    }

    private func separator(_ r: CGRect) -> some View {
        Rectangle().fill(theme.border).frame(width: r.width, height: r.height).offset(x: r.minX, y: r.minY)
    }
}

/// Task #2145: "-" and "+" (card size) and rotate (orientation), small bordered icon buttons in a row.
struct TaskGraphControls: View {
    let model: MonitorModel

    var body: some View {
        HStack(spacing: 6) {
            Button { model.stepTaskGraphScale(up: false) } label: { Image(systemName: "minus") }
                .disabled(!model.canStepTaskGraphScale(up: false))
                .help("Smaller cards").accessibilityLabel("Smaller cards")
                .accessibilityIdentifier("graph:smaller")
            Button { model.stepTaskGraphScale(up: true) } label: { Image(systemName: "plus") }
                .disabled(!model.canStepTaskGraphScale(up: true))
                .help("Larger cards").accessibilityLabel("Larger cards")
                .accessibilityIdentifier("graph:larger")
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
                if shown { TaskGraphControls(model: model) }
            }
            .padding([.horizontal, .top], pad)
            .padding(.bottom, shown || !compact ? theme.spacing : 0)
            .frame(maxWidth: .infinity)
            if let g = graph, shown, model.taskGraphVertical {
                // Vertical: the graph scrolls down and sideways inside the page, never widening it.
                GraphScroller(model: model, graph: g, scale: model.taskGraphScale, vertical: true,
                              fresh: model.history.restore <= 0, open: { model.go(.task($0)) },
                              openLanded: { model.go(.landed) })
                    .padding(.horizontal, pad)
                hidden(g)
            } else {
                RestoringScroll(model: model, ready: graph != nil) {
                    VStack(alignment: .leading, spacing: theme.spacing) {
                        if let g = graph, shown {
                            GraphScroller(model: model, graph: g, scale: model.taskGraphScale, vertical: false,
                                          fresh: model.history.restore <= 0, open: { model.go(.task($0)) },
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
private struct GraphScroller: View {
    var model: MonitorModel?
    let graph: TaskGraphView
    let scale: Double
    let vertical: Bool
    let fresh: Bool
    let open: (UInt64) -> Void
    var openLanded: () -> Void = {}
    @Environment(\.theme) var theme
    @State private var placed = false
    @State private var nearOrigin: String?

    var body: some View {
        let g = TaskGraphGeometry(graph, scale: scale, vertical: vertical, textZoom: theme.scale)
        ScrollViewReader { proxy in
            ScrollView([.horizontal, .vertical]) {
                TaskGraphCanvas(model: model, graph: graph, scale: scale, vertical: vertical, open: open, openLanded: openLanded)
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
            .task(id: graph.nodes.count) {
                guard fresh, !placed, let s = graph.openingSlot else { return }
                placed = true
                proxy.scrollTo("graph-slot-\(s)", anchor: vertical ? .top : .leading)
            }
            .onChange(of: scale) { _, _ in keep(proxy) }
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

/// The condensed graph of Home. It reads only the graph, so graph updates redraw nothing else.
struct TaskGraphStripView: View {
    let model: MonitorModel

    var body: some View {
        TaskGraphStripContent(graph: model.taskGraph)
            .contentShape(Rectangle())
            .onTapGesture { model.go(.graph) }
    }
}

/// The strip itself: a rounded rect per node (no text), thin edges behind.
struct TaskGraphStripContent: View {
    @Environment(\.theme) var theme
    let graph: TaskGraphView?

    var body: some View {
        if let graph, !graph.nodes.isEmpty {
            Canvas { ctx, size in
                let s = TaskGraphStrip(graph, width: size.width)
                var edges = Path()
                for (a, b) in s.segments(of: graph) { edges.move(to: a); edges.addLine(to: b) }
                ctx.stroke(edges, with: .color(edgeColor(theme).opacity(0.6)), lineWidth: 1)
                for n in graph.nodes {
                    let r = s.rect(n)
                    ctx.fill(Path(roundedRect: r, cornerRadius: 2), with: .color(theme.graph(GraphTone(status: n.status))))
                    if let b = TaskBadgeStyle(n.hasBadge ? n.badge : nil), b.level != .info {
                        let mark = CGRect(x: r.minX, y: r.minY, width: r.width, height: 2)
                        ctx.fill(Path(mark), with: .color(b.level == .act ? theme.attention : theme.slow))
                    }
                }
            }
            .frame(maxWidth: .infinity).frame(height: TaskGraphStrip.height)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("Task graph, \(graph.nodes.count) tasks")
            .accessibilityIdentifier("home:graph-strip")
        } else {
            Text("Nothing to show").font(theme.small()).foregroundStyle(theme.muted)
                .frame(maxWidth: .infinity, minHeight: TaskGraphStrip.height, alignment: .leading)
                .accessibilityIdentifier("home:graph-strip")
        }
    }
}
