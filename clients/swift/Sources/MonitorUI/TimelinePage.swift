// SPDX-License-Identifier: GPL-3.0-or-later

import MasonMascot
import MasonProtocol
import MasonTokens
import MonitorCore
import SwiftUI

/// Pure rules of the Timeline page (#2621), kept apart from the views so tests can read them.
enum TimelineRules {
    static let rowHeight: CGFloat = 22
    static let rowHeightPhone: CGFloat = 30
    static let rowGap: CGFloat = 4
    static let axisHeight: CGFloat = 20
    static let minZoom = 1.0
    static let maxZoom = 24.0

    /// "Nothing ran in the last 24 hours".
    static func emptyText(spanMs: UInt64) -> String {
        let h = spanMs / 3_600_000
        let words = h >= 48 ? "\(h / 24) days" : "\(h) hours"
        return "Nothing ran in the last \(words)"
    }

    static func clamp(zoom: Double) -> Double { min(maxZoom, max(minZoom, zoom)) }

    /// The key fits on a bar when the bar is wider than the text needs.
    static func keyFits(key: String, width: CGFloat, scale: Double) -> Bool {
        width >= CGFloat(Double(key.count) * 7.5 * scale + 10)
    }

    static func clock(_ ms: UInt64) -> String {
        let f = DateFormatter()
        f.dateFormat = "HH:mm"
        return f.string(from: Date(timeIntervalSince1970: Double(ms) / 1000))
    }

    static func axisLabel(_ t: TimelineGeometry.AxisTick) -> String {
        let d = Date(timeIntervalSince1970: Double(t.ms) / 1000)
        let f = DateFormatter()
        f.dateFormat = t.day ? "EEE d MMM" : "HH:mm"
        return f.string(from: d)
    }

    static func nowMs(_ date: Date = Date()) -> UInt64 { UInt64(max(0, date.timeIntervalSince1970) * 1000) }
}

private struct TimelineOffsetKey: PreferenceKey {
    static var defaultValue: CGFloat = 0
    static func reduce(value: inout CGFloat, nextValue: () -> CGFloat) { value = nextValue() }
}

/// The legend, which is the filter: a chip per state with its swatch and a checkbox.
struct TimelineLegend: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        let hidden = model.timelineHidden
        TaskFlow(spacing: theme.spacingSmall) {
            ForEach(TimelineGeometry.barStates, id: \.self) { s in
                let on = !hidden.contains(s)
                Button { model.toggleTimelineState(s) } label: {
                    HStack(spacing: 4) {
                        Image(systemName: on ? "checkmark.square.fill" : "square").foregroundStyle(on ? theme.accent : theme.muted)
                        RoundedRectangle(cornerRadius: 3).fill(theme.stateColor(s)).frame(width: 12, height: 12)
                        Text(TimelineGeometry.stateName(s)).font(theme.body()).foregroundStyle(on ? theme.text : theme.muted)
                    }
                }
                .buttonStyle(.plain).touchTarget()
                .accessibilityLabel("\(TimelineGeometry.stateName(s)), \(on ? "shown" : "hidden")")
                .accessibilityIdentifier("timeline:state:\(s)")
            }
            Button("Show all") { model.showAllTimelineStates() }
                .buttonStyle(.plain).font(theme.body()).foregroundStyle(theme.accent).touchTarget()
                .accessibilityIdentifier("timeline:show-all")
        }
    }
}

/// The page: a span picker and the legend on top, a time axis, then one row per packed lane.
struct TimelinePage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var compact = false
    /// Tests give a fixed clock; live pages tick every 30 seconds.
    var fixedNowMs: UInt64?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            header
            if let fixed = fixedNowMs {
                TimelineBody(model: model, compact: compact, nowMs: fixed)
            } else {
                TimelineView(.periodic(from: .now, by: 30)) { ctx in
                    TimelineBody(model: model, compact: compact, nowMs: TimelineRules.nowMs(ctx.date))
                }
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .accessibilityIdentifier("timeline:page")
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            HStack {
                if !compact { Text("Timeline").font(theme.title()).foregroundStyle(theme.text) }
                Picker("Span", selection: Binding(get: { model.timelineSpanMs }, set: { model.setTimelineSpan($0) })) {
                    ForEach(MonitorModel.timelineSpans, id: \.ms) { Text($0.label).tag($0.ms) }
                }
                .pickerStyle(.segmented).labelsHidden().frame(maxWidth: 300)
                .accessibilityIdentifier("timeline:span")
                Spacer(minLength: 0)
            }
            TimelineLegend(model: model)
        }
        .padding([.horizontal, .top], compact ? theme.spacing : theme.spacingLarge)
        .padding(.bottom, theme.spacing)
    }
}

/// One entry per mounted timeline. Swift arrays share storage across copies of the
/// same snapshot, so equality can skip walking unchanged tasks and spans.
@MainActor
final class TimelineCache {
    private struct Key: Equatable {
        let span: UInt64
        let visible: Set<String>
        let minute: UInt64
        let zone: Int64
    }

    private var snapshot: Mason_V1_TimelineView?
    private var key: Key?
    private var layout: TimelineGeometry.Layout?
    private(set) var titles: [UInt64: String] = [:]
    private(set) var passes = 0

    func resolve(_ view: Mason_V1_TimelineView, span: UInt64, visible: Set<String>,
                 nowMs: UInt64) -> TimelineGeometry.Layout {
        let next = Key(span: span, visible: visible, minute: nowMs / 60_000,
                       zone: Int64(TimeZone.current.secondsFromGMT()) * 1000)
        if snapshot != view {
            snapshot = view
            titles = Dictionary(view.tasks.lazy.map { ($0.id, $0.title) }, uniquingKeysWith: { first, _ in first })
        } else if key == next, let layout {
            return layout
        }
        passes += 1
        let result = TimelineGeometry.layout(view, visible: visible, fromMs: nowMs > span ? nowMs - span : 0,
                                             nowMs: nowMs, tzOffsetMs: next.zone)
        key = next
        layout = result
        return result
    }
}

struct TimelineSelection: Equatable {
    let taskId: UInt64
    let start: UInt64

    func locate(in layout: TimelineGeometry.Layout, width: CGFloat, height: CGFloat)
        -> (segment: TimelineGeometry.Segment, rect: CGRect)? {
        for (i, row) in layout.rows.enumerated() {
            if let s = row.segments.first(where: { $0.taskId == taskId && $0.realStart == start }) {
                return (s, CGRect(x: CGFloat(s.x0) * width, y: CGFloat(i) * (height + TimelineRules.rowGap),
                                  width: max(1, CGFloat(s.x1 - s.x0) * width), height: height))
            }
        }
        return nil
    }
}

/// The axis and the rows, scrolling and zooming.
struct TimelineBody: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let compact: Bool
    let nowMs: UInt64
    @State var cache = TimelineCache()
    @State var zoom = 1.0
    @State var popover: TimelineSelection? = nil
    var onSegmentBuilt: ((TimelineGeometry.Segment) -> Void)?
    @State private var pinned = true
    @State private var trailingDistance: CGFloat = 0
    private static let stridePoints: CGFloat = 128

    var body: some View {
        let span = model.timelineSpanMs
        let layout = model.timeline.map {
            cache.resolve($0, span: span, visible: model.timelineVisible, nowMs: nowMs)
        }
        let titles = cache.titles
        VStack(alignment: .leading, spacing: 0) {
            if let layout, !layout.isEmpty {
                zoomBar
                GeometryReader { geo in
                    chart(layout, titles: titles, viewport: geo.size.width)
                }
                if let h = model.timeline?.hidden, h > 0 {
                    Text("\(h) older tasks not shown").font(theme.body()).foregroundStyle(theme.muted).padding(theme.spacing)
                }
            } else if model.timeline != nil {
                Text(TimelineRules.emptyText(spanMs: span)).font(theme.body()).foregroundStyle(theme.muted)
                    .padding(theme.spacingLarge).accessibilityIdentifier("timeline:empty")
            } else {
                ViewLoadingView(model: model, page: .timeline).padding(theme.spacingLarge)
            }
        }
    }

    private var zoomBar: some View {
        HStack(spacing: 6) {
            Button { zoom = TimelineRules.clamp(zoom: zoom * 1.5) } label: { Image(systemName: "plus.magnifyingglass") }
                .keyboardShortcut("+", modifiers: .command).help("Zoom in")
                .accessibilityIdentifier("timeline:zoom-in")
            Button { zoom = TimelineRules.clamp(zoom: zoom / 1.5) } label: { Image(systemName: "minus.magnifyingglass") }
                .keyboardShortcut("-", modifiers: .command).help("Zoom out")
                .accessibilityIdentifier("timeline:zoom-out")
            if !pinned {
                Button("Now") { pinned = true }.accessibilityIdentifier("timeline:now")
            }
            Spacer(minLength: 0)
        }
        .buttonStyle(.bordered).controlSize(.small)
        .padding(.horizontal, compact ? theme.spacing : theme.spacingLarge)
        .padding(.bottom, 4)
    }

    private func chart(_ layout: TimelineGeometry.Layout, titles: [UInt64: String], viewport: CGFloat) -> some View {
        let padding = compact ? theme.spacing : theme.spacingLarge
        let width = max(100, viewport - 2 * padding) * CGFloat(zoom)
        let rowH = (compact ? TimelineRules.rowHeightPhone : TimelineRules.rowHeight) * CGFloat(theme.scale)
        // Track the padded right edge in steps. Overscan covers the distance
        // between updates, including the one-point minimum bar width.
        let right = width + padding - min(trailingDistance, max(0, width + 2 * padding - viewport))
        let margin = 2 * Self.stridePoints
        let window = (right - viewport - margin)...(right + margin)
        let selected = popover?.locate(in: layout, width: width, height: rowH)
        return ScrollViewReader { proxy in
            ScrollView([.vertical]) {
                ScrollView(.horizontal) {
                    VStack(alignment: .leading, spacing: 0) {
                        axis(layout, width: width)
                        ZStack(alignment: .topLeading) {
                            ForEach(Array(layout.rows.enumerated()), id: \.offset) { i, row in
                                rowView(row, titles: titles, window: window, width: width, height: rowH)
                                    .offset(y: CGFloat(i) * (rowH + TimelineRules.rowGap))
                            }
                            Rectangle().fill(theme.accent).frame(width: 1.5)
                                .frame(height: CGFloat(layout.rows.count) * (rowH + TimelineRules.rowGap))
                                .offset(x: width - 1.5).allowsHitTesting(false)
                                .accessibilityIdentifier("timeline:now-line")
                        }
                        .frame(width: width, height: CGFloat(layout.rows.count) * (rowH + TimelineRules.rowGap), alignment: .topLeading)
                        .popover(isPresented: Binding(get: { selected != nil }, set: { if !$0 { popover = nil } }),
                                 attachmentAnchor: .rect(.rect(selected?.rect ?? .zero))) {
                            if let s = selected?.segment {
                                VStack(alignment: .leading, spacing: 6) {
                                    Text(TimelineGeometry.hover(s, clock: TimelineRules.clock))
                                        .font(theme.body()).fixedSize(horizontal: false, vertical: true)
                                    Button("Open \(s.key)") { popover = nil; model.go(.task(s.taskId)) }
                                }
                                .padding(theme.spacing).presentationCompactAdaptation(.popover)
                            }
                        }
                        .onChange(of: selected == nil) { _, missing in if missing { popover = nil } }
                        Color.clear.frame(width: width, height: 1)
                    }
                    .padding(.horizontal, padding)
                    .overlay(alignment: .bottomTrailing) {
                        Color.clear.frame(width: 1, height: 1).id("timeline-end")
                    }
                    .background(GeometryReader { g in
                        Color.clear.preference(key: TimelineOffsetKey.self, value: g.frame(in: .named("timeline-scroll")).maxX)
                    })
                }
                .coordinateSpace(name: "timeline-scroll")
                .onPreferenceChange(TimelineOffsetKey.self) { maxX in
                    // Scrolled away from now once the right edge is more than a few points past the viewport.
                    let distance = max(0, maxX - viewport)
                    let step = (distance / Self.stridePoints).rounded() * Self.stridePoints
                    if step != trailingDistance { trailingDistance = step }
                    let away = distance > 4
                    if away == pinned { pinned = !away }
                }
                .onChange(of: pinned) { _, p in if p { proxy.scrollTo("timeline-end", anchor: .trailing) } }
                .onChange(of: zoom) { _, _ in if pinned { proxy.scrollTo("timeline-end", anchor: .trailing) } }
                .onAppear { proxy.scrollTo("timeline-end", anchor: .trailing) }
            }
        }
        .simultaneousGesture(MagnifyGesture().onEnded { v in zoom = TimelineRules.clamp(zoom: zoom * Double(v.magnification)) })
    }

    private func axis(_ layout: TimelineGeometry.Layout, width: CGFloat) -> some View {
        ZStack(alignment: .topLeading) {
            ForEach(layout.ticks, id: \.ms) { t in
                Text(TimelineRules.axisLabel(t)).font(theme.small())
                    .foregroundStyle(theme.muted).fixedSize()
                    .offset(x: CGFloat(t.x) * width + 2)
                Rectangle().fill(theme.border).frame(width: 1, height: TimelineRules.axisHeight)
                    .offset(x: CGFloat(t.x) * width)
            }
        }
        .frame(width: width, height: TimelineRules.axisHeight * CGFloat(theme.scale), alignment: .topLeading)
        .accessibilityIdentifier("timeline:axis")
    }

    private func rowView(_ row: TimelineGeometry.Row, titles: [UInt64: String], window: ClosedRange<CGFloat>,
                         width: CGFloat, height: CGFloat) -> some View {
        let indices = row.segments.indices.filter { i in
            let s = row.segments[i]
            return CGFloat(s.x1) * width >= window.lowerBound && CGFloat(s.x0) * width <= window.upperBound
        }
        return ZStack(alignment: .topLeading) {
            ForEach(indices, id: \.self) { i in
                segment(row.segments[i], width: width, height: height)
            }
            ForEach(Array(row.badges.enumerated()), id: \.offset) { _, b in
                badge(b, title: titles[b.taskId] ?? "", width: width, height: height)
            }
            ForEach(Array(row.ticks.enumerated()), id: \.offset) { _, t in
                Rectangle().fill(theme.muted).frame(width: 2, height: height)
                    .offset(x: CGFloat(t.x) * width - 1)
                    .help("\(t.key) — Canceled (\(TimelineRules.clock(t.ms)))")
                    .accessibilityIdentifier("timeline:tick:\(t.taskId)")
            }
        }
        .frame(width: width, height: height, alignment: .topLeading)
    }

    private func segment(_ s: TimelineGeometry.Segment, width: CGFloat, height: CGFloat) -> some View {
        let w = max(1, CGFloat(s.x1 - s.x0) * width)
        let text = TimelineGeometry.hover(s, clock: TimelineRules.clock)
        onSegmentBuilt?(s)
        return RoundedRectangle(cornerRadius: 4)
            .fill(theme.stateColor(s.state))
            .overlay(alignment: .leading) {
                if s.first, TimelineRules.keyFits(key: s.key, width: w, scale: theme.scale) {
                    Text(s.key).font(theme.small(.semibold)).foregroundStyle(.white)
                        .shadow(color: .black.opacity(0.5), radius: 1).padding(.leading, 4).allowsHitTesting(false)
                }
            }
            .frame(width: w, height: height)
            .offset(x: CGFloat(s.x0) * width)
            .help(text)
            .onTapGesture(count: 2) { model.go(.task(s.taskId)) }
            .onTapGesture { if compact { popover = TimelineSelection(taskId: s.taskId, start: s.realStart) } }
            .accessibilityLabel(text)
            .accessibilityIdentifier("timeline:segment:\(s.taskId):\(s.state)")
    }

    private func badge(_ b: TimelineGeometry.Mark, title: String, width: CGFloat, height: CGFloat) -> some View {
        let side = height
        return Group {
            if let image = Mascot.icon("landed", size: MasonTokens.sizeMascotIconSmall) {
                image.resizable().frame(width: side, height: side)
            } else {
                Image(systemName: "checkmark.circle.fill").foregroundStyle(theme.stateColor("review"))
            }
        }
        .offset(x: CGFloat(b.x) * width + 1)
        .help(TimelineGeometry.hover(badge: b, title: title, clock: TimelineRules.clock))
        .onTapGesture(count: 2) { model.go(.task(b.taskId)) }
        .accessibilityLabel("\(b.key) landed")
        .accessibilityIdentifier("timeline:badge:\(b.taskId)")
    }
}
