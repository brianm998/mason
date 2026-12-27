// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// Finding the daemon on this machine: loopback only, by the port it
/// announces in `daemon.json` in its data directory.
public enum Discovery {
    public static var defaultDataDir: URL {
        #if os(macOS)
        let home = FileManager.default.homeDirectoryForCurrentUser
        #else
        let home = URL(fileURLWithPath: NSHomeDirectory())
        #endif
        return home.appendingPathComponent("Library/Application Support/mason")
    }

    /// `--port N`, else `--data-dir D` (or `MASON_DATA_DIR`), else the default.
    public static func port(arguments: [String], environment: [String: String] = ProcessInfo.processInfo.environment) -> UInt16? {
        info(arguments: arguments, environment: environment)?.port
    }

    /// The same, with the pid and start time from `daemon.json`, read afresh each
    /// call: a monitor asks again after every failure and while connected.
    public static func info(arguments: [String], environment: [String: String] = ProcessInfo.processInfo.environment) -> DaemonInfo? {
        if let i = arguments.firstIndex(of: "--port"), i + 1 < arguments.count, let p = UInt16(arguments[i + 1]) {
            return DaemonInfo(port: p)
        }
        var dir = defaultDataDir
        if let d = environment["MASON_DATA_DIR"] { dir = URL(fileURLWithPath: d) }
        if let i = arguments.firstIndex(of: "--data-dir"), i + 1 < arguments.count {
            dir = URL(fileURLWithPath: arguments[i + 1])
        }
        return info(file: dir.appendingPathComponent("daemon.json"))
    }

    public static func info(file: URL) -> DaemonInfo? {
        guard let data = try? Data(contentsOf: file),
              let v = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let p = v["port"] as? Int, let port = UInt16(exactly: p) else { return nil }
        let secret = (try? String(contentsOf: file.deletingLastPathComponent().appendingPathComponent("owner.secret"), encoding: .utf8))?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return DaemonInfo(port: port, pid: v["pid"] as? Int, startedMs: v["started_ms"] as? Int, secret: secret)
    }
}

/// What a `_mason._tcp` Bonjour record says (TXT: proto, fp, version; the instance is
/// "MASON on <host> (<fp8>)").
public struct ServiceRecord: Equatable, Sendable {
    public static let type = "_mason._tcp"
    public var instance: String
    public var proto: Int
    public var fingerprint: String
    public var version: String

    /// nil when the record lacks a valid fingerprint or protocol: such a record is ignored.
    public static func parse(instance: String, txt: [String: String]) -> ServiceRecord? {
        guard let fp = txt["fp"]?.lowercased(), Pin.isFingerprint(fp),
              let proto = txt["proto"].flatMap({ Int($0) }) else { return nil }
        return ServiceRecord(instance: instance, proto: proto, fingerprint: fp, version: txt["version"] ?? "")
    }
}

#if canImport(Network)
import Network

/// Looks for daemons on the local network. The app's Info.plist must declare `_mason._tcp` in
/// NSBonjourServices and say why in NSLocalNetworkUsageDescription, or iOS shows nothing.
public final class BonjourBrowser: @unchecked Sendable {
    private let browser = NWBrowser(for: .bonjourWithTXTRecord(type: ServiceRecord.type, domain: nil), using: .tcp)
    public var onChange: (([(record: ServiceRecord, endpoint: NWEndpoint)]) -> Void)?
    public init() {}

    public func start() {
        browser.browseResultsChangedHandler = { [weak self] results, _ in
            let found: [(record: ServiceRecord, endpoint: NWEndpoint)] = results.compactMap { r in
                guard case let .service(name, _, _, _) = r.endpoint,
                      case let .bonjour(txt) = r.metadata else { return nil }
                var d: [String: String] = [:]
                for (k, v) in txt.dictionary { d[k] = v }
                return ServiceRecord.parse(instance: name, txt: d).map { ($0, r.endpoint) }
            }
            self?.onChange?(found)
        }
        browser.start(queue: .main)
    }

    public func stop() { browser.cancel() }
}
#endif

#if canImport(Network)
/// The real `ServiceSource`: browses `_mason._tcp` and resolves each record to an address by
/// opening a connection to the service and reading where it landed. Resolution is cached; a
/// record that disappears is dropped, and one that did not resolve (the connection failed or is
/// waiting for a path) is tried again at the next `services()`. Results are read from other threads, so they sit behind a lock.
public final class BonjourServiceSource: ServiceSource, @unchecked Sendable {
    private var browser: BonjourBrowser?
    private let lock = NSLock()
    private var resolved: [String: ResolvedService] = [:]
    private var pending: [String: NWConnection] = [:]
    private var known: [(record: ServiceRecord, endpoint: NWEndpoint)] = []
    /// Starts a resolving connection; tests hold it back and report its states themselves.
    var startConnection: @Sendable (NWConnection) -> Void = { $0.start(queue: .global()) }

    public init() {}

    public func start() {
        // An NWBrowser cannot be started again after it is cancelled, so each start makes a new one.
        browser?.stop()
        let b = BonjourBrowser()
        b.onChange = { [weak self] found in self?.update(found) }
        browser = b
        b.start()
    }

    public func stop() {
        browser?.stop()
        browser = nil
        lock.lock()
        for c in pending.values { c.cancel() }
        pending = [:]
        resolved = [:]
        known = []
        lock.unlock()
    }

    public func services() -> [ResolvedService] {
        lock.lock()
        let out = Array(resolved.values)
        lock.unlock()
        resolveMissing()
        return out
    }

    func update(_ found: [(record: ServiceRecord, endpoint: NWEndpoint)]) {
        lock.lock()
        let names = Set(found.map(\.record.instance))
        resolved = resolved.filter { names.contains($0.key) }
        known = found
        lock.unlock()
        resolveMissing()
    }

    private func resolveMissing() {
        lock.lock()
        var todo: [(ServiceRecord, NWConnection)] = []
        for f in known where resolved[f.record.instance] == nil && pending[f.record.instance] == nil {
            let c = NWConnection(to: f.endpoint, using: .tcp)
            pending[f.record.instance] = c
            todo.append((f.record, c))
        }
        lock.unlock()
        for (record, c) in todo { resolve(record, c) }
    }

    private func resolve(_ record: ServiceRecord, _ c: NWConnection) {
        c.stateUpdateHandler = { [weak self, weak c] state in
            guard let self, let c else { return }
            switch state {
            case .ready:
                if case let .hostPort(host, port)? = c.currentPath?.remoteEndpoint {
                    var h = "\(host)"
                    if let i = h.firstIndex(of: "%") { h = String(h[..<i]) }  // drop an interface scope
                    self.lock.lock()
                    self.resolved[record.instance] = ResolvedService(record: record, host: h, port: port.rawValue)
                    self.lock.unlock()
                }
                self.finish(record.instance, c)
            case .waiting, .failed, .cancelled: self.finish(record.instance, c)
            default: break
            }
        }
        startConnection(c)
    }

    private func finish(_ instance: String, _ c: NWConnection) {
        lock.lock(); if pending[instance] === c { pending[instance] = nil }; lock.unlock()
        c.cancel()
    }
}
#endif
