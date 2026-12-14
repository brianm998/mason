// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Which build of the macOS monitor this is. `direct` is the notarized dmg: it updates itself and
/// opens sessions in Terminal. `store` is the App Sandbox build on TestFlight for macOS: the store
/// updates it, it cannot run the CLI, and it reaches the daemon through a security-scoped bookmark
/// to the data directory (decision 2534). The app sets it from `#if MASON_APP_STORE`.
public enum Flavour: Equatable, Sendable {
    case direct
    case store

    /// May this build replace or relaunch itself? Never in the store.
    public var installAllowed: Bool { self == .direct }

    public enum SessionAction: Equatable, Sendable {
        /// Start Terminal running the CLI.
        case launch
        /// Copy the `mason task open N` line for the owner to paste.
        case copy
    }

    public var openSessionAction: SessionAction { self == .direct ? .launch : .copy }
}

/// How a sandboxed monitor finds the daemon: the owner picks the data directory once, the app keeps
/// a security-scoped bookmark to it, and `daemon.json` and `owner.secret` are read through it.
/// The system calls sit behind closures so this runs against a fake directory.
public struct StoreDiscovery: Sendable {
    /// The saved bookmark data, if any.
    public var load: @Sendable () -> Data?
    /// Bookmark data to a URL (nil when stale or broken).
    public var resolve: @Sendable (Data) -> URL?
    public var startAccess: @Sendable (URL) -> Bool
    public var stopAccess: @Sendable (URL) -> Void

    public init(load: @escaping @Sendable () -> Data?, resolve: @escaping @Sendable (Data) -> URL?,
                startAccess: @escaping @Sendable (URL) -> Bool, stopAccess: @escaping @Sendable (URL) -> Void) {
        self.load = load; self.resolve = resolve; self.startAccess = startAccess; self.stopAccess = stopAccess
    }

    /// The daemon's info, or nil when nothing was chosen yet, the bookmark is gone or the files
    /// are unreadable. Access is held only while reading.
    public func info() -> DaemonInfo? {
        guard let data = load(), let dir = resolve(data) else { return nil }
        let started = startAccess(dir)
        defer { if started { stopAccess(dir) } }
        guard started else { return nil }
        return Discovery.info(file: dir.appendingPathComponent("daemon.json"))
    }
}
