// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The flaky tests line (#4842): a warning symbol and the daemon's words in the warning colour.
/// A click opens the tests: a popover, or a sheet where the window is compact (the iPhone).
struct FlakyLine: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let project: String
    let line: String
    let tests: [Mason_V1_FlakyTest]
    var oneLine = false
    /// nil: the body font.
    var font: Font? = nil
    @State private var open = false

    var body: some View {
        Button { open = true } label: {
            HStack(alignment: .firstTextBaseline, spacing: theme.spacingSmall) {
                Image(systemName: "exclamationmark.triangle")
                Text(line)
                    .lineLimit(oneLine ? 1 : nil).truncationMode(.tail)
                    .multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .font(font ?? theme.body())
            .foregroundStyle(theme.slow)
        }
        .buttonStyle(.plain)
        .hint(line)
        .popover(isPresented: $open) {
            FlakyTestsPanel(model: model, project: project, tests: tests, close: { open = false })
                .environment(\.theme, theme)
                .presentationCompactAdaptation(.sheet)
        }
    }
}

/// What the line opens: the list, scrolling when it is long.
struct FlakyTestsPanel: View {
    @Environment(\.features) private var features
    let model: MonitorModel
    let project: String
    let tests: [Mason_V1_FlakyTest]
    let close: () -> Void

    var body: some View {
        let list = FlakyTestsList(model: model, project: project, rows: tests.map { FlakyTestRow($0) }, close: close)
        ViewThatFits(in: .vertical) {
            list
            ScrollView { list }
        }
        .frame(minWidth: features.sheetMinimum(420).map { CGFloat($0) }, idealWidth: 420, maxHeight: 520)
        #if os(iOS)
        .frame(maxHeight: .infinity, alignment: .top)
        #endif
    }
}

/// One row per test; no scrolling of its own, so a test can draw it.
struct FlakyTestsList: View {
    @Environment(\.theme) private var theme
    let model: MonitorModel
    let project: String
    let rows: [FlakyTestRow]
    var close: () -> Void = {}

    var body: some View {
        VStack(alignment: .leading, spacing: theme.spacing) {
            HStack(alignment: .firstTextBaseline, spacing: theme.spacing) {
                Text("Flaky tests: \(project)").font(theme.body(.semibold))
                Spacer(minLength: 0)
                Button("Close", action: close).accessibilityIdentifier("flaky-close:\(project)")
            }
            ForEach(rows) { r in
                Divider()
                row(r)
            }
        }
        .padding(theme.spacing)
        .frame(maxWidth: .infinity, alignment: .leading)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("flaky-list:\(project)")
    }

    private func row(_ r: FlakyTestRow) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(r.test).font(theme.body()).textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
            Text(r.suite).font(theme.small()).foregroundStyle(theme.muted)
            Text([r.flakes, r.lastSeen].filter { !$0.isEmpty }.joined(separator: " · ")).font(theme.small())
                .fixedSize(horizontal: false, vertical: true)
            if r.fixTask > 0 {
                Button {
                    close()
                    model.go(.task(r.fixTask))
                } label: {
                    Text(r.fix).font(theme.small(.semibold)).foregroundStyle(theme.accent).underline()
                }
                .buttonStyle(.plain).touchTarget()
                .accessibilityIdentifier("flaky-fix:\(project):\(r.fixTask)")
            } else {
                Text(r.fix).font(theme.small()).foregroundStyle(theme.muted)
            }
            Text(r.cause).font(theme.small())
            if !r.byPerson.isEmpty {
                Text(r.byPerson).font(theme.small()).foregroundStyle(theme.muted)
            }
        }
    }
}
