// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The LLM Providers screen: a header with the spend policy, one card per account in the owner's
/// priority order (drag to reorder), a + to add one, and the tasks waiting at a provider limit.
struct ProvidersPage: View {
    @Environment(\.theme) var theme
    @Bindable var model: MonitorModel
    var compact = false

    var cards: [ProviderCard] { ProviderCards.ordered(model.usage?.providers ?? [], now: model.daemonNow()) }

    var waits: [ProviderWaitRow] {
        ProviderCards.waits((model.sidebar?.sections ?? []).flatMap(\.rows))
    }

    var body: some View {
        RestoringScroll(model: model) {
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                ProvidersHeader(model: model)
                ForEach(waits) { w in ProviderWaitView(model: model, wait: w, canMove: ProviderCards.anyAccepting(cards, except: w.account)) }
                ProviderCardsLayout(model: model, cards: cards, compact: compact)
                if cards.isEmpty { Text("No providers yet. Press + to add one.").font(theme.body()).foregroundStyle(theme.muted) }
                if let n = model.providerNotice { Text(n).font(theme.body()).foregroundStyle(theme.attention) }
                if let n = model.usage?.note { Text(n).font(theme.body()).foregroundStyle(theme.muted) }
                if compact { PhoneSessionStepper(model: model) } else { SessionStepper(model: model) }
            }
            .padding(theme.spacingLarge)
        }
        .onAppear { model.refreshProviders() }
        .sheet(isPresented: Binding(get: { model.addProvider != nil }, set: { if !$0 { model.closeAddProvider() } })) {
            AddProviderSheet(model: model)
        }
    }
}

struct ProvidersHeader: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    private func help(for policy: String) -> String {
        ProviderCards.policyHelp(policy) + "\n\n" + ProviderCards.policyRoutingHelp
    }

    var body: some View {
        HStack {
            Text("LLM Providers").font(theme.title()).accessibilityIdentifier("providers:title")
            Spacer()
            if !model.providerPolicy.isEmpty {
                let other = ProviderCards.otherPolicy(model.providerPolicy)
                Text("Policy: \(ProviderCards.policyName(model.providerPolicy))").font(theme.body())
                    .help(help(for: model.providerPolicy)).accessibilityIdentifier("providers:policy")
                if model.canAct {
                    Button("Switch to \(ProviderCards.policyName(other).lowercased())") {
                        model.setProviderPolicy(other)
                    }.help(help(for: other)).accessibilityIdentifier("providers:policy-switch")
                }
            }
            if !model.providerRouting.isEmpty { ProvidersRoutingControl(model: model) }
            if model.canAct {
                Button { model.openAddProvider() } label: { Image(systemName: "plus") }
                    .accessibilityLabel("Add provider").accessibilityIdentifier("providers:add")
            }
        }
    }
}

/// "Routing: <mode>" and, for owners who can act, a picker of the four modes; hover shows the help.
struct ProvidersRoutingControl: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        HStack(spacing: theme.spacingSmall) {
            Text("Routing: \(ProviderCards.routingName(model.providerRouting))").font(theme.body())
                .help(ProviderCards.routingHelp(model.providerRouting)).accessibilityIdentifier("providers:routing")
            if model.canAct {
                Picker("Routing", selection: Binding(get: { model.providerRouting }, set: { model.setProviderRouting($0) })) {
                    ForEach(ProviderCards.routingModes, id: \.id) { m in Text(m.name).tag(m.id) }
                }
                .labelsHidden().fixedSize()
                .help(ProviderCards.routingHelp(model.providerRouting)).accessibilityIdentifier("providers:routing-picker")
            }
        }
    }
}

/// A task waiting at a provider limit: the wait, and a button to end it on another account.
struct ProviderWaitView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let wait: ProviderWaitRow
    let canMove: Bool

    var body: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                TaskLink(title: "#\(wait.task) \(wait.title)", font: theme.body()) { model.go(.task(wait.task)) }
                Text(wait.text).font(theme.small()).foregroundStyle(theme.attention)
            }
            Spacer()
            if canMove && model.canAct {
                Button("Move to another provider") { model.moveToAnotherProvider(task: wait.task) }
                    .accessibilityIdentifier("providers:move:\(wait.task)")
            }
        }
        .accessibilityElement(children: .contain)
    }
}

/// The cards: fixed-width in a row, highest priority first, wrapping when the window is narrow;
/// a vertical list on the phone. Dragging a card shows what dropping it here would do.
struct ProviderCardsLayout: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let cards: [ProviderCard]
    var compact = false
    @State private var dragging: String?
    @State private var hover: String?

    private var names: [String] { cards.map(\.name) }

    private func dragText(for name: String) -> String? {
        guard hover == name, let d = dragging, let from = names.firstIndex(of: d), let to = names.firstIndex(of: name) else { return nil }
        return ProviderCards.dragLabel(from: from, to: to)
    }

    @ViewBuilder
    private func cell(_ i: Int, _ c: ProviderCard) -> some View {
        ProviderCardView(
            model: model, card: c, rank: ProviderCards.rankLabel(i, routing: model.providerRouting),
            status: (model.usage?.providers ?? []).first { $0.name == c.name },
            names: names, dragStatus: dragText(for: c.name))
            .onDrag {
                dragging = c.name
                return NSItemProvider(object: c.name as NSString)
            }
            .onDrop(of: [.text], delegate: ProviderDrop(
                model: model, target: c.name, names: names, dragging: $dragging, hover: $hover))
    }

    var body: some View {
        if compact {
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                ForEach(Array(cards.enumerated()), id: \.element.id) { i, c in cell(i, c) }
            }
        } else {
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 320, maximum: 320), spacing: theme.spacingLarge, alignment: .top)],
                      alignment: .leading, spacing: theme.spacingLarge) {
                ForEach(Array(cards.enumerated()), id: \.element.id) { i, c in cell(i, c) }
            }
        }
    }
}

struct ProviderDrop: DropDelegate {
    let model: MonitorModel
    let target: String
    let names: [String]
    @Binding var dragging: String?
    @Binding var hover: String?

    func dropEntered(info: DropInfo) { hover = target }
    func dropExited(info: DropInfo) { if hover == target { hover = nil } }
    func dropUpdated(info: DropInfo) -> DropProposal? { DropProposal(operation: .move) }
    func validateDrop(info: DropInfo) -> Bool { model.canAct && dragging != nil }

    func performDrop(info: DropInfo) -> Bool {
        defer { dragging = nil; hover = nil }
        guard model.canAct, let d = dragging, let from = names.firstIndex(of: d), let to = names.firstIndex(of: target) else { return false }
        let next = ProviderCards.move(names, from: from, to: to)
        if next != names { model.orderProviders(next) }
        return true
    }
}

extension ProviderLevels {
    func color(_ theme: Theme) -> Color {
        switch tone {
        case .ok: return theme.ok
        case .caution: return theme.accent
        case .error: return theme.attention
        case .neutral: return theme.muted
        }
    }
}

/// One account's card: a colour band and symbol from its level, its rank, its usage, its tasks.
struct ProviderCardView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let card: ProviderCard
    var rank = ""
    var status: Mason_V1_ProviderStatus?
    var names: [String] = []
    /// "Top priority" / "Increase priority" / "Reduce priority" while a card is dragged over this one.
    var dragStatus: String?

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            if let d = dragStatus {
                Text(d).font(theme.small(.semibold)).foregroundStyle(theme.accent)
                    .accessibilityIdentifier("providers:drag-status:\(card.name)")
            }
            if !rank.isEmpty {
                Text(rank).font(theme.small()).foregroundStyle(theme.muted)
                    .accessibilityIdentifier("providers:rank:\(card.name)")
            }
            HStack {
                Image(systemName: card.level.symbol).foregroundStyle(card.level.color(theme))
                    .accessibilityLabel(card.levelText)
                Text(card.label).font(theme.body(.semibold))
                if card.costsExtra {
                    Text("costing extra").font(theme.small()).foregroundStyle(theme.attention)
                        .accessibilityIdentifier("providers:extra:\(card.name)")
                }
                Spacer()
                if model.canAct {
                    Button(card.paused ? "Resume" : "Pause") {
                        if card.paused { model.resumeProvider(card.name) } else { model.pauseProvider(card.name) }
                    }.accessibilityIdentifier("providers:pause:\(card.name)")
                }
            }
            Text(card.availabilityText).font(theme.body())
                .foregroundStyle(card.availability == .accepting ? theme.ok : theme.attention)
                .accessibilityIdentifier("providers:availability:\(card.name)")
            ProviderUsageView(name: card.name, usage: card.usage)
            Text("\(card.adapterModel) · \(card.priceCategory)").font(theme.small())
            Text(card.tierSpeed).font(theme.small()).foregroundStyle(theme.muted)
            if !card.measured.isEmpty {
                Text("measured: \(card.measured)").font(theme.small()).foregroundStyle(theme.muted)
            }
            Text(card.sessions).font(theme.small()).foregroundStyle(theme.muted)
            // Task 2180: the tasks on this account now.
            ForEach(card.serving) { s in
                TaskLink(title: s.text, font: theme.small()) { model.go(.task(s.task)) }
                    .opacity(s.waiting ? 0.55 : 1)
                    .accessibilityIdentifier("providers:serving:\(card.name):\(s.task)")
            }
        }
        .padding(theme.spacing)
        .frame(maxWidth: .infinity, alignment: .topLeading)
        .background(theme.surface)
        .overlay(alignment: .top) { Rectangle().fill(card.level.color(theme)).frame(height: 4) }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("provider-card:\(card.name)")
    }
}

/// The usage lines of a card, always shown.
struct ProviderUsageView: View {
    @Environment(\.theme) var theme
    let name: String
    let usage: ProviderUsage

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            ForEach(usage.windows) { w in
                VStack(alignment: .leading, spacing: 2) {
                    Text("\(w.label): \(w.text)").font(theme.small())
                    if let p = w.percent {
                        ProgressView(value: p / 100).tint(w.blocked ? theme.attention : nil)
                    }
                    if !w.reset.isEmpty { Text(w.reset).font(theme.small()).foregroundStyle(theme.muted) }
                    if !w.runsOut.isEmpty { Text(w.runsOut).font(theme.small()).foregroundStyle(theme.attention) }
                }
                .accessibilityElement(children: .combine)
                .accessibilityIdentifier("usage-window:\(name):\(w.id)")
            }
            if !usage.credit.isEmpty { Text(usage.credit).font(theme.small()) }
            if !usage.budget.isEmpty { Text(usage.budget).font(theme.small()) }
            if !usage.tokensWindow.isEmpty { Text(usage.tokensWindow).font(theme.small()) }
            if !usage.tokensWeek.isEmpty { Text(usage.tokensWeek).font(theme.small()) }
            Text(usage.age).font(theme.small()).foregroundStyle(theme.muted)
        }
    }
}

/// The + dialog.
struct AddProviderSheet: View {
    @Environment(\.theme) var theme
    @Bindable var model: MonitorModel

    var body: some View {
        if let f = model.addProvider { AddProviderContent(model: model, form: f) }
    }
}

struct AddProviderContent: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let form: AddProviderForm

    private func bind(_ kp: WritableKeyPath<AddProviderForm, String>) -> Binding<String> {
        Binding(get: { form[keyPath: kp] }, set: { model.addProvider?[keyPath: kp] = $0 })
    }

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text("Add provider").font(theme.title())
            Picker("Adapter", selection: Binding(get: { form.adapter }, set: { model.addProvider?.choose(adapter: $0) })) {
                Text("Choose…").tag("")
                ForEach(form.adapters, id: \.name) { Text($0.name).tag($0.name) }
            }.accessibilityIdentifier("add-provider:adapter")
            if let a = form.chosen {
                Text("Install: \(a.install)").font(theme.small()).textSelection(.enabled)
                Text("Log in: \(a.login)").font(theme.small()).textSelection(.enabled)
                if !a.loginNote.isEmpty { Text(a.loginNote).font(theme.small()).foregroundStyle(theme.muted) }
                TextField("Name", text: bind(\.name))
                Picker("Billing", selection: bind(\.billing)) {
                    ForEach(form.billingChoices, id: \.self) { Text($0).tag($0) }
                }
                TextField("Model (optional)", text: bind(\.model))
                TextField("Env file with keys (optional)", text: bind(\.envFile))
                if form.billing == "api" { TextField("Monthly budget, USD", text: bind(\.monthlyBudget)) }
                if form.billing == "credits" { TextField("Monthly credit, USD", text: bind(\.monthlyCredit)) }
            }
            if let r = form.refusal { Text(r).foregroundStyle(theme.attention).accessibilityIdentifier("add-provider:refusal") }
            if let t = form.test {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Test: \(t.state)").font(theme.body(.semibold)).accessibilityIdentifier("add-provider:test-state")
                    ForEach(Array(t.lines.suffix(12).enumerated()), id: \.offset) { _, l in Text(l).font(theme.small()) }
                }
                if t.running {
                    TimelineView(.periodic(from: .now, by: 2)) { _ in Color.clear.frame(height: 0).onAppear { model.pollProviderTest() } }
                }
            }
            HStack {
                Button("Cancel") { model.closeAddProvider() }
                Spacer()
                Button("Test") { model.submitAddProvider(thenTest: true) }.disabled(!form.canSubmit)
                    .accessibilityIdentifier("add-provider:test")
                Button("Save") { if form.added { model.closeAddProvider() } else { model.submitAddProvider(thenTest: false) } }
                    .disabled(!form.canSubmit && !form.added).accessibilityIdentifier("add-provider:save")
            }
            Text("Test adds the account first, then runs a short smoke test on it.").font(theme.small()).foregroundStyle(theme.muted)
        }
        .padding(theme.spacingLarge)
        .frame(minWidth: 420)
    }
}
