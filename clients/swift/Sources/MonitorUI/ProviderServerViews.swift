// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

// The parts of a card that depend on whether the owner can stop its server (task 4780). Like
// `ProviderFiguresView`, each reads the account's live slot itself, so an answer of the live view
// redraws them and not the whole card.

/// Pause or Resume, with a refusal under it.
struct ProviderPauseButton: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let card: ProviderCard
    var alignment: HorizontalAlignment = .trailing
    var help: String?

    var body: some View {
        let pendingLabel = model.pendingLabel(kind: "provider", name: card.name)
        VStack(alignment: alignment, spacing: 2) {
            let button = Button(pendingLabel ?? (card.paused ? "Resume" : "Pause")) {
                if card.paused { model.resumeProvider(card.name) } else { model.pauseProvider(card.name) }
            }.fixedSize().disabled(pendingLabel != nil).accessibilityIdentifier("providers:pause:\(card.name)")
            if let help { button.hint(help) } else { button }
            if let why = model.namedError(kind: "provider", name: card.name) {
                Text(why).font(theme.small()).foregroundStyle(theme.attention).wraps()
                    .accessibilityIdentifier("providers:pause-error:\(card.name)")
            }
        }
    }
}

/// Pause in the card's top-right corner, for an account whose server MASON cannot control.
struct ProviderPauseInHeader: View {
    let model: MonitorModel
    let card: ProviderCard

    var body: some View {
        if model.providerLive.slot(card.name).row?.canControl != true {
            ProviderPauseButton(model: model, card: card)
        }
    }
}

/// The server button next to Pause, on a row of their own so both fit the narrowest card.
struct ProviderServerRow: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let card: ProviderCard
    @State private var asking: ProviderServerControl.Ask?

    var body: some View {
        if let control = ProviderServerControl(model.providerLive.slot(card.name).row, canAct: model.canAct) {
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .top, spacing: theme.spacingSmall) { buttons(control) }
                VStack(alignment: .leading, spacing: theme.spacingSmall) { buttons(control) }
            }
            .alert(asking?.question ?? "", isPresented: Binding(get: { asking != nil }, set: { if !$0 { asking = nil } }),
                   presenting: asking) { ask in
                Button(ask.whenFinished) { model.stopProviderServer(card.name) }.keyboardShortcut(.defaultAction)
                Button(ProviderServerControl.Ask.now) { model.stopProviderServer(card.name, now: true) }
                Button(ProviderServerControl.Ask.cancel, role: .cancel) {}
            }
        }
    }

    @ViewBuilder
    private func buttons(_ control: ProviderServerControl) -> some View {
        let pendingLabel = model.pendingLabel(kind: PendingCommand.serverKind, name: card.name)
        VStack(alignment: .leading, spacing: 2) {
            let button = Button(pendingLabel ?? control.title) { press(control) }
                .fixedSize()
                .disabled(pendingLabel != nil || control.action == nil)
                .accessibilityIdentifier("providers:server:\(card.name)")
                .providersProbe("server:\(card.name)")
            if let help = control.help { button.hint(help) } else { button }
            if let why = model.namedError(kind: PendingCommand.serverKind, name: card.name) {
                Text(why).font(theme.small()).foregroundStyle(theme.attention).wraps()
                    .accessibilityIdentifier("providers:server-error:\(card.name)")
                    .providersProbe("server-error:\(card.name)")
            }
        }
        ProviderPauseButton(model: model, card: card, alignment: .leading, help: ProviderServerControl.pauseHelp)
            .providersProbe("server-pause:\(card.name)")
    }

    private func press(_ control: ProviderServerControl) {
        switch control.action {
        case .stop: if let ask = control.ask { asking = ask } else { model.stopProviderServer(card.name) }
        case .start: model.startProviderServer(card.name)
        case .keepRunning: model.keepProviderServer(card.name)
        case nil: break
        }
    }
}

/// Whether the account takes a session now. A server the owner stopped is not drawn as a fault.
struct ProviderAvailabilityLine: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let card: ProviderCard

    private var color: Color {
        if ProviderServerControl.ownerStopped(model.providerLive.slot(card.name).row) { return theme.text }
        return card.availability == .accepting && !card.paced ? theme.ok : theme.attention
    }

    var body: some View {
        Text(card.availabilityText).font(theme.body()).wraps()
            .foregroundStyle(color)
            .accessibilityIdentifier("providers:availability:\(card.name)")
    }
}
