// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// Settings, first section: where an agent session opens. Kept by this monitor, not the daemon.
struct AgentSessionsSection: View {
    @Environment(\.theme) var theme
    @Environment(\.features) var features
    let model: MonitorModel

    var body: some View {
        if features.agentSessions {
            section("Agent sessions", theme: theme) {
                Picker("Open agent sessions in", selection: Binding(
                    get: { model.sessionTarget }, set: { model.sessionTarget = $0 })) {
                    ForEach(SessionTarget.allCases, id: \.self) { Text($0.title).tag($0) }
                }
                .font(theme.body())
                .accessibilityIdentifier("settings:agent-sessions:target")
            }
        }
    }
}

/// The one line about a session that was asked for, where its button is, with Copy brief when the
/// app was given no prompt.
struct HandoffNoticeLine: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let shows: (HandoffNotice) -> Bool

    var body: some View {
        if let n = model.handoffNotice, shows(n) {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Text(n.text).font(theme.small()).foregroundStyle(theme.muted)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("handoff-notice")
                if n.briefFile != nil {
                    Button("Copy brief") { model.copyBrief() }
                        .font(theme.small())
                        .accessibilityIdentifier("handoff-copy-brief")
                }
            }
        }
    }
}

/// Open again, Done and Continue in MASON, for a handed-off session.
struct HandoffControls: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let session: UInt64
    let origin: SessionOrigin

    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: theme.spacing) { buttons }
            VStack(alignment: .leading, spacing: theme.spacingSmall) { buttons }
        }
        .font(theme.small())
    }

    @ViewBuilder private var buttons: some View {
        if model.canHandOff {
            Button("Open again") { model.openAgain(session, from: origin) }
                .accessibilityIdentifier("handoff-open-again:\(session)")
        }
        Button("Done") { model.endHandoff(session) }
            .disabled(!model.canAct)
            .accessibilityIdentifier("handoff-done:\(session)")
        Button("Continue in MASON") { model.continueInMason(session) }
            .disabled(!model.canAct)
            .accessibilityIdentifier("handoff-continue:\(session)")
    }
}
