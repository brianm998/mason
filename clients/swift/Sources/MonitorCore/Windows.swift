// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import Observation

/// One desktop window: its own model (page, history, project filter, sidebar, subscription).
public final class MonitorWindow {
    public let id: Int
    public let model: MonitorModel
    init(id: Int, model: MonitorModel) { self.id = id; self.model = model }
}

/// The open windows of the desktop monitor (task 3058). The factory builds each window's model on
/// per-window preferences and decides which window speaks: the oldest open one, the primary.
/// A secondary window gets a silent sink, no attention sound and no claim to speak, so nothing is
/// said or shown twice. When the primary closes, the oldest remaining window takes over.
@MainActor
@Observable
public final class WindowRegistry {
    @ObservationIgnored public let shared: Preferences
    /// What the primary speaks with, and its attention sound.
    @ObservationIgnored public var voice: SpeechSink
    @ObservationIgnored public var chime: (() -> Void)?
    /// Hooks for every window (copier, launcher, URL opener, ...), called once per new model.
    @ObservationIgnored public var configure: ((MonitorModel) -> Void)?
    /// Called when a window becomes or stops being the primary.
    @ObservationIgnored public var roleChanged: ((MonitorModel, Bool) -> Void)?

    private var open: [MonitorWindow] = []
    private var focusOrder: [Int] = []
    @ObservationIgnored private var nextId = 1
    @ObservationIgnored private var lastPrimary: MonitorWindow?

    public init(shared: Preferences = MemoryPreferences(), voice: SpeechSink? = nil, chime: (() -> Void)? = nil) {
        self.shared = shared
        self.voice = voice ?? SilentSink()
        self.chime = chime
    }

    /// Open windows, oldest first.
    public var windows: [MonitorWindow] { open }
    public var primary: MonitorWindow? { open.first }
    public func isPrimary(_ w: MonitorWindow) -> Bool { open.first === w }

    /// The window that had the focus last; the oldest one when none was ever focused.
    public var lastFocused: MonitorWindow? {
        for id in focusOrder.reversed() { if let w = open.first(where: { $0.id == id }) { return w } }
        return open.first
    }

    /// A new window. It opens on `opener`'s page and project filter, then goes its own way.
    @discardableResult
    public func open(from opener: MonitorModel? = nil) -> MonitorWindow {
        let model = MonitorModel(preferences: WindowPreferences(shared: shared, primary: open.isEmpty))
        configure?(model)
        model.sessionTargetChanged = { [weak self] in self?.windows.forEach { $0.model.reloadSessionTarget() } }
        let w = MonitorWindow(id: nextId, model: model)
        nextId += 1
        open.append(w)
        if let opener { model.adoptPlace(of: opener) }
        applyRoles()
        return w
    }

    /// The window is gone; the next oldest becomes primary when it was.
    public func close(_ w: MonitorWindow) {
        guard let i = open.firstIndex(where: { $0 === w }) else { return }
        open.remove(at: i)
        focusOrder.removeAll { $0 == w.id }
        applyRoles()
    }

    public func focus(_ w: MonitorWindow) {
        focusOrder.removeAll { $0 == w.id }
        focusOrder.append(w.id)
    }

    private func applyRoles() {
        let now = open.first
        for w in open {
            let isPrimary = w === now
            let m = w.model
            m.announcer.sink = isPrimary ? voice : SilentSink()
            m.onAttention = isPrimary ? chime : nil
            m.claimsToSpeak = isPrimary
            if isPrimary, lastPrimary !== w, let stored = shared.bool(MonitorModel.Keys.mute), m.muted != stored {
                // Mute is the user's and app-wide: a window that takes over starts from the stored choice.
                m.muted = stored
            }
        }
        let old = lastPrimary
        if let old, old !== now { roleChanged?(old.model, false) }
        if let now, lastPrimary !== now { roleChanged?(now.model, true) }
        lastPrimary = now
    }
}

/// The model the New Project window shows. The window is a single scene that can be built before
/// any main window has registered (the system restores it at launch), so it asks the registry
/// every time it draws, and the registry is observable: the window fills in as soon as a model
/// exists. The first model found is kept, so a change of focus does not swap the wizard's model
/// under the owner; it is dropped only when that model's window closes.
@MainActor
@Observable
public final class NewProjectModelPin {
    @ObservationIgnored private let registry: WindowRegistry
    @ObservationIgnored private var pinned: MonitorWindow?

    public init(registry: WindowRegistry) { self.registry = registry }

    /// The primary window's model: the one that installs monitor updates, so the New Project
    /// window can ask about a held restart too.
    public var primaryModel: MonitorModel? { registry.primary?.model }

    /// The model to show, or nil while no window is open.
    public var model: MonitorModel? {
        if let p = pinned, registry.windows.contains(where: { $0 === p }) { return p.model }
        // Reading the registry here is what makes the caller re-draw when a window opens.
        let found = registry.lastFocused
        pinned = found
        return found?.model
    }
}

/// A menu command (View, Go, Add Project). It acts on the focused window's model, which the app
/// passes in; with no focused window it does nothing and is disabled.
public enum WindowCommand: Equatable, Sendable, CaseIterable {
    case back, forward, home, toggleSidebar, zoomIn, zoomOut, zoomReset, addProject

    @MainActor public func isEnabled(on model: MonitorModel?) -> Bool {
        guard let model else { return false }
        switch self {
        case .back: return model.canGoBack
        case .forward: return model.canGoForward
        case .addProject: return model.canAddProject
        default: return true
        }
    }

    @MainActor public func perform(on model: MonitorModel?) {
        guard let model else { return }
        switch self {
        case .back: model.goBack()
        case .forward: model.goForward()
        case .home: model.goHome()
        case .toggleSidebar: model.toggleSidebar()
        case .zoomIn: model.zoomIn()
        case .zoomOut: model.zoomOut()
        case .zoomReset: model.zoomReset()
        case .addProject: model.openAddProject()
        }
    }
}
