// SPDX-License-Identifier: GPL-3.0-or-later

import MasonMascot
import MonitorCore
import SwiftUI

/// The phone's one compact notification bar: the single row's title on one line, or the count.
/// Tapping it opens the full list. Draws nothing without notifications.
struct PhoneNotificationBar: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var windowHeight: CGFloat = 800
    @State private var open = false

    var body: some View {
        let summary = model.phoneNotificationSummary()
        return Group {
            if summary.isEmpty {
                Color.clear.frame(height: 0)
            } else {
                Button { open = true } label: {
                    HStack(spacing: theme.spacing) {
                        icon(summary)
                        Text(summary.label).font(theme.body(.medium))
                            .lineLimit(1).truncationMode(.tail)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .accessibilityIdentifier("phone-notification-bar-text")
                        Image(systemName: "chevron.right").foregroundStyle(theme.muted)
                    }
                    .padding(.horizontal, theme.spacingLarge).padding(.vertical, theme.spacing)
                    .frame(maxWidth: .infinity, minHeight: 44)
                    .background(theme.slow.opacity(0.18))
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityLabel(summary.title ?? summary.label)
                .accessibilityIdentifier("phone-notification-bar")
                .transition(.banner)
            }
        }
        .clipped()
        .sessionSheets(model: model)
        .pairSheet(model: model)
        .daemonUpdateAlert(model: model)
        .sheet(isPresented: Binding(get: { open && !summary.isEmpty }, set: { open = $0 })) {
            PhoneNotificationList(model: model, windowHeight: windowHeight, close: { open = false })
        }
    }

    @ViewBuilder private func icon(_ summary: MonitorModel.PhoneNotificationSummary) -> some View {
        if summary.count == 1, let row = model.notificationRows().first,
           let id = row.daemonKind.flatMap({ BannerIcons.id(forDaemonKind: $0) }) ?? row.icon, let img = Mascot.bannerIcon(id) {
            img.resizable().interpolation(.high)
                .frame(width: theme.mascotBannerIcon, height: theme.mascotBannerIcon)
                .accessibilityHidden(true)
        } else {
            Image(systemName: "bell.fill").accessibilityHidden(true)
        }
    }
}

/// Every notification, with each row's actions, as a full-height sheet.
struct PhoneNotificationList: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    var windowHeight: CGFloat = 800
    let close: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text("Notifications").font(theme.title())
                Spacer()
                Button("Done") { close() }.accessibilityIdentifier("phone-notification-done")
            }
            .padding(theme.spacingLarge)
            ScrollView(.vertical) {
                BannersView(model: model, windowHeight: windowHeight, fullList: true)
            }
            .accessibilityIdentifier("phone-notification-list")
            Spacer(minLength: 0)
        }
        .onChange(of: model.notificationRows().isEmpty) { _, empty in
            if empty { close() }
        }
    }
}
