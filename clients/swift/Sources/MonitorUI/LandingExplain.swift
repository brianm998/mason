// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The batch page's "Red tests" section (#2772): one row per red test, with its verdict chips,
/// suspects, outcome and, on disclosure, the first failure line. Nothing is drawn without rows.
struct LandingRedTestsSection: View {
    @Environment(\.theme) private var theme
    let tests: [Mason_V1_RedTest]
    /// Opens the split run (zero-based index) that reproduced a test; nil draws plain text.
    var openSplit: ((Int) -> Void)?

    var body: some View {
        if !tests.isEmpty {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Text("Red tests").font(theme.body(.semibold))
                ForEach(Array(LandingExplain.ordered(tests).enumerated()), id: \.offset) { _, t in row(t) }
            }
            .accessibilityIdentifier("landing-red-tests")
        }
    }

    private func color(_ tone: String) -> Color {
        tone == "bad" ? theme.attention : tone == "warn" ? theme.slow : tone == "good" ? theme.ok : theme.muted
    }

    @ViewBuilder private func row(_ t: Mason_V1_RedTest) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(LandingExplain.title(t)).font(theme.body())
            HStack(spacing: theme.spacingSmall) {
                ForEach(LandingExplain.chips(t), id: \.text) { c in
                    Text(c.text).font(theme.small()).foregroundStyle(color(c.tone))
                }
                let o = LandingExplain.outcome(t)
                if !o.isEmpty {
                    Text(o).font(theme.small(LandingExplain.isWarning(t) ? .semibold : .regular))
                        .foregroundStyle(LandingExplain.isWarning(t) ? theme.slow : theme.muted)
                }
            }
            let s = LandingExplain.suspects(t)
            if !s.isEmpty { Text("Suspects: \(s)").font(theme.small()).foregroundStyle(theme.muted) }
            ForEach(LandingExplain.reproducers(t), id: \.index) { r in
                if let openSplit { TaskLink(title: r.text, font: theme.small()) { openSplit(r.index) } }
                else { Text(r.text).font(theme.small()).foregroundStyle(theme.muted) }
            }
            if !t.firstFailureLine.isEmpty {
                DisclosureGroup("First failure") {
                    Text(t.firstFailureLine).font(theme.small()).textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .font(theme.small())
            }
        }
        .accessibilityIdentifier("red-test:\(t.name)")
    }
}

/// Per suite run: scope, placement and a thin bar of wait against run time.
struct LandingSuiteRunsSection: View {
    @Environment(\.theme) private var theme
    let runs: [Mason_V1_BatchSuiteRun]

    var body: some View {
        if !runs.isEmpty {
            VStack(alignment: .leading, spacing: theme.spacingSmall) {
                Text("Suite runs").font(theme.body(.semibold))
                ForEach(Array(runs.enumerated()), id: \.offset) { _, r in run(r) }
            }
            .accessibilityIdentifier("landing-suite-runs")
        }
    }

    @ViewBuilder private func run(_ r: Mason_V1_BatchSuiteRun) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(LandingExplain.suiteHead(r)).font(theme.body())
                .foregroundStyle(LandingExplain.isWarning(r) ? theme.slow : theme.text)
            let s = LandingExplain.scope(r)
            if !s.isEmpty { Text(s).font(theme.small()).foregroundStyle(theme.muted) }
            let p = LandingExplain.placement(r)
            if !p.isEmpty { Text(p).font(theme.small()).foregroundStyle(theme.muted) }
            let shares = LandingExplain.barShares(r)
            if shares.wait + shares.run > 0 {
                GeometryReader { g in
                    HStack(spacing: 0) {
                        Rectangle().fill(theme.muted.opacity(0.5)).frame(width: g.size.width * shares.wait)
                        Rectangle().fill(theme.ok).frame(width: g.size.width * shares.run)
                    }
                }
                .frame(height: 4)
                Text(LandingExplain.barText(r)).font(theme.small()).foregroundStyle(theme.muted)
            }
        }
    }
}
