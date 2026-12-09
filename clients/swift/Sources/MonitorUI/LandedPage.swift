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
    static func hiddenText(_ n: UInt32) -> String? {
        n == 0 ? nil : "\(n) older landed task\(n == 1 ? "" : "s") not shown"
    }
}

/// One column per project, side by side, each a list of cards under a heading per release.
struct LandedPage: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var nowMs: UInt64 = UInt64(Date().timeIntervalSince1970 * 1000)

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Landed").font(theme.title()).padding([.horizontal, .top], theme.spacingLarge)
            if let l = model.landed {
                if l.columns.isEmpty {
                    VStack(spacing: theme.spacing) {
                        MascotPicture(id: "landed", points: MasonTokens.sizeMascotEmpty)
                        Text("Nothing has landed yet.").font(theme.body()).foregroundStyle(theme.muted)
                    }
                    .frame(maxWidth: .infinity)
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

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(column.project).font(theme.title())
            ForEach(Array(column.groups.enumerated()), id: \.offset) { _, g in
                if !g.release.isEmpty {
                    Text(g.release).font(theme.body(.semibold)).foregroundStyle(theme.muted)
                        .accessibilityIdentifier(LandedRules.headingId(column.project, g.release))
                }
                ForEach(g.cards, id: \.id) { card in
                    Button { model.go(.task(card.id)) } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            HStack {
                                Text(card.key).font(theme.body(.semibold))
                                Spacer(minLength: 0)
                                if !card.priority.isEmpty {
                                    Text(card.priority).font(theme.body()).foregroundStyle(theme.muted)
                                }
                            }
                            Text(card.title).font(theme.body()).lineLimit(1)
                            Text(DeviceList.lastSeenText(card.landedMs, nowMs: nowMs))
                                .font(theme.body()).foregroundStyle(theme.muted)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain).touchTarget()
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
