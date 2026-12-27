// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The batch page's "Steps" section: what the batch went through, earliest first (#2988).
struct LandingBatchStepsSection: View {
    @Environment(\.theme) private var theme
    let steps: [Mason_V1_BatchStep]
    var nowMs: UInt64 = UInt64(Date().timeIntervalSince1970 * 1000)

    private func color(_ tone: String) -> Color {
        switch tone {
        case "good": return theme.ok
        case "bad": return theme.attention
        case "warn": return theme.slow
        default: return theme.text
        }
    }

    var body: some View {
        let rows = LandingBatchSteps.rows(steps, nowMs: nowMs)
        if !rows.isEmpty {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Text("Steps").font(theme.body(.semibold))
                ForEach(Array(rows.enumerated()), id: \.offset) { i, r in
                    HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
                        Text(r.start).font(theme.small()).foregroundStyle(theme.muted)
                        Text(r.round.map { "\(r.label) · \($0)" } ?? r.label).font(theme.body())
                        Spacer(minLength: 0)
                        Text(r.duration).font(theme.small()).foregroundStyle(theme.muted)
                        Text(r.outcome).font(theme.small()).foregroundStyle(color(r.tone))
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityIdentifier("batch-step:\(i)")
                }
            }
            .accessibilityIdentifier("landing-batch-steps")
        }
    }
}
