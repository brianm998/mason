// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The Providers screen: a header with the spend policy, one card per account in the owner's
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
                ForEach(cards) { c in
                    ProviderCardView(
                        model: model, card: c,
                        status: (model.usage?.providers ?? []).first { $0.name == c.name },
                        names: cards.map(\.name))
                }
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

    var body: some View {
        HStack {
            Text("Providers").font(theme.title())
            Spacer()
            if !model.providerPolicy.isEmpty {
                Text("Policy: \(model.providerPolicy)").font(theme.body()).accessibilityIdentifier("providers:policy")
                if model.canAct {
                    Button("Switch to \(ProviderCards.otherPolicy(model.providerPolicy))") {
                        model.setProviderPolicy(ProviderCards.otherPolicy(model.providerPolicy))
                    }.accessibilityIdentifier("providers:policy-switch")
                }
            }
            if model.canAct {
                Button { model.openAddProvider() } label: { Image(systemName: "plus") }
                    .accessibilityLabel("Add provider").accessibilityIdentifier("providers:add")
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

/// One account's card.
struct ProviderCardView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let card: ProviderCard
    var status: Mason_V1_ProviderStatus?
    var names: [String] = []
    @State private var expanded = false

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacingSmall) {
            HStack {
                Image(systemName: "line.3.horizontal").foregroundStyle(theme.muted)
                Text(card.name).font(theme.body(.semibold))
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
            Text("\(card.adapterModel) · \(card.priceCategory)").font(theme.body())
            Text(card.tierSpeed).font(theme.small()).foregroundStyle(theme.muted)
            if !card.measured.isEmpty {
                Text("measured: \(card.measured)").font(theme.small()).foregroundStyle(theme.muted)
            }
            Text(card.availabilityText).font(theme.body())
                .foregroundStyle(card.availability == .accepting ? theme.ok : theme.attention)
                .accessibilityIdentifier("providers:availability:\(card.name)")
            Text(card.sessions).font(theme.small()).foregroundStyle(theme.muted)
            // Task 2180: the tasks on this account now, outside the disclosure so they show unexpanded.
            ForEach(card.serving) { s in
                TaskLink(title: s.text, font: theme.small()) { model.go(.task(s.task)) }
                    .opacity(s.waiting ? 0.55 : 1)
                    .accessibilityIdentifier("providers:serving:\(card.name):\(s.task)")
            }
            if let s = status {
                DisclosureGroup("Usage details", isExpanded: $expanded) { UsageAccount(p: s) }
            }
        }
        .padding(theme.spacing)
        .background(theme.surface)
        .draggable(card.name)
        .dropDestination(for: String.self) { items, _ in
            guard model.canAct, let from = items.first.flatMap({ names.firstIndex(of: $0) }),
                  let to = names.firstIndex(of: card.name) else { return false }
            let next = ProviderCards.move(names, from: from, to: to)
            if next != names { model.orderProviders(next) }
            return true
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("provider-card:\(card.name)")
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
