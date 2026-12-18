// SPDX-License-Identifier: GPL-3.0-or-later

#if os(macOS)
import AppKit
import MonitorCore
import SwiftUI

/// The New Project scene's content. The scene can be built before any main window has a model
/// (the system restores the window at launch), so this never leaves it empty: a short "Connecting…"
/// until `pin` has a model, then the wizard. It also takes up the New Project session the daemon
/// still has open after a restart of the monitor, so the wizard comes back to where it was.
public struct NewProjectHost: View {
    /// Shown until a window's model exists.
    public static let connecting = "Connecting…"
    let pin: NewProjectModelPin

    public init(pin: NewProjectModelPin) { self.pin = pin }

    public var body: some View {
        content.background(NotRestorable())
    }

    @ViewBuilder private var content: some View {
        if let model = pin.model {
            NewProjectResuming(model: model, restartModel: pin.primaryModel)
        } else {
            VStack(spacing: 10) {
                ProgressView().controlSize(.small)
                Text(Self.connecting).foregroundStyle(.secondary)
            }
            .frame(minWidth: 980, minHeight: 640)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .accessibilityIdentifier("new-project-connecting")
        }
    }
}

/// The wizard is opened from File > New Project…, never brought back by the system at launch.
private struct NotRestorable: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView { Probe() }
    func updateNSView(_ view: NSView, context: Context) {}

    final class Probe: NSView {
        override func viewDidMoveToWindow() { window?.isRestorable = false }
    }
}

private struct NewProjectResuming: View {
    let model: MonitorModel
    let restartModel: MonitorModel?

    var body: some View {
        NewProjectWindow(model: model, restartModel: restartModel)
            // The header (with the active sessions) may arrive after the window: watch for it.
            .onAppear { model.resumeNewProjectIfOpen() }
            .onChange(of: model.resumableNewProjectSession) { _, id in
                if id != nil { model.resumeNewProjectIfOpen() }
            }
    }
}
#endif
