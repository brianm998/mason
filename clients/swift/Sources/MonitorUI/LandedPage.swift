// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MasonTokens
import MonitorCore
import SwiftUI

/// Pure rules of the Landed page (#2139), kept apart from the views so tests can read them.
enum LandedRules {
    static func cardId(_ id: UInt64) -> String { "landed:card:\(id)" }
    static func columnKey(_ project: String) -> String { "landed:\(project)" }
    static func headingId(_ project: String, _ release: String) -> String { "landed:heading:\(project):\(release)" }
    /// The cards of a column, top to bottom (the daemon's order: newest first).
    static func cardIds(_ c: Mason_V1_LandedColumn) -> [UInt64] { c.groups.flatMap { $0.cards.map(\.id) } }
    /// The card of a landed task: the shared card's content, `done` tone, the landed time in its activity line.
    static func content(_ c: Mason_V1_LandedCard, nowMs: UInt64) -> TaskCardContent {
        var t = TaskCardContent(landed: c)
        t.activity = DeviceList.lastSeenText(c.landedMs, nowMs: nowMs)
        return t
    }
    /// A card fills the padded interior of its project card; with no frame around it, the size's box width.
    static func cardWidth(inner: Double?, size: TaskCardSize, zoom: Double = 1) -> CGFloat {
        if let w = inner, w.isFinite { return CGFloat(max(0, w)) }
        return size.box(zoom: zoom).width
    }
    static func hiddenText(_ n: UInt32) -> String? {
        n == 0 ? nil : "\(n) older landed task\(n == 1 ? "" : "s") not shown"
    }
}

/// One column per project, side by side, each a list of cards under a heading per release.
struct LandedPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var nowMs: UInt64 = UInt64(Date().timeIntervalSince1970 * 1000)
    /// The phone: the projects stack in one column, no sideways scroll.
    var compact = false
    /// False where a parent already scrolls this page (the phone's Landing tab holds two pages in one scroll).
    var scrolls = true

    var body: some View {
        if scrolls {
            RestoringScroll(model: model, ready: model.landed != nil) { content }
        } else {
            content
        }
    }

    private var content: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            HStack {
                Text("Landed").font(theme.title())
                Spacer(minLength: 0)
                TaskCardSizeControls(model: model, view: TaskCardGrid.landedView, idPrefix: "cards:landed", fallback: TaskCardGrid.landedDefault)
            }
            .padding([.horizontal, .top], theme.spacingLarge)
            if let l = model.landed {
                if l.columns.isEmpty {
                    VStack(spacing: theme.spacing) {
                        MascotPicture(id: "landed", points: MasonTokens.sizeMascotEmpty)
                        Text("Nothing has landed yet.").font(theme.body()).foregroundStyle(theme.muted)
                    }
                    .frame(maxWidth: .infinity)
                } else if compact {
                    VStack(alignment: .leading, spacing: theme.spacing) {
                        ForEach(l.columns, id: \.project) { c in
                            LandingCardFrame(model: model, key: LandedRules.columnKey(c.project), compact: true) {
                                LandedColumnView(model: model, column: c, nowMs: nowMs, compact: true)
                            }
                        }
                    }
                    .padding(theme.spacing)
                } else {
                    ScrollView(.horizontal) {
                        HStack(alignment: .top, spacing: theme.spacingLarge) {
                            ForEach(l.columns, id: \.project) { c in
                                LandingCardFrame(model: model, key: LandedRules.columnKey(c.project)) {
                                    LandedColumnView(model: model, column: c, nowMs: nowMs)
                                }
                            }
                        }
                        .padding(theme.spacingLarge)
                    }
                }
            } else {
                ViewLoadingView(model: model, page: .landed).padding(.horizontal, theme.spacingLarge)
            }
        }
        .accessibilityIdentifier("landed:page")
    }
}

struct LandedColumnView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let column: Mason_V1_LandedColumn
    let nowMs: UInt64
    /// The phone: cards take the width the card frame measured.
    var compact = false
    @Environment(\.landingInnerWidth) private var inner

    var body: some View {
        let size = model.taskCardSize(view: TaskCardGrid.landedView, fallback: TaskCardGrid.landedDefault)
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(column.project).font(theme.title())
            ForEach(Array(column.groups.enumerated()), id: \.offset) { _, g in
                if !g.release.isEmpty {
                    Text(g.release).font(theme.body(.semibold)).foregroundStyle(theme.muted)
                        .accessibilityIdentifier(LandedRules.headingId(column.project, g.release))
                }
                ForEach(g.cards, id: \.id) { card in
                    TaskCard(content: LandedRules.content(card, nowMs: nowMs), size: size, width: LandedRules.cardWidth(inner: inner, size: size, zoom: theme.scale),
                             model: model, open: { model.go(.task($0)) })
                        .accessibilityIdentifier(LandedRules.cardId(card.id))
                }
            }
            if let h = LandedRules.hiddenText(column.hidden) {
                Text(h).font(theme.body()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("landed:hidden:\(column.project)")
            }
        }
    }
}
