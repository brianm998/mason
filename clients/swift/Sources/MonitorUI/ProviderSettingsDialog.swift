// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// Presents the Provider settings dialog: a sheet on the Mac, a full-screen sheet on the phone.
struct ProviderSettingsPresentation: ViewModifier {
    @Bindable var model: MonitorModel
    var compact: Bool

    private var isOpen: Binding<Bool> {
        Binding(get: { model.providerSettingsOpen }, set: { if !$0 { model.closeProviderSettings() } })
    }

    @ViewBuilder
    func body(content: Content) -> some View {
        #if os(iOS)
        if compact {
            content.fullScreenCover(isPresented: isOpen) { ProviderSettingsDialog(model: model, compact: true) }
        } else {
            content.sheet(isPresented: isOpen) { ProviderSettingsDialog(model: model, compact: false) }
        }
        #else
        content.sheet(isPresented: isOpen) { ProviderSettingsDialog(model: model, compact: compact) }
        #endif
    }
}

/// The dialog: one tab per account in priority order; each has the name, pause and sessions, and
/// the models MASON uses.
struct ProviderSettingsDialog: View {
    @Environment(\.theme) var theme
    @Bindable var model: MonitorModel
    var compact = false

    private var cards: [ProviderCard] { ProviderCards.ordered(model.usage?.providers ?? [], now: model.daemonNow()) }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            HStack {
                Text("Provider settings").font(theme.title()).accessibilityIdentifier("provider-settings:title")
                Spacer()
                Button("Done") { model.closeProviderSettings() }.accessibilityIdentifier("provider-settings:done")
            }
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: theme.spacingSmall) {
                    ForEach(cards) { c in
                        let on = c.name == model.providerSettingsAccount
                        Button { model.providerSettingsAccount = c.name } label: {
                            Text(c.label).font(theme.body(on ? .semibold : .regular)).padding(.horizontal, 10).padding(.vertical, 4)
                                .background(on ? theme.accent.opacity(0.2) : theme.surface)
                        }
                        .buttonStyle(.plain).accessibilityIdentifier("provider-settings:tab:\(c.name)")
                    }
                }
            }
            ScrollView {
                if let c = cards.first(where: { $0.name == model.providerSettingsAccount }) ?? cards.first {
                    ProviderSettingsAccount(model: model, card: c, compact: compact)
                } else {
                    Text("No providers yet.").font(theme.body()).foregroundStyle(theme.muted)
                }
            }
        }
        .padding(theme.spacingLarge)
        #if os(macOS)
        .frame(minWidth: 640, minHeight: 520)
        #endif
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .background(theme.background)
    }
}

/// One account's tab.
struct ProviderSettingsAccount: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let card: ProviderCard
    var compact = false
    @State private var name = ""
    @State private var seeded = ""

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            HStack {
                Text("Name").font(theme.body(.semibold))
                TextField("Name", text: $name).textFieldStyle(.roundedBorder).accessibilityIdentifier("provider-settings:name")
                    .onSubmit(saveName)
                let pend = model.pendingLabel(kind: "provider-label", name: card.name)
                Button(pend ?? "Save") { saveName() }.disabled(pend != nil || name == card.label)
                    .accessibilityIdentifier("provider-settings:name-save")
            }
            if let why = model.namedError(kind: "provider-label", name: card.name) {
                Text(why).font(theme.small()).foregroundStyle(theme.attention).wraps()
            }
            HStack(spacing: theme.spacing) {
                let pend = model.pendingLabel(kind: "provider", name: card.name)
                Button(pend ?? (card.paused ? "Resume" : "Pause")) {
                    if card.paused { model.resumeProvider(card.name) } else { model.pauseProvider(card.name) }
                }.disabled(pend != nil).accessibilityIdentifier("provider-settings:pause")
                Text(card.sessions).font(theme.small()).foregroundStyle(theme.muted).wraps()
                NumberEntry(value: Int(model.usage?.providers.first { $0.name == card.name }?.sessionsLimit ?? 0), range: 0...1000,
                            id: "provider-settings:sessions", decreaseID: "provider-settings:sessions:decrease",
                            increaseID: "provider-settings:sessions:increase", enabled: model.canAct) {
                    model.setProviderSessionLimit(card.name, UInt32($0))
                }
            }
            .buttonStyle(.bordered)
            if let why = model.namedError(kind: "provider", name: card.name) {
                Text(why).font(theme.small()).foregroundStyle(theme.attention).wraps()
            }
            Divider()
            Text("Models MASON uses").font(theme.body(.semibold))
            if let v = model.providerModels[card.name] {
                ProviderModelsList(model: model, view: v, compact: compact)
            } else {
                Text("Loading…").font(theme.small()).foregroundStyle(theme.muted)
            }
        }
        .onAppear { seed() }
        .onChange(of: card.label) { _, _ in seed() }
        .onChange(of: card.name) { _, _ in seed(force: true) }
    }

    private func seed(force: Bool = false) {
        if force || seeded != card.label { name = card.label; seeded = card.label }
    }

    private func saveName() {
        model.setProviderLabel(card.name, name.trimmingCharacters(in: .whitespaces))
    }
}

/// The mapping list: groups deep, light, strong, diagnose, repeat diagnose.
struct ProviderModelsList: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let view: Mason_V1_ProviderModelsView
    var compact = false

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            if view.shared && !view.sharedText.isEmpty {
                Text(view.sharedText).font(theme.small()).foregroundStyle(theme.muted).wraps()
                    .accessibilityIdentifier("provider-settings:shared")
            } else {
                Text("The mapping belongs to the \(view.adapter) adapter.").font(theme.small()).foregroundStyle(theme.muted).wraps()
            }
            if let n = model.providerModelNote {
                Text(n).font(theme.small()).foregroundStyle(theme.attention).wraps()
                    .accessibilityIdentifier("provider-settings:note")
            }
            ForEach(ProviderSettings.groups(view.rows)) { g in
                VStack(alignment: .leading, spacing: theme.spacingSmall) {
                    Text(g.heading).font(theme.body(.semibold)).padding(.top, theme.spacingSmall)
                    ForEach(g.rows, id: \.cellKey) { r in
                        ProviderModelRow(model: model, view: view, row: r, compact: compact)
                    }
                }
            }
        }
    }
}

extension Mason_V1_ProviderModelRow {
    fileprivate var cellKey: String { tier + "/" + level }
}

/// One tier-level: its name and a ? on the left, an arrow, a ? and the model dropdown on the right.
struct ProviderModelRow: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let view: Mason_V1_ProviderModelsView
    let row: Mason_V1_ProviderModelRow
    var compact = false
    @State private var tierHelp = false
    @State private var modelHelp = false

    private var cell: String { MonitorModel.tierCellName(adapter: view.adapter, tier: row.tier, level: row.level) }

    private func help(_ shown: Binding<Bool>, _ lines: [String], id: String) -> some View {
        Button { shown.wrappedValue = true } label: { Image(systemName: "questionmark.circle") }
            .buttonStyle(.plain).foregroundStyle(theme.muted).accessibilityLabel("About \(id)")
            .accessibilityIdentifier("provider-settings:help:\(id):\(row.cellKey)")
            .popover(isPresented: shown) {
                VStack(alignment: .leading, spacing: theme.spacingSmall) {
                    ForEach(Array(lines.enumerated()), id: \.offset) { _, l in Text(l).font(theme.small()).wraps() }
                }
                .padding(theme.spacing).frame(minWidth: 240, maxWidth: 360, alignment: .leading)
            }
    }

    private var dropdown: some View {
        let choices = ProviderSettings.choices(view, for: row)
        let sel = ProviderSettings.selected(choices, row: row)
        let pend = model.pendingLabel(kind: "tier-model", name: cell)
        return Menu {
            ForEach(choices) { c in
                Button {
                    model.setTierModel(adapter: view.adapter, tier: row.tier, level: row.level, model: c.model)
                } label: {
                    if c.id == sel?.id { Label(c.title, systemImage: "checkmark") } else { Text(c.title) }
                }
            }
        } label: {
            Text(pend ?? sel?.title ?? (row.model.isEmpty ? "CLI default" : row.model)).lineLimit(1)
        }
        .disabled(pend != nil || !model.canAct).fixedSize()
        .accessibilityIdentifier("provider-settings:model:\(row.cellKey)")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            HStack(alignment: .center, spacing: theme.spacingSmall) {
                HStack(spacing: theme.spacingSmall) {
                    Spacer(minLength: 0)
                    Text(ProviderSettings.rowTitle(row)).font(theme.body()).multilineTextAlignment(.trailing)
                    help($tierHelp, ProviderSettings.tierLines(row), id: "tier")
                }
                .frame(maxWidth: .infinity)
                Image(systemName: "arrow.right").foregroundStyle(theme.muted)
                HStack(spacing: theme.spacingSmall) {
                    help($modelHelp, ProviderSettings.modelLines(view, model: row.model), id: "model")
                    dropdown
                    if let e = ProviderSettings.effortText(row) {
                        Text(e).font(theme.small()).foregroundStyle(theme.muted).lineLimit(1)
                            .accessibilityIdentifier("provider-settings:effort:\(row.cellKey)")
                    }
                    Spacer(minLength: 0)
                }
                .frame(maxWidth: .infinity)
            }
            ForEach(row.overrides, id: \.project) { o in
                HStack {
                    Spacer(minLength: 0)
                    TaskLink(title: ProviderSettings.overrideText(o), font: theme.small()) { model.openProjectSettings(o.project) }
                        .fixedSize()
                        .accessibilityIdentifier("provider-settings:override:\(row.cellKey):\(o.project)")
                }
            }
            if let why = model.namedError(kind: "tier-model", name: cell) {
                Text(why).font(theme.small()).foregroundStyle(theme.attention).wraps()
            }
        }
        .opacity(row.idle ? 0.5 : 1)
    }
}
