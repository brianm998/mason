// SPDX-License-Identifier: GPL-3.0-or-later

import Combine
import Observation
import Foundation

/// A paired daemon as kept in `UserDefaults`. The token is not here: it stays in the Keychain,
/// keyed by the fingerprint.
public struct PairedRecord: Equatable, Sendable {
    public var host: String
    public var port: UInt16
    public var fingerprint: String
    public var role: String
    public var alternates: [String]
    /// `host:port` of the endpoint that last connected; tried first on the next launch.
    public var lastGood: String?

    public init(host: String, port: UInt16, fingerprint: String, role: String, alternates: [String] = [], lastGood: String? = nil) {
        self.host = host; self.port = port; self.fingerprint = fingerprint; self.role = role; self.alternates = alternates
        self.lastGood = lastGood
    }

    public init(_ d: PairedDaemon) {
        self.init(host: d.host, port: d.port, fingerprint: d.fingerprint, role: d.role, alternates: d.alternates)
    }
}

/// Where the one paired daemon is remembered. Pairing writes it; the connection reads it and
/// clears it when the daemon says the token is revoked.
@MainActor
public protocol PairedStore: AnyObject {
    func load() -> PairedRecord?
    func save(_ r: PairedRecord)
    func clear()
}

@MainActor
public final class MemoryPairedStore: PairedStore {
    public private(set) var record: PairedRecord?
    public init(_ r: PairedRecord? = nil) { record = r }
    public func load() -> PairedRecord? { record }
    public func save(_ r: PairedRecord) { record = r }
    public func clear() { record = nil }
}

/// `UserDefaults`, under one key. One paired daemon at a time: saving replaces.
@MainActor
public final class DefaultsPairedStore: PairedStore {
    public static let key = "mason.paired-daemon"
    private let defaults: UserDefaults
    public init(defaults: UserDefaults = .standard) { self.defaults = defaults }

    public func load() -> PairedRecord? {
        guard let d = defaults.dictionary(forKey: Self.key),
              let host = d["host"] as? String, !host.isEmpty,
              let port = (d["port"] as? Int).flatMap({ UInt16(exactly: $0) }),
              let fp = (d["fp"] as? String)?.lowercased(), Pin.isFingerprint(fp),
              let role = d["role"] as? String else { return nil }
        return PairedRecord(host: host, port: port, fingerprint: fp, role: role, alternates: d["alternates"] as? [String] ?? [],
                            lastGood: (d["lastGood"] as? String).flatMap { $0.isEmpty ? nil : $0 })
    }

    public func save(_ r: PairedRecord) {
        var d: [String: Any] = ["host": r.host, "port": Int(r.port), "fp": r.fingerprint, "role": r.role, "alternates": r.alternates]
        if let g = r.lastGood { d["lastGood"] = g }
        defaults.set(d, forKey: Self.key)
    }

    public func clear() { defaults.removeObject(forKey: Self.key) }
}

/// A Bonjour record that has been resolved to an address.
public struct ResolvedService: Equatable, Sendable {
    public var record: ServiceRecord
    public var host: String
    public var port: UInt16
    public init(record: ServiceRecord, host: String, port: UInt16) {
        self.record = record; self.host = host; self.port = port
    }
}

/// What the network browse has found so far. The real one is `BonjourServiceSource`; tests script one.
public protocol ServiceSource: AnyObject, Sendable {
    func services() -> [ResolvedService]
}

/// One address to try.
public struct Endpoint: Equatable, Sendable {
    public var host: String
    public var port: UInt16
    /// Found by Bonjour (as opposed to a name the pairing gave).
    public var viaBonjour: Bool
}

/// Chooses the endpoint for each connection attempt. On an attempt it looks at what Bonjour has
/// found for the paired fingerprint (a record with any other fingerprint is ignored), puts that
/// first, then walks `Reach.order`. An attempt that failed moves to the next endpoint; one that
/// was welcomed keeps its endpoint for the next, behind only what is found on the local network.
/// While connected, the endpoint does not change.
public final class RemoteDiscovery: @unchecked Sendable {
    private let paired: PairedDaemon
    private let source: ServiceSource?
    private let lock = NSLock()
    private var cursor = 0
    private var chosen: Endpoint?
    private var chooseHandler: (@Sendable (Endpoint, ServiceRecord?) -> Void)?
    private var goodHandler: (@Sendable (String) -> Void)?
    private var failures = 0
    /// `host:port` of the endpoint welcomed last: from the store at first, then from each welcome.
    private var lastGood: String?

    public init(paired: PairedDaemon, source: ServiceSource?, lastGood: String? = nil) {
        self.paired = paired
        self.source = source
        self.lastGood = lastGood
    }

    /// Told with `host:port` each time an attempt was welcomed.
    public func onGood(_ f: @escaping @Sendable (String) -> Void) {
        lock.lock(); goodHandler = f; lock.unlock()
    }

    /// `host:port`, the form `lastGood` is kept in.
    public static func key(host: String, port: UInt16) -> String { "\(host):\(port)" }

    /// The order to try: what is found on the local network, then the last endpoint that
    /// connected (also when it is no longer in the list), then the rest as given. Pure.
    public static func ordered(_ list: [Endpoint], lastGood: String?) -> [Endpoint] {
        guard let g = lastGood, !g.isEmpty else { return list }
        let local = list.prefix(while: \.viaBonjour).count
        if let i = list.firstIndex(where: { key(host: $0.host, port: $0.port) == g }) {
            var out = list
            if i >= local { out.insert(out.remove(at: i), at: local) }
            return out
        }
        guard let c = g.lastIndex(of: ":"), let p = UInt16(g[g.index(after: c)...]), p > 0 else { return list }
        let host = String(g[..<c])
        guard !host.isEmpty else { return list }
        var out = list
        out.insert(Endpoint(host: host, port: p, viaBonjour: false), at: local)
        return out
    }

    /// Attempts in a row that never got a welcome.
    public var failedAttempts: Int { lock.lock(); defer { lock.unlock() }; return failures }

    /// Hosts tried, for the "can't reach" line.
    public func triedHosts() -> [String] { candidates().map(\.host) }

    /// Forget the attempt in hand without counting it (the app went to the background).
    public func reset() {
        lock.lock(); cursor = 0; chosen = nil; lock.unlock()
    }

    public func onChoose(_ f: @escaping @Sendable (Endpoint, ServiceRecord?) -> Void) {
        lock.lock(); chooseHandler = f; lock.unlock()
    }

    /// The matching Bonjour answer, if any: same fingerprint as the pairing.
    func match() -> ResolvedService? {
        source?.services().first { Pin.matches(shown: $0.record.fingerprint, pinned: paired.fingerprint) }
    }

    /// Every endpoint, in the order to try them.
    public func candidates() -> [Endpoint] {
        let found = match()
        let list: [Endpoint] = Reach.order(paired: paired, bonjour: found?.host).map { h in
            if let f = found, f.host == h { return Endpoint(host: h, port: f.port, viaBonjour: true) }
            return Endpoint(host: h, port: paired.port, viaBonjour: false)
        }
        lock.lock(); let good = lastGood; lock.unlock()
        return Self.ordered(list, lastGood: good)
    }

    /// The endpoint for the attempt in hand: asked at its start and again while connected, and
    /// it answers the same until `attemptEnded`.
    public func current() -> DaemonInfo? {
        lock.lock()
        if let c = chosen { lock.unlock(); return DaemonInfo(port: c.port, host: c.host) }
        lock.unlock()
        let list = candidates()
        guard !list.isEmpty else { return nil }
        lock.lock()
        let e = list[cursor % list.count]
        chosen = e
        let f = chooseHandler
        lock.unlock()
        f?(e, match()?.record)
        return DaemonInfo(port: e.port, host: e.host)
    }

    /// The attempt is over. After one that never got a welcome, the next tries the next endpoint.
    public func attemptEnded(welcomed: Bool) {
        lock.lock()
        let good = welcomed ? chosen : nil
        if welcomed { cursor = 0; failures = 0 } else { cursor += 1; failures += 1 }
        if let g = good { lastGood = Self.key(host: g.host, port: g.port) }
        chosen = nil
        let f = goodHandler
        lock.unlock()
        if let g = good { f?(Self.key(host: g.host, port: g.port)) }
    }
}

/// What the start and banner views say about the remote link. Pure.
/// The small connection pill on iPhone and iPad: green connected, amber reconnecting (attempt n),
/// red unreachable with the hosts tried.
public enum ConnectionPill: Equatable, Sendable {
    case connected
    case reconnecting(attempt: Int)
    case unreachable(detail: String)

    public static func from(connected: Bool, reconnecting: Bool, linkStatus: String?, attempt: Int = 0) -> ConnectionPill {
        if let l = linkStatus, l.hasPrefix("Can't reach") { return .unreachable(detail: l) }
        if connected { return .connected }
        _ = reconnecting
        return .reconnecting(attempt: max(1, attempt))
    }

    public var label: String {
        switch self {
        case .connected: return "Connected"
        case .reconnecting(let n): return "Reconnecting (attempt \(n))"
        case .unreachable: return "Unreachable"
        }
    }

    public var isUnreachable: Bool { if case .unreachable = self { return true } else { return false } }
}

public enum LinkStatus {
    public static func looking(instance: String) -> String { "Looking for \(instance)…" }
    public static func reached(host: String) -> String { "Reached through \(host)" }
    public static let revoked = "Revoked on the daemon: pair again"
    public static func unreachable(instance: String, tried: [String]) -> String {
        "Can't reach \(instance)" + (tried.isEmpty ? "" : " (tried \(tried.joined(separator: ", ")))")
    }
    public static func instance(host: String, record: ServiceRecord?) -> String { record?.instance ?? "MASON on \(host)" }
}

public enum RemoteState: Equatable, Sendable {
    /// Nothing is paired: the pairing screen shows.
    case unpaired
    /// Paired, and the connection is running (or waiting for the scene to become active).
    case paired
}

#if canImport(CryptoKit)
/// The monitor's link to the one paired daemon, driven by the app's lifecycle: `activate()` when
/// the scene becomes active, `deactivate()` when it goes to the background.
@MainActor
public final class RemoteSession: ObservableObject {
    /// An attempt with no welcome after this long is given up, so a dead address does not hold
    /// up the next.
    public static let attemptLimit: TimeInterval = 10
    @Published public private(set) var state: RemoteState = .unpaired
    private let model: MonitorModel
    private let store: PairedStore
    private let tokens: TokenStore
    private let source: ServiceSource?
    private let makeSocket: (PairedDaemon) -> MonitorSocket
    private let timing: ConnectionTiming
    private var connection: MonitorConnection?
    private var discovery: RemoteDiscovery?
    private var watchGeneration = 0
    private var instance = ""
    private var reachedHost: String?
    /// Told to delete this device's push registration before a Forget clears the pairing.
    public var push: PushRegistrar?

    public init(
        model: MonitorModel, store: PairedStore, tokens: TokenStore, source: ServiceSource?,
        timing: ConnectionTiming = ConnectionTiming(),
        makeSocket: ((PairedDaemon) -> MonitorSocket)? = nil
    ) {
        self.model = model
        self.store = store
        self.tokens = tokens
        self.source = source
        self.timing = timing
        self.makeSocket = makeSocket ?? { PinnedSocket(daemon: $0) }
        state = store.load() == nil ? .unpaired : .paired
    }

    /// The paired daemon with its token; nil when unpaired or the token is gone.
    public var paired: PairedDaemon? {
        guard let r = store.load(), let t = tokens.token(forFingerprint: r.fingerprint) else { return nil }
        return PairedDaemon(host: r.host, port: r.port, fingerprint: r.fingerprint, token: t, role: r.role, alternates: r.alternates)
    }

    /// The scene became active: connect (resuming from the last sequence number if this is a return).
    public func activate() {
        guard connection == nil else { connection?.start(); return }
        guard let d = paired else { forget(); return }
        state = .paired
        model.chatBelongs(toDaemon: d.fingerprint)
        instance = LinkStatus.instance(host: d.host, record: nil)
        model.linkStatus = LinkStatus.looking(instance: instance)
        model.retryLink = { [weak self] in self?.pairingChanged() }
        let discovery = RemoteDiscovery(paired: d, source: source, lastGood: store.load()?.lastGood)
        self.discovery = discovery
        discovery.onGood { [weak self] key in
            Task { @MainActor in self?.rememberGood(key, fingerprint: d.fingerprint) }
        }
        discovery.onChoose { [weak self] e, rec in
            Task { @MainActor in self?.chose(e, rec) }
        }
        let socketFor = makeSocket
        var timing = self.timing
        if timing.attemptLimit == nil { timing.attemptLimit = Self.attemptLimit }
        let c = MonitorConnection(
            model: model, discover: { discovery.current() }, timing: timing,
            makeSocket: { socketFor(d) },
            onAttemptEnd: { [weak self] w in
                discovery.attemptEnded(welcomed: w)
                if !w { Task { @MainActor in self?.attemptFailed(discovery) } }
            },
            onRefused: { [weak self] _ in self?.revoked() })
        connection = c
        watchGeneration &+= 1
        watchConnected(watchGeneration)
        c.start()
    }

    /// Follows `model.connected` (the current value now, then each change) and keeps the link
    /// status line in step. Stops when `watchGeneration` moves on.
    private func watchConnected(_ generation: Int) {
        guard generation == watchGeneration else { return }
        let up = withObservationTracking({ model.connected }, onChange: { [weak self] in
            Task { @MainActor in self?.watchConnected(generation) }
        })
        let status: String?
        if up, let h = reachedHost { status = LinkStatus.reached(host: h) }
        else if !up, connection != nil { status = LinkStatus.looking(instance: instance) }
        else { return }
        if model.linkStatus != status { model.linkStatus = status }
    }

    /// The scene went to the background.
    public func deactivate() {
        connection?.suspend()
        // The next attempt looks again: the network may be another one by then.
        discovery?.reset()
    }

    /// Not for another daemon than the one it was welcomed by: a new pairing starts with no
    /// remembered address.
    func rememberGood(_ key: String, fingerprint: String) {
        guard var r = store.load(), r.fingerprint == fingerprint, r.lastGood != key else { return }
        r.lastGood = key
        store.save(r)
    }

    /// Once every endpoint has failed in turn, say so, with the hosts tried.
    private func attemptFailed(_ discovery: RemoteDiscovery) {
        guard discovery === self.discovery, !model.connected else { return }
        let tried = discovery.triedHosts()
        guard discovery.failedAttempts >= max(1, tried.count) else { return }
        model.linkStatus = LinkStatus.unreachable(instance: instance, tried: tried)
    }

    /// Pairing wrote a new daemon: connect to it instead.
    public func pairingChanged() {
        dropConnection()
        activate()
    }

    /// The user unpairs. With push set up, the daemon is told first (DELETE), then the pairing is
    /// cleared; the token is still needed for that call.
    public func unpair() {
        guard let push else { finishUnpair(); return }
        Task { @MainActor in
            await push.clear()
            finishUnpair()
        }
    }

    private func finishUnpair() {
        if let r = store.load() { tokens.setToken(nil, forFingerprint: r.fingerprint) }
        forget()
    }

    private func chose(_ e: Endpoint, _ rec: ServiceRecord?) {
        reachedHost = e.host
        if !model.connected { model.linkAttempt += 1 }
        if let rec { instance = rec.instance }
        if !model.connected { model.linkStatus = LinkStatus.looking(instance: instance) }
    }

    /// The daemon answered 401: the token was revoked. Forget the pairing; the pairing screen shows.
    private func revoked() { finishUnpair() }

    private func forget() {
        if let r = store.load() { tokens.setToken(nil, forFingerprint: r.fingerprint) }
        dropConnection()
        store.clear()
        model.chatBelongs(toDaemon: nil)
        model.linkStatus = nil
        model.retryLink = nil
        state = .unpaired
    }

    private func dropConnection() {
        connection?.stop()
        connection = nil
        discovery = nil
        watchGeneration &+= 1
        reachedHost = nil
    }
}
#endif
