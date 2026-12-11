// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI

/// The phone's chat entry (#2316): the open owner sessions (tap opens the chat sheet) and the
/// ended ones with Reopen. There is no terminal action on the phone.
struct PhoneChatsScreen: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        ScrollView { PhoneChatsContent(model: model) }
            .navigationTitle("Chats")
            .onAppear { model.loadSessionHistory() }
            .accessibilityIdentifier("phone-chats-screen")
    }
}

/// The screen's rows, without the scroll view (so offscreen renders draw them).
struct PhoneChatsContent: View {
    @Environment(\.theme) var theme
    let model: MonitorModel

    var body: some View {
        let active = model.header?.activeSessions ?? []
        VStack(alignment: .leading, spacing: theme.spacing) {
            Text(ActiveSessions.title(active) ?? "No active sessions").font(theme.small(.semibold)).foregroundStyle(theme.muted)
                .accessibilityIdentifier("active-sessions-title")
            ForEach(active, id: \.id) { s in
                Button { model.openOwnerSession(s.id) } label: {
                    HStack(spacing: theme.spacing) {
                        Text(s.label).font(theme.body()).lineLimit(2)
                        Spacer(minLength: 0)
                        let marker = ActiveSessions.marker(s)
                        if !marker.isEmpty {
                            Text(marker).font(theme.small()).foregroundStyle(s.working ? theme.accent : theme.attention)
                        }
                    }
                    .padding(.vertical, theme.spacing / 2)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityIdentifier("active-session:\(s.id)")
            }
            Divider()
            Text("Ended sessions").font(theme.small(.semibold)).foregroundStyle(theme.muted)
            if let ended = model.sessionHistory {
                if ended.isEmpty { Text("No ended sessions.").font(theme.small()).foregroundStyle(theme.muted) }
                ForEach(ended) { e in
                    HStack {
                        Text(e.label).font(theme.body()).lineLimit(2)
                        Spacer(minLength: 0)
                        Button("Reopen") { model.reopenOwnerSession(e.id) }
                            .accessibilityIdentifier("session-reopen:\(e.id)")
                    }
                }
            } else {
                Text("Loading…").font(theme.small()).foregroundStyle(theme.muted)
            }
            if let e = model.chatOpenError { Text(e).font(theme.small()).foregroundStyle(theme.attention) }
        }
        .padding(theme.spacingLarge)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
