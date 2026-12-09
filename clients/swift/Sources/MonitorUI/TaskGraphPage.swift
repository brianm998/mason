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

/// One card: key, title, a project tag when several projects are shown, a status dot. At the
/// original size and below the title is one line; at larger sizes the card uses its room: the title
/// wraps to as many lines as fit, then the status text, then the project.
/// The fill is opaque, so an edge behind it never shows through.
struct TaskGraphCard: View {
    @Environment(\.theme) var theme
    let node: Mason_V1_GraphNode
    let showProject: Bool
    var scale: Double = 1
    var model: MonitorModel?
    var open: (UInt64) -> Void = { _ in }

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
            Circle().fill(theme.background).frame(width: 6, height: 6)
                .offset(x: w - 12, y: 6)
        }
        .frame(width: w, height: h)
        .clipShape(RoundedRectangle(cornerRadius: 6))
        .graphHoverPanel(node: node, model: model, open: open)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(GraphHoverPanel(node).accessibilityLabel(key: node.key, running: spoken))
        .accessibilityIdentifier("graph:card:\(node.id)")
    }

    /// What the running step says, for the accessibility label.
    private var spoken: String {
        guard let model else { return "" }
        return GraphProgressBar(cells: model.restingCells(task: node.id), status: node.status)?.spoken ?? ""
    }

    private var keyLine: some View {
        HStack(spacing: 4) {
            Text(node.key).font(.system(size: 11, weight: .semibold)).lineLimit(1)
            if showProject && scale <= 1 {
                Text(node.project).font(.system(size: 9)).lineLimit(1).opacity(0.85)
            }
        }
    }

    /// Text on top, the bar block under it: one column, so no two lines share pixels.
    private func column(bar: GraphProgressBar?) -> some View {
        let showCount = bar != nil && scale >= GraphProgressBar.countFromScale && !(bar?.countText.isEmpty ?? true)
        let layout = TaskGraphGeometry.cardLayout(
            scale: scale, titleLines: TaskGraphGeometry.titleLinesNeeded(node.title, scale: scale), hasStatus: !node.statusText.isEmpty, hasProject: showProject, hasCount: showCount)
        return VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 1) {
                keyLine
                Text(node.title).font(.system(size: 10)).lineLimit(scale > 1 ? layout.titleLines : 1).truncationMode(.tail)
                if layout.showStatus {
                    Text(node.statusText).font(.system(size: 9)).lineLimit(1).opacity(0.9)
                }
                if layout.showProject {
                    Text(node.project).font(.system(size: 9)).lineLimit(1).opacity(0.85)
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
                        }
                    }
                }
            }
            .frame(height: GraphProgressBar.height * s)
        }
        .padding(.horizontal, 6 * s).padding(.bottom, 2 * s)
        .accessibilityIdentifier("graph:bar")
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

/// A zone heading: its state icon above the text, left-aligned. The icon row keeps its height
/// when the state is unknown or empty, so headings stay level.
struct ZoneHeading: View {
    @Environment(\.theme) var theme
    let state: String
    let text: String
    /// In a vertical graph the heading is one row: the icon left of the text.
    var inRow = false

    var body: some View {
        if inRow {
            HStack(spacing: TaskGraphGeometry.headingIconGap + 2) {
                Color.clear.frame(width: TaskGraphGeometry.headingIconHeight, height: TaskGraphGeometry.headingIconHeight)
                    .overlay(alignment: .leading) { StateIcon(state: state) }
                Text(text).font(theme.small(.semibold)).foregroundStyle(theme.muted).lineLimit(1)
            }
            .frame(height: TaskGraphGeometry.headingTextHeight, alignment: .leading)
        } else {
            stacked
        }
    }

    private var stacked: some View {
        VStack(alignment: .leading, spacing: TaskGraphGeometry.headingIconGap) {
            // A clear row with the icon over it: an unknown state draws no icon, and the row (and
            // so the text under it) keeps its place.
            Color.clear.frame(width: TaskGraphGeometry.headingIconHeight, height: TaskGraphGeometry.headingIconHeight)
                .overlay(alignment: .leading) { StateIcon(state: state) }
            Text(text).font(theme.small(.semibold)).foregroundStyle(theme.muted).lineLimit(1)
                .frame(height: TaskGraphGeometry.headingTextHeight, alignment: .leading)
        }
    }
}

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
        let g = TaskGraphGeometry(graph, scale: scale, vertical: vertical)
        let size = g.canvasSize
        let showProject = Set(graph.nodes.map(\.project)).count > 1
        let m = TaskGraphGeometry.margin
        ZStack(alignment: .topLeading) {
            ForEach(Array(graph.zones.enumerated()), id: \.offset) { i, z in
                let r = g.zoneRect(first: Int(z.firstSlot), last: Int(z.lastSlot))
                ZoneHeading(state: z.state, text: "\(z.title) \(z.count)", inRow: vertical)
                    .frame(width: r.width, height: r.height, alignment: .topLeading)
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
                    ZoneHeading(state: "landed", text: "Landed \(graph.landedCount) >", inRow: vertical)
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
                Button { open(n.id) } label: { TaskGraphCard(node: n, showProject: showProject, scale: scale, model: model, open: open) }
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
            if let g = graph, shown, model.taskGraphVertical {
                // Vertical: the graph scrolls down inside the page.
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

/// The canvas in a scroll view (horizontal, or vertical for the vertical graph) that opens on the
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
    @State private var placed = false
    @State private var nearOrigin: String?

    var body: some View {
        let g = TaskGraphGeometry(graph, scale: scale, vertical: vertical)
        ScrollViewReader { proxy in
            ScrollView(vertical ? .vertical : .horizontal) {
                TaskGraphCanvas(model: model, graph: graph, scale: scale, vertical: vertical, open: open, openLanded: openLanded)
                    .background(alignment: .topLeading) {
                        // One anchor per slot, since cards are placed by offset.
                        if vertical {
                            VStack(spacing: 0) {
                                anchors(g, length: g.cardH + g.slotGapScaled, vertical: true)
                            }.scrollTargetLayout().padding(.top, TaskGraphGeometry.margin + g.gutter)
                        } else {
                            HStack(spacing: 0) {
                                anchors(g, length: g.cardW + g.slotGapScaled, vertical: false)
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
