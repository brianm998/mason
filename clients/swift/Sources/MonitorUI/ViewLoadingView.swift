// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// The loading and empty-list lines a view draws, for the offscreen tests.
struct ShownStates: PreferenceKey {
    static var defaultValue: [String] = []
    static func reduce(value: inout [String], nextValue: () -> [String]) { value += nextValue() }
}

/// Task #4213: stands where a view will be until masond sends it. Nothing is drawn for the first
/// second, then a spinner; from 10 s the elapsed time too. It does not animate in or out, so the
/// entry animations of what replaces it are untouched.
struct ViewLoadingView: View {
    @Environment(\.theme) private var theme
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let model: MonitorModel
    let page: AwaitedView
    /// The page's own name, where it is not the view's.
    var name: String?
    @State private var ticks = 0

    var body: some View {
        if let state = model.loadState(page) {
            line(state)
                .task {
                    while !Task.isCancelled {
                        try? await Task.sleep(nanoseconds: 1_000_000_000)
                        ticks &+= 1
                    }
                }
        }
    }

    @ViewBuilder private func line(_ state: ViewLoadState) -> some View {
        // Read so that each tick draws again: the model's clock is not observed.
        let _ = ticks
        if state == .hidden {
            Color.clear.frame(width: 0, height: 0)
        } else {
            let text = model.loadingText(page, name: name)
            let slow = model.slowText(page)
            HStack(alignment: .firstTextBaseline, spacing: theme.spacingSmall) {
                if reduceMotion {
                    Image(systemName: "hourglass").foregroundStyle(theme.muted)
                } else {
                    ProgressView().controlSize(.small)
                }
                VStack(alignment: .leading, spacing: theme.spacingSmall) {
                    Text(text)
                    if let slow { Text(slow) }
                }
                .font(theme.body()).foregroundStyle(theme.muted)
                .fixedSize(horizontal: false, vertical: true)
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(slow.map { "\(text) \($0)" } ?? text)
            .accessibilityIdentifier("loading:\(page.rawValue)")
            .preference(key: ShownStates.self, value: ["loading:\(page.rawValue)"])
        }
    }
}
