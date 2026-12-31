// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonMascot
import MonitorCore
import MonitorUI
import SwiftUI

/// The app-wide part of the monitor: the window registry and what every window shares. Each window
/// has its own model and connection (see WindowSession); the sound comes from the primary only.
@MainActor
final class Session: ObservableObject {
    let registry: WindowRegistry
    /// The model the New Project window shows (see NewProjectModelPin).
    let newProjectPin: NewProjectModelPin
    private var pulse: Timer?
    /// Keeps the monitor out of App Nap for the life of the app (see AppActivity).
    private let activity = AppActivity()
    #if MASON_APP_STORE
    private let flavour = Flavour.store
    #else
    private let flavour = Flavour.direct
    #endif

    init() {
        // Sounds and sentences come from the daemon's announcements, spoken by this sink when this
        // monitor is the one that speaks. The plain chime stays for a daemon that sends none.
        let sink = SystemSink()
        let registry = WindowRegistry(shared: DefaultsPreferences(), voice: sink, chime: { sink.chime() })
        self.registry = registry
        self.newProjectPin = NewProjectModelPin(registry: registry)
        let build = Bundle.main.object(forInfoDictionaryKey: "MasonBuild") as? String
        registry.configure = { model in
            // The commit stamped on this build by scripts/bundle-monitor.sh.
            if model.ownVersion == "dev", let build, !build.isEmpty { model.ownVersion = build }
            model.ownPath = Bundle.main.executablePath ?? ""
            model.copier = { copyToPasteboard($0) }
            model.onOpenURL = { NSWorkspace.shared.open($0) }
            #if MASON_APP_STORE
            // The sandbox cannot run the CLI or replace the app: copy the line, and let the store update.
            model.flavour = .store
            model.linkOpener = { NSWorkspace.shared.urlForApplication(toOpen: $0) != nil && NSWorkspace.shared.open($0) }
            #else
            model.launcher = { [weak model] argv in
                Self.openTerminal(running: argv) { line in
                    // Terminal refused the file after the launcher said yes: fall back to copying.
                    model?.copier?(line)
                    model?.sessionNotice = OpenSession.copiedNotice(line)
                }
            }
            model.appLauncher = { argv, done in Self.runCLI(argv, done: done) }
            model.terminalFallback = { argv, failed in Self.openTerminal(running: argv) { _ in failed() } }
            #endif
        }
        #if !MASON_APP_STORE
        // Only the primary window installs a new monitor; every window would start one otherwise.
        registry.roleChanged = { [weak self] model, primary in
            model.onInstall = primary ? { [weak self] in self?.install($0) } : nil
            // Hold the new monitor while any window has something a restart would lose.
            model.restartWouldInterrupt = primary ? { [weak self] in
                guard let windows = self?.registry.windows else { return nil }
                let found = windows.compactMap { $0.model.localInterruption }
                return found.isEmpty ? nil : found.joined(separator: "; ")
            } : nil
        }
        #endif
        activity.hold()
        #if !MASON_APP_STORE
        Self.claimURLScheme()
        #endif
        MainThreadWatchdog.shared.start(flavour: flavour)
        pulse = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak registry] _ in
            Task { @MainActor in for w in registry?.windows ?? [] { w.model.pulse() } }
        }
    }

    /// The model that reports problems of the app as a whole (an update that would not start).
    var primaryModel: MonitorModel? { registry.primary?.model }

    /// Make this bundle the `mason://` handler when another one is (URLSchemeClaim). Off the main
    /// thread: Launch Services reads its database from disk. Skipped under XCTest, with
    /// `MASON_MONITOR_NO_URL_CLAIM=1`, and for a bare executable.
    static func claimURLScheme() {
        let own = Bundle.main.bundleURL
        let id = Bundle.main.bundleIdentifier
        DispatchQueue.global(qos: .utility).async {
            let outcome = URLSchemeClaim.atLaunch(own: own, services: { URLSchemeClaim.system(bundleID: id) })
            if let line = URLSchemeClaim.logLine(outcome, own: own) { NSLog("%@", line) }
        }
    }

    /// A Terminal window running `argv`: a temporary .command file, which Terminal opens. The file
    /// is written and Terminal opened off the main thread, so this returns at once with true; when
    /// the file cannot be written, Terminal is missing or it refuses the file, `failed` is called
    /// on the main queue with the command line, and the caller copies it then.
    static func openTerminal(running argv: [String], failed: @escaping @MainActor (String) -> Void) -> Bool {
        let line = argv.map { "'" + $0.replacingOccurrences(of: "'", with: "'\\''") + "'" }.joined(separator: " ")
        let fail: @Sendable () -> Void = { DispatchQueue.main.async { MainActor.assumeIsolated { failed(line) } } }
        DispatchQueue.global(qos: .userInitiated).async {
            let dir = FileManager.default.temporaryDirectory
            let file = dir.appendingPathComponent("mason-open-\(UUID().uuidString).command")
            let script = "#!/bin/bash\nrm -f \"$0\"\n\(line)\n"
            do {
                try script.write(to: file, atomically: true, encoding: .utf8)
                try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: file.path)
            } catch { return fail() }
            let terminal = URL(fileURLWithPath: "/System/Applications/Utilities/Terminal.app")
            guard FileManager.default.fileExists(atPath: terminal.path) else {
                try? FileManager.default.removeItem(at: file)
                return fail()
            }
            NSWorkspace.shared.open([file], withApplicationAt: terminal, configuration: NSWorkspace.OpenConfiguration()) { _, error in
                guard error != nil else { return }
                try? FileManager.default.removeItem(at: file)
                fail()
            }
        }
        return true
    }

#if !MASON_APP_STORE
    /// Run `argv` off the main thread and answer on it. The CLI starts `claude`, so the usual
    /// install directories are added to the PATH an app started from Finder lacks. A run that
    /// hangs is ended after a minute, so the button still says what happened.
    static func runCLI(_ argv: [String], done: @escaping @MainActor (CLIResult) -> Void) {
        DispatchQueue.global(qos: .userInitiated).async {
            let p = Process()
            p.executableURL = URL(fileURLWithPath: argv[0])
            p.arguments = Array(argv.dropFirst())
            var env = ProcessInfo.processInfo.environment
            let home = NSHomeDirectory()
            env["PATH"] = [env["PATH"] ?? "/usr/bin:/bin", "\(home)/.local/bin", "\(home)/.claude/local",
                           "/opt/homebrew/bin", "/usr/local/bin"].joined(separator: ":")
            p.environment = env
            let out = Pipe(), err = Pipe()
            p.standardOutput = out
            p.standardError = err
            p.standardInput = FileHandle.nullDevice
            let result: CLIResult
            do {
                try p.run()
                let limit = DispatchWorkItem { p.terminate() }
                DispatchQueue.global().asyncAfter(deadline: .now() + 60, execute: limit)
                let said = out.fileHandleForReading.readDataToEndOfFile()
                let complained = err.fileHandleForReading.readDataToEndOfFile()
                p.waitUntilExit()
                limit.cancel()
                result = CLIResult(code: p.terminationStatus, stdout: String(decoding: said, as: UTF8.self),
                                   stderr: String(decoding: complained, as: UTF8.self))
            } catch {
                result = CLIResult(code: -1, stderr: error.localizedDescription)
            }
            DispatchQueue.main.async { MainActor.assumeIsolated { done(result) } }
        }
    }

    /// The daemon has built a new monitor at `path`: put it where this one is, so
    /// that the Dock and `mason://` links get it too, start it, and close this one.
    func install(_ path: String) {
        // A bare binary rebuilt in place: the daemon already put the new one at this path.
        if let own = Bundle.main.executableURL?.resolvingSymlinksInPath().path, own == path {
            relaunchInPlace(path)
            return
        }
        let built = URL(fileURLWithPath: path)
        let own = Bundle.main.bundleURL
        Task.detached {
            let target = (try? Self.replace(own, with: built)) ?? built
            await MainActor.run {
                let launch = NSWorkspace.OpenConfiguration()
                // This one is still running from the same place: without this, the system just brings it forward.
                launch.createsNewApplicationInstance = true
                NSWorkspace.shared.openApplication(at: target, configuration: launch) { _, error in
                    DispatchQueue.main.async {
                        if error == nil { NSApp.terminate(nil) }
                        else { self.primaryModel?.monitorUpdateFailed("The new monitor would not start; this one keeps running.") }
                    }
                }
            }
        }
    }

    /// Start the binary at `path` again, with this one's arguments, and close this one. The new
    /// binary reports the commit stamped into it, not this process's `MASON_MONITOR_VERSION`.
    func relaunchInPlace(_ path: String) {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: path)
        p.arguments = Array(CommandLine.arguments.dropFirst())
        p.environment = Relaunch.environment(from: ProcessInfo.processInfo.environment)
        do {
            try p.run()
            NSApp.terminate(nil)
        } catch {
            primaryModel?.monitorUpdateFailed("The new monitor would not start; this one keeps running.")
        }
    }

    /// Swap the build into this app's place and return it. Throws, leaving the app as it
    /// was, if there is no such place: not run from a bundle, already in the daemon's
    /// builds, or somewhere that cannot be written.
    nonisolated static func replace(_ own: URL, with built: URL) throws -> URL {
        func home(_ u: URL) -> URL { u.deletingLastPathComponent().deletingLastPathComponent().standardizedFileURL }
        guard own.pathExtension == "app", home(own) != home(built) else { throw CocoaError(.fileWriteNoPermission) }
        let fm = FileManager.default
        let copy = own.deletingLastPathComponent().appendingPathComponent(".MASON-update-\(getpid()).app")
        try? fm.removeItem(at: copy)
        try fm.copyItem(at: built, to: copy)
        do {
            return try fm.replaceItemAt(own, withItemAt: copy) ?? own
        } catch {
            try? fm.removeItem(at: copy)
            throw error
        }
    }

#endif

    /// The daemon's info: by the saved bookmark in the store build, else daemon.json as before.
    nonisolated static func discover(_ args: [String]) -> DaemonInfo? {
        #if MASON_APP_STORE
        if args.contains("--port") { return Discovery.info(arguments: args, environment: [:]) }
        return StoreBookmark.discovery.info()
        #else
        return Discovery.info(arguments: args)
        #endif
    }
}

/// One window: its model, and its own connection to `masond` (each is one more subscriber).
@MainActor
final class WindowSession: ObservableObject {
    let app: Session
    let window: MonitorWindow
    var model: MonitorModel { window.model }
    private var connection: MonitorConnection?
    private var finder: Task<Void, Never>?

    init(app: Session) {
        self.app = app
        // A new window opens where the one in front of it is.
        window = app.registry.open(from: app.registry.lastFocused?.model)
        app.registry.focus(window)
    }

    func start() {
        guard connection == nil, finder == nil else { return }
        #if MASON_APP_STORE
        if StoreBookmark.discovery.load() == nil { StoreBookmark.choose() }
        #endif
        let model = model
        // The daemon may not be up yet: look for it until it is.
        finder = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                // daemon.json is read off the main actor.
                let args = CommandLine.arguments
                if await Task.detached(operation: { Session.discover(args) }).value != nil {
                    let c = MonitorConnection(model: model, discover: { Session.discover(CommandLine.arguments) })
                    self?.connection = c
                    c.start()
                    return
                }
                try? await Task.sleep(nanoseconds: 1_000_000_000)
            }
        }
    }

    /// The window closed: stop its subscription and let the registry pick the next primary.
    func close() {
        finder?.cancel()
        finder = nil
        connection?.stop()
        connection = nil
        app.registry.close(window)
    }

    func focused() { app.registry.focus(window) }
}

/// What a window's content publishes for the menus: the model of the window that has the focus.
struct FocusedModelKey: FocusedValueKey { typealias Value = MonitorModel }
extension FocusedValues {
    var monitorModel: MonitorModel? {
        get { self[FocusedModelKey.self] }
        set { self[FocusedModelKey.self] = newValue }
    }
}

/// Tells the window session when its NSWindow becomes key and when it closes.
struct WindowLifecycle: NSViewRepresentable {
    let onKey: () -> Void
    let onClose: () -> Void

    func makeNSView(context: Context) -> Probe { Probe(onKey: onKey, onClose: onClose) }
    func updateNSView(_ view: Probe, context: Context) {}

    final class Probe: NSView {
        let onKey: () -> Void
        let onClose: () -> Void
        private var tokens: [NSObjectProtocol] = []
        init(onKey: @escaping () -> Void, onClose: @escaping () -> Void) {
            self.onKey = onKey; self.onClose = onClose
            super.init(frame: .zero)
        }
        required init?(coder: NSCoder) { nil }
        deinit { for t in tokens { NotificationCenter.default.removeObserver(t) } }

        override func viewDidMoveToWindow() {
            for t in tokens { NotificationCenter.default.removeObserver(t) }
            tokens = []
            guard let w = window else { return }
            let nc = NotificationCenter.default
            tokens.append(nc.addObserver(forName: NSWindow.didBecomeKeyNotification, object: w, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.onKey() }
            })
            tokens.append(nc.addObserver(forName: NSWindow.willCloseNotification, object: w, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.onClose() }
            })
            if w.isKeyWindow { onKey() }
        }
    }
}

/// A window's content: its own session, so every window (File > New Window) is independent.
struct WindowRoot: View {
    let app: Session
    @StateObject private var session: WindowSession

    init(app: Session) {
        self.app = app
        _session = StateObject(wrappedValue: WindowSession(app: app))
    }

    var body: some View {
        RootView(model: session.model, handlesURLs: false)
            .frame(minWidth: 1000, minHeight: 640)
            .focusedSceneValue(\.monitorModel, session.model)
            .background(WindowLifecycle(onKey: { session.focused() }, onClose: { session.close() }))
            // A `mason://` link opens in the window that had the focus last.
            .onOpenURL { url in (app.registry.lastFocused?.model ?? session.model).open(url: url) }
            .onAppear {
                session.start()
                NSApplication.shared.activate(ignoringOtherApps: true)
            }
    }
}

/// The menu commands, which act on the focused window's model.
struct WindowCommands: Commands {
    @FocusedValue(\.monitorModel) private var model: MonitorModel?

    private func item(_ title: String, _ c: WindowCommand) -> some View {
        Button(title) { c.perform(on: model) }.disabled(!c.isEnabled(on: model))
    }

    var body: some Commands {
        CommandGroup(after: .newItem) {
            item("Add Project…", .addProject).keyboardShortcut("n", modifiers: [.command, .shift])
            NewProjectMenuItem(model: model)
        }
        #if MASON_APP_STORE
        CommandGroup(after: .newItem) {
            Button("Choose MASON Data Folder…") { StoreBookmark.choose() }
        }
        #endif
        CommandMenu("View") {
            item(model?.sidebarToggleTitle ?? "Hide Sidebar", .toggleSidebar).keyboardShortcut("s", modifiers: [.command, .control])
            Divider()
            item("Bigger Text", .zoomIn).keyboardShortcut("+", modifiers: .command)
            item("Bigger Text", .zoomIn).keyboardShortcut("=", modifiers: .command)
            item("Smaller Text", .zoomOut).keyboardShortcut("-", modifiers: .command)
            item("Actual Size", .zoomReset).keyboardShortcut("0", modifiers: .command)
        }
        CommandMenu("Go") {
            item("Back", .back).keyboardShortcut("[", modifiers: .command)
            item("Forward", .forward).keyboardShortcut("]", modifiers: .command)
            item("Home", .home).keyboardShortcut("h", modifiers: [.command, .shift])
        }
    }
}

@main
struct MasonMonitorApp: App {
    @StateObject private var session = Session()

    init() {
        // `MasonMonitor --mascot-check`: load every mascot image and exit (no window).
        if CommandLine.arguments.contains("--mascot-check") { exit(Mascot.selfCheck() ? 0 : 1) }
        // A plain executable needs to say it is an app with windows.
        NSApplication.shared.setActivationPolicy(.regular)
        // Unbundled there is no Info.plist icon; MASON.app has one and keeps it.
        if Bundle.main.object(forInfoDictionaryKey: "CFBundleIconFile") == nil,
           let d = Mascot.macAppIconData(), let img = NSImage(data: d) {
            NSApplication.shared.applicationIconImage = img
        }
    }

    var body: some Scene {
        // File > New Window (⌘N) makes another window: each one builds its own WindowRoot, with its
        // own model, page, project filter, sidebar state and subscription.
        WindowGroup("MASON") {
            WindowRoot(app: session)
                .motionEnabled()
        }
        .defaultSize(width: 1360, height: 860)
        .commands { WindowCommands() }
        Window(NewProjectWords.title, id: NewProjectWindowID) {
            NewProjectHost(pin: session.newProjectPin)
                .motionEnabled()
        }
        .defaultSize(width: 1180, height: 760)
    }
}

/// File > New Project…: opens the wizard's window.
struct NewProjectMenuItem: View {
    @Environment(\.openWindow) private var openWindow
    let model: MonitorModel?

    var body: some View {
        Button(NewProjectWords.menuItem) { openWindow(id: NewProjectWindowID) }
            .disabled(!(model?.canStartNewProject ?? false))
    }
}

#if MASON_APP_STORE
/// The data directory the owner picked once, kept as an app-scoped security bookmark.
enum StoreBookmark {
    static let key = "MasonDataDirBookmark"
    static let discovery = StoreDiscovery(
        load: { UserDefaults.standard.data(forKey: key) },
        resolve: { data in
            var stale = false
            return try? URL(resolvingBookmarkData: data, options: .withSecurityScope, relativeTo: nil, bookmarkDataIsStale: &stale)
        },
        startAccess: { $0.startAccessingSecurityScopedResource() },
        stopAccess: { $0.stopAccessingSecurityScopedResource() })

    /// Ask for `~/Library/Application Support/mason` and save the bookmark.
    @MainActor static func choose() {
        let p = NSOpenPanel()
        p.canChooseDirectories = true
        p.canChooseFiles = false
        p.message = "Choose the MASON data folder (~/Library/Application Support/mason)"
        p.directoryURL = URL(fileURLWithPath: NSHomeDirectory()).deletingLastPathComponent()
        guard p.runModal() == .OK, let url = p.url,
              let data = try? url.bookmarkData(options: .withSecurityScope, includingResourceValuesForKeys: nil, relativeTo: nil)
        else { return }
        UserDefaults.standard.set(data, forKey: key)
    }
}
#endif
