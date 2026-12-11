// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI

/// What the iOS app hands the shared pages: the Settings screen (it knows the pairing and the
/// push registration, which live outside `MonitorUI`). When set, the connection pill shows and
/// the Settings page is this screen instead of the Mac's.
public struct IOSChrome {
    public let settings: (MonitorModel) -> AnyView
    public init(settings: @escaping (MonitorModel) -> AnyView) { self.settings = settings }
}

private struct IOSChromeKey: EnvironmentKey { static let defaultValue: IOSChrome? = nil }

extension EnvironmentValues {
    public var iosChrome: IOSChrome? {
        get { self[IOSChromeKey.self] }
        set { self[IOSChromeKey.self] = newValue }
    }
}

/// The connection pill: a coloured dot and a word; red shows the hosts tried and Retry.
struct ConnectionPillView: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    @State private var detail = false

    var pill: ConnectionPill {
        .from(connected: model.connected, reconnecting: model.reconnecting, linkStatus: model.linkStatus, attempt: model.linkAttempt)
    }

    var color: Color {
        switch pill {
        case .connected: return .green
        case .reconnecting: return .orange
        case .unreachable: return .red
        }
    }

    var body: some View {
        Button { detail = true } label: {
            HStack(spacing: 4) {
                Circle().fill(color).frame(width: 8, height: 8)
                Text(pill.label).font(theme.small()).lineLimit(1)
            }
            .padding(.horizontal, 8).padding(.vertical, 4)
            .background(color.opacity(0.15), in: Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier("connection-pill")
        .accessibilityLabel("Connection: \(pill.label)")
        .popover(isPresented: $detail) {
            VStack(alignment: .leading, spacing: 8) {
                Text(model.linkStatus ?? pill.label).font(theme.body())
                if pill.isUnreachable, let retry = model.retryLink {
                    Button("Retry") { detail = false; retry() }.buttonStyle(.borderedProminent)
                        .accessibilityIdentifier("pill-retry")
                }
            }
            .padding()
            #if os(iOS)
            .presentationCompactAdaptation(.popover)
            #endif
        }
    }
}

/// The iOS Settings screen: this daemon, notifications, the monitor's own settings, devices
/// (owner only) and About. `notifications` is the app's push section.
public struct IOSSettingsScreen<Notifications: View>: View {
    @Environment(\.theme) var theme
    let model: MonitorModel
    let record: PairedRecord?
    let version: String
    let notifications: Notifications
    let forget: () -> Void

    public init(model: MonitorModel, record: PairedRecord?, version: String = "",
                forget: @escaping () -> Void, @ViewBuilder notifications: () -> Notifications) {
        self.model = model; self.record = record; self.version = version
        self.forget = forget; self.notifications = notifications()
    }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: theme.spacingLarge) {
                Text("Settings").font(theme.title())
                section("This daemon", theme: theme) {
                    if let r = record {
                        row("Name", r.host)
                        row("Role", r.role)
                        row("Fingerprint", String(r.fingerprint.prefix(16)))
                        row("Last good address", r.lastGood ?? "none yet")
                        Button("Forget this daemon", role: .destructive, action: forget)
                            .accessibilityIdentifier("settings:forget")
                    } else {
                        Text("No daemon is paired.").font(theme.body()).foregroundStyle(theme.muted)
                    }
                }
                notifications
                section("Monitor", theme: theme) {
                    Stepper("Text size \(Int((model.textScale * 100).rounded()))%",
                            onIncrement: { model.zoomIn() }, onDecrement: { model.zoomOut() })
                        .font(theme.body())
                        .accessibilityIdentifier("settings:text-scale")
                }
                if model.isOwner {
                    DevicesSection(model: model).accessibilityIdentifier("settings:devices")
                }
                section("About", theme: theme) {
                    row("Version", model.ownVersion)
                    if !version.isEmpty { row("Build", version) }
                    row("Daemon version", model.daemonVersion.isEmpty ? "unknown" : model.daemonVersion)
                }
            }
            .padding(theme.spacingLarge)
        }
        .onAppear { if model.isOwner { model.loadDevices() } }
    }

    private func row(_ k: String, _ v: String) -> some View {
        HStack { Text(k).font(theme.body()).foregroundStyle(theme.muted); Spacer(); Text(v).font(theme.body()) }
    }
}
