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

/// One card: key, title on one line, a project tag when several projects are shown, a status dot.
/// The fill is opaque, so an edge behind it never shows through.
struct TaskGraphCard: View {
    @Environment(\.theme) var theme
    let node: Mason_V1_GraphNode
    let showProject: Bool
    var open: (UInt64) -> Void = { _ in }

    var body: some View {
        let tone = GraphTone(status: node.status)
        ZStack(alignment: .topLeading) {
            RoundedRectangle(cornerRadius: 6).fill(theme.graph(tone))
            VStack(alignment: .leading, spacing: 1) {
                HStack(spacing: 4) {
                    Text(node.key).font(.system(size: 11, weight: .semibold)).lineLimit(1)
                    if showProject {
                        Text(node.project).font(.system(size: 9)).lineLimit(1).opacity(0.85)
                    }
                }
                Text(node.title).font(.system(size: 10)).lineLimit(1).truncationMode(.tail)
            }
            .foregroundStyle(theme.background)
            .padding(.leading, 6).padding(.top, 4).padding(.trailing, 14)
            Circle().fill(theme.background).frame(width: 6, height: 6)
                .offset(x: TaskGraphGeometry.cardWidth - 12, y: 6)
        }
        .frame(width: TaskGraphGeometry.cardWidth, height: TaskGraphGeometry.cardHeight)
        .graphHoverPanel(node: node, open: open)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(GraphHoverPanel(node).accessibilityLabel(key: node.key))
        .accessibilityIdentifier("graph:card:\(node.id)")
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

    var body: some View {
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
    let graph: TaskGraphView
    var open: (UInt64) -> Void = { _ in }
    var openLanded: () -> Void = {}

    var body: some View {
        let g = TaskGraphGeometry(graph)
        let size = g.canvasSize
        let showProject = Set(graph.nodes.map(\.project)).count > 1
        ZStack(alignment: .topLeading) {
            ForEach(Array(graph.zones.enumerated()), id: \.offset) { i, z in
                let r = g.zoneRect(first: Int(z.firstSlot), last: Int(z.lastSlot))
                ZoneHeading(state: z.state, text: "\(z.title) \(z.count)")
                    .frame(width: r.width, height: r.height, alignment: .topLeading)
                    .offset(x: r.minX, y: r.minY)
                if i > 0 {
                    Rectangle().fill(theme.border).frame(width: 1, height: size.height - TaskGraphGeometry.margin)
                        .offset(x: g.separatorX(beforeSlot: Int(z.firstSlot)), y: TaskGraphGeometry.margin)
                }
            }
            if graph.landedCount > 0 {
                let r = g.landedRect
                Rectangle().fill(theme.border).frame(width: 1, height: size.height - TaskGraphGeometry.margin)
                    .offset(x: g.separatorX(beforeSlot: g.slotCount), y: TaskGraphGeometry.margin)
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
                    Rectangle().fill(theme.border).frame(width: size.width - 2 * TaskGraphGeometry.margin, height: 1)
                        .offset(x: TaskGraphGeometry.margin, y: g.bandSeparatorY(firstLane: Int(b.firstLane)))
                }
            }
            TaskGraphEdges(graph: graph, geometry: g).frame(width: size.width, height: size.height)
            ForEach(graph.nodes, id: \.id) { n in
                let r = g.cardRect(n)
                Button { open(n.id) } label: { TaskGraphCard(node: n, showProject: showProject, open: open) }
                    .buttonStyle(.plain)
                    .offset(x: r.minX, y: r.minY)
            }
        }
        .frame(width: size.width, height: size.height, alignment: .topLeading)
    }
}

/// The full page of the task graph.
struct TaskGraphPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var compact = false

    var body: some View {
        RestoringScroll(model: model, ready: model.taskGraph != nil) {
            VStack(alignment: .leading, spacing: theme.spacing) {
                if !compact { Text("Task graph").font(theme.title()).foregroundStyle(theme.text) }
                if let g = model.taskGraph, !g.nodes.isEmpty {
                    GraphScroller(graph: g, fresh: model.history.restore <= 0, open: { model.go(.task($0)) },
                                  openLanded: { model.go(.landed) })
                    if g.hiddenHistory > 0 {
                        Text("\(g.hiddenHistory) older failed tasks not shown")
                            .font(theme.small()).foregroundStyle(theme.muted)
                            .accessibilityIdentifier("graph:hidden")
                    }
                } else {
                    Text("Nothing to show").font(theme.body()).foregroundStyle(theme.muted)
                        .accessibilityIdentifier("graph:empty")
                }
            }
            .padding(compact ? theme.spacing : theme.spacingLarge)
        }
    }
}

/// The canvas in a horizontal scroll view that opens on the first running card.
private struct GraphScroller: View {
    let graph: TaskGraphView
    let fresh: Bool
    let open: (UInt64) -> Void
    var openLanded: () -> Void = {}
    @State private var placed = false

    var body: some View {
        let g = TaskGraphGeometry(graph)
        ScrollViewReader { proxy in
            ScrollView(.horizontal) {
                TaskGraphCanvas(graph: graph, open: open, openLanded: openLanded)
                    .background(alignment: .topLeading) {
                        // One anchor per slot, since cards are placed by offset.
                        HStack(spacing: 0) {
                            ForEach(0..<g.slotCount, id: \.self) { i in
                                Color.clear.frame(width: TaskGraphGeometry.slotPitch, height: 1).id("graph-slot-\(i)")
                            }
                        }.padding(.leading, TaskGraphGeometry.margin + g.gutter)
                    }
            }
            .task(id: graph.nodes.count) {
                guard fresh, !placed, let s = graph.openingSlot else { return }
                placed = true
                proxy.scrollTo("graph-slot-\(s)", anchor: .leading)
            }
        }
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
