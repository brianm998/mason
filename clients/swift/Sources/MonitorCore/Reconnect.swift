// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// What `daemon.json` says about the running daemon. `pid` and `startedMs` are
/// nil when the port was given by hand (`--port`), so there is nothing to watch.
public struct DaemonInfo: Equatable, Sendable {
    public var port: UInt16
    public var pid: Int?
    public var startedMs: Int?
    /// Where to connect when it is not loopback: the host chosen for this attempt (remote
    /// connections only). It never counts toward `replaces`.
    public var host: String?
    /// The loopback owner secret (`owner.secret` beside `daemon.json`), sent as `x-mason-secret`.
    /// nil for a remote connection and for a hand-given port. It never counts toward `replaces`.
    public var secret: String?

    public init(port: UInt16, pid: Int? = nil, startedMs: Int? = nil, host: String? = nil, secret: String? = nil) {
        self.port = port
        self.pid = pid
        self.startedMs = startedMs
        self.host = host
        self.secret = secret
    }

    /// A different daemon (or a restarted one) than `old`. A hand-given port has no
    /// identity to compare, so it never counts as changed.
    public func replaces(_ old: DaemonInfo) -> Bool {
        if port != old.port { return true }
        if let p = pid, let q = old.pid, p != q { return true }
        if let s = startedMs, let t = old.startedMs, s != t { return true }
        return false
    }
}

/// The pause before each retry: 1, 2, 4, 8 seconds, then every 10. A welcome
/// starts it over.
public struct ReconnectPolicy: Equatable, Sendable {
    public static let schedule: [TimeInterval] = [1, 2, 4, 8]
    public static let steady: TimeInterval = 10
    private var failures = 0
    /// Multiplies every pause; tests shrink it, the app leaves it at 1.
    private let scale: Double

    public init(scale: Double = 1) { self.scale = scale }

    public mutating func nextPause() -> TimeInterval {
        defer { failures += 1 }
        return (failures < Self.schedule.count ? Self.schedule[failures] : Self.steady) * scale
    }

    public mutating func reset() { failures = 0 }
}

/// How often the connection looks while it is up.
public struct ConnectionTiming: Sendable {
    /// Ask the daemon "are you there" this often.
    public var pingEvery: TimeInterval = 5
    /// No message and no Pong for this long is a stall: reconnect.
    public var stallAfter: TimeInterval = 15
    /// Re-read `daemon.json` this often while connected.
    public var watchEvery: TimeInterval = 2
    /// The pause before each retry.
    public var policy = ReconnectPolicy()
    /// The time source for liveness and pings; tests replace it so no test waits for a clock.
    public var clock: @Sendable () -> Date = { Date() }
    /// An attempt not welcomed after this long is ended; nil: no limit (the daemon on this Mac).
    public var attemptLimit: TimeInterval?
    /// Waits out `attemptLimit`; tests replace it.
    public var attemptDelay: @Sendable (TimeInterval) async throws -> Void = {
        try await Task.sleep(nanoseconds: UInt64($0 * 1_000_000_000))
    }

    public init() {}
}

/// One WebSocket, as the connection needs it. The real one wraps URLSession;
/// tests script a fake.
@MainActor
public protocol MonitorSocket: AnyObject {
    func open(port: UInt16)
    /// Open to the endpoint chosen for this attempt. The default ignores the host.
    func open(info: DaemonInfo)
    /// The HTTP status the daemon refused the upgrade with, once known (401: the token was revoked).
    var refusal: Int? { get }
    func send(_ text: String) async throws
    /// The next text frame; throws when the socket fails or is closed.
    func receive() async throws -> String
    func close()
}

extension MonitorSocket {
    public func open(info: DaemonInfo) { open(port: info.port) }
    public var refusal: Int? { nil }
}

/// The largest message a monitor socket accepts: well past any view the daemon sends.
let monitorMaxMessage = 64 << 20

@MainActor
final class URLSessionSocket: MonitorSocket {
    private let session = URLSession(configuration: .ephemeral)
    private var task: URLSessionWebSocketTask?

    func open(port: UInt16) { open(info: DaemonInfo(port: port)) }

    func open(info: DaemonInfo) {
        // The daemon refuses any request with an `Origin`; URLSession adds none to a WebSocket
        // task (not checked on a device: a refusal would show as a 403 here).
        var req = URLRequest(url: URL(string: "ws://127.0.0.1:\(info.port)/ws")!)
        if let secret = info.secret { req.setValue(secret, forHTTPHeaderField: "x-mason-secret") }
        let t = session.webSocketTask(with: req)
        // URLSession refuses a message over 1 MiB by default; the daemon's first view of a busy
        // pipeline is larger (2026-11-15: 40 tasks landing, "Message too long" on every connect).
        t.maximumMessageSize = monitorMaxMessage
        task = t
        t.resume()
    }

    func send(_ text: String) async throws { try await task?.send(.string(text)) }

    func receive() async throws -> String {
        guard let t = task else { throw URLError(.cancelled) }
        switch try await t.receive() {
        case .string(let s): return s
        case .data(let d): return String(decoding: d, as: UTF8.self)
        @unknown default: return ""
        }
    }

    var refusal: Int? { (task?.response as? HTTPURLResponse)?.statusCode }

    func close() {
        task?.cancel(with: .goingAway, reason: nil)
        session.invalidateAndCancel()
    }
}
