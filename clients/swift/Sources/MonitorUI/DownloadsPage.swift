// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The Downloads page (D6): downloads over time by day, week or month, the platforms, and a table
/// per release. The daemon computes every number; `DownloadsRules` words and lays them out.
/// `readOnly` is the phone: the chart and the table, without expanding a row to its assets.
struct DownloadsPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var readOnly: Bool?
    @Environment(\.features) private var features
    private var isReadOnly: Bool { features.releasesReadOnly(override: readOnly) }
    @State private var expanded: Set<String> = []

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: theme.spacing) {
                Text("Downloads").font(theme.title())
                if model.project.isEmpty {
                    Text("Pick a project to see its downloads").font(theme.body()).foregroundStyle(theme.muted)
                } else if let d = model.downloads {
                    content(d)
                } else {
                    Text("Loading downloads…").font(theme.body()).foregroundStyle(theme.muted)
                }
            }
            .padding(theme.spacingLarge)
            .frame(maxWidth: .infinity, alignment: .topLeading)
        }
        .accessibilityIdentifier(DownloadsRules.pageId())
    }

    @ViewBuilder private func content(_ d: Mason_V1_Downloads) -> some View {
        let other = model.downloadsOther
        if let empty = DownloadsRules.emptyText(d, other: other), !d.hasRepo_p {
            Text(empty).font(theme.body()).foregroundStyle(theme.muted).accessibilityIdentifier("downloads:empty")
        } else {
            header(d, other: other)
            notes(d)
            unitPicker
            DownloadsChart(bars: DownloadsRules.bars(d))
            legend
            if let note = DownloadsRules.beforeNote(d) {
                Text(note).font(theme.body()).accessibilityIdentifier(DownloadsRules.beforeId())
            }
            platformTotals(d)
            if let empty = DownloadsRules.emptyText(d, other: other) {
                Text(empty).font(theme.body()).foregroundStyle(theme.muted).accessibilityIdentifier("downloads:empty")
            }
            table(d, other: other)
            Button(DownloadsRules.toggleLabel(hidden: d.hiddenOther, on: other)) { model.setDownloadsOther(!other) }
                .accessibilityIdentifier(DownloadsRules.otherToggleId())
        }
    }

    private func header(_ d: Mason_V1_Downloads, other: Bool) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            if let h = DownloadsRules.headerLine(d, other: other) { Text(h).font(theme.body(.semibold)) }
            Text([DownloadsRules.trackingLine(d), DownloadsRules.asOfText(d)].compactMap { $0 }.joined(separator: " · "))
                .font(theme.small()).foregroundStyle(theme.muted)
        }
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier(DownloadsRules.headerId())
    }

    @ViewBuilder private func notes(_ d: Mason_V1_Downloads) -> some View {
        ForEach(Array(d.notes.enumerated()), id: \.offset) { _, note in
            Text(note).font(theme.small()).foregroundStyle(theme.muted)
        }
    }

    private var unitPicker: some View {
        HStack(spacing: theme.spacingSmall) {
            ForEach(DownloadsRules.units, id: \.self) { u in
                Button(u.capitalized) { model.setDownloadsBy(u) }
                    .buttonStyle(.bordered).tint(model.downloadsBy == u ? theme.accent : theme.muted)
                    .accessibilityIdentifier(DownloadsRules.byId(u))
            }
        }
    }

    private var legend: some View {
        HStack(spacing: theme.spacing) {
            ForEach(DownloadsRules.platforms, id: \.self) { p in
                HStack(spacing: 4) {
                    Rectangle().fill(downloadsColor(p, theme)).frame(width: 10, height: 10)
                    Text(p).font(theme.small()).foregroundStyle(theme.muted)
                }
            }
        }
    }

    @ViewBuilder private func platformTotals(_ d: Mason_V1_Downloads) -> some View {
        let shares = DownloadsRules.shares(d)
        if !shares.isEmpty {
            HStack(spacing: theme.spacingLarge) {
                ForEach(shares, id: \.name) { s in
                    Text("\(s.name) \(s.total) (\(s.percent)%)").font(theme.body())
                        .accessibilityIdentifier(DownloadsRules.platformId(s.name))
                }
            }
        }
    }

    @ViewBuilder private func table(_ d: Mason_V1_Downloads, other: Bool) -> some View {
        let cols = isReadOnly ? [0, 2, 4] : Array(DownloadsRules.columns.indices)
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            HStack {
                ForEach(cols, id: \.self) { i in
                    Text(DownloadsRules.columns[i]).font(theme.small(.semibold)).foregroundStyle(theme.muted)
                        .frame(maxWidth: .infinity, alignment: i == 0 ? .leading : .trailing)
                }
            }
            ForEach(DownloadsRules.groups(d, other: other), id: \.heading) { g in
                if let h = g.heading { Text(h).font(theme.body(.semibold)).padding(.top, theme.spacingSmall) }
                ForEach(g.rows, id: \.id) { r in
                    Button { if !isReadOnly { toggle(r.tag) } } label: {
                        HStack {
                            ForEach(cols, id: \.self) { i in
                                Text(r.cells[i]).font(theme.body()).monospacedDigit()
                                    .frame(maxWidth: .infinity, alignment: i == 0 ? .leading : .trailing)
                            }
                        }
                    }
                    .buttonStyle(.plain)
                    .accessibilityIdentifier(DownloadsRules.releaseId(r.tag))
                    if !isReadOnly && expanded.contains(r.tag) {
                        ForEach(r.assets, id: \.id) { a in
                            Text(DownloadsRules.assetLine(a)).font(theme.small()).foregroundStyle(theme.muted)
                                .padding(.leading, theme.spacingLarge)
                                .accessibilityIdentifier(DownloadsRules.assetId(a.id))
                        }
                    }
                }
            }
        }
    }

    private func toggle(_ tag: String) {
        if expanded.contains(tag) { expanded.remove(tag) } else { expanded.insert(tag) }
    }
}

func downloadsColor(_ platform: String, _ theme: Theme) -> Color {
    switch platform {
    case "macos": return theme.accent
    case "windows": return theme.link
    case "linux": return theme.ok
    default: return theme.muted
    }
}

/// Stacked bars by platform, one per bucket. No bar is drawn before tracking began (the rules drop
/// those buckets). Hover (Mac) or tap shows the bucket's date and its split.
struct DownloadsChart: View {
    @Environment(\.theme) var theme
    let bars: [DownloadsRules.Bar]
    var id = DownloadsRules.chartId()
    var greyed = false
    @State private var tip: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Canvas { ctx, size in
                guard !bars.isEmpty else { return }
                let slot = size.width / CGFloat(bars.count)
                let w = max(1, slot * 0.8)
                for (i, b) in bars.enumerated() {
                    var y = size.height
                    let x = slot * CGFloat(i) + (slot - w) / 2
                    for p in DownloadsRules.platforms {
                        let f = fraction(b, p)
                        guard f > 0 else { continue }
                        let h = size.height * CGFloat(f)
                        ctx.fill(Path(CGRect(x: x, y: y - h, width: w, height: h)), with: .color(downloadsColor(p, theme)))
                        y -= h
                    }
                    // A bar with no platform split (a build's Day / Week / Month) fills whole.
                    if y == size.height, b.total > 0 {
                        let h = size.height * CGFloat(b.total)
                        ctx.fill(Path(CGRect(x: x, y: size.height - h, width: w, height: h)), with: .color(theme.accent))
                    }
                }
            }
            .frame(height: theme.cell * 5)
            .background(theme.cpuIdle)
            .clipShape(RoundedRectangle(cornerRadius: theme.radius))
            .overlay(GeometryReader { g in
                Color.clear.contentShape(Rectangle())
                    .onContinuousHover { phase in
                        if case .active(let p) = phase { tip = describe(x: p.x, width: g.size.width) } else { tip = nil }
                    }
                    .gesture(DragGesture(minimumDistance: 0).onEnded { tip = describe(x: $0.location.x, width: g.size.width) })
            })
            .opacity(greyed ? 0.5 : 1)
            .accessibilityIdentifier(id)
            if let tip { Text(tip).font(theme.small()).foregroundStyle(theme.text) }
        }
    }

    private func fraction(_ b: DownloadsRules.Bar, _ p: String) -> Double {
        switch p {
        case "macos": return b.macos
        case "windows": return b.windows
        case "linux": return b.linux
        default: return b.other
        }
    }

    private func describe(x: CGFloat, width: CGFloat) -> String? {
        guard !bars.isEmpty, width > 0 else { return nil }
        let i = min(bars.count - 1, max(0, Int(x / width * CGFloat(bars.count))))
        return bars[i].tip
    }
}
