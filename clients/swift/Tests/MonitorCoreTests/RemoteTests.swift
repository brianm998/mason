// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import Network
import XCTest

@testable import MonitorCore

final class FakeSource: ServiceSource, @unchecked Sendable {
    var found: [ResolvedService] = []
    func services() -> [ResolvedService] { found }
}

@MainActor
final class RemoteFakeSocket: MonitorSocket {
    var opened: DaemonInfo?
    var sent: [String] = []
    var inbox: [String] = []
    var waiter: CheckedContinuation<String, Error>?
    var closed = false
    var refusal: Int?
    /// Fails the way a refused upgrade does: the first send throws.
    var failAtOnce = false
    func open(port: UInt16) { opened = DaemonInfo(port: port) }
    func open(info: DaemonInfo) { opened = info }
    func send(_ text: String) async throws {
        if closed || failAtOnce { throw URLError(.networkConnectionLost) }
        sent.append(text)
    }
    func receive() async throws -> String {
        if closed || failAtOnce { throw URLError(.networkConnectionLost) }
        if !inbox.isEmpty { return inbox.removeFirst() }
        return try await withCheckedThrowingContinuation { waiter = $0 }
    }
    func push(_ text: String) {
        if let w = waiter { waiter = nil; w.resume(returning: text) } else { inbox.append(text) }
    }
    func close() {
        closed = true
        waiter?.resume(throwing: URLError(.networkConnectionLost))
        waiter = nil
    }
}

@MainActor
final class RemoteTests: XCTestCase {
    let fp = String(repeating: "ab", count: 32)
    let other = String(repeating: "cd", count: 32)

    func daemon() -> PairedDaemon {
        PairedDaemon(host: "m.local", port: 7424, fingerprint: fp, token: "tok", role: "owner", alternates: ["m.ts.net"])
    }

    func service(fp: String, host: String, port: UInt16) -> ResolvedService {
        ResolvedService(record: ServiceRecord(instance: "MASON on m", proto: 1, fingerprint: fp, version: "1"), host: host, port: port)
    }

    func welcomeJSON() throws -> String {
        var w = Mason_V1_Welcome()
        w.version = "test"
        var m = Mason_V1_ServerMessage()
        m.welcome = w
        return try m.jsonString()
    }

    func waitUntil(_ what: String, _ f: @escaping () -> Bool) async {
        for _ in 0..<500 {
            if f() { return }
            try? await Task.sleep(nanoseconds: 10_000_000)
        }
        XCTFail("timed out waiting for \(what)")
    }

    // MARK: attempt order

    func testWithoutABonjourMatchItWalksTheReachOrder() {
        let d = RemoteDiscovery(paired: daemon(), source: FakeSource())
        XCTAssertEqual(d.candidates().map(\.host), ["m.local", "m.ts.net"])
        XCTAssertEqual(d.current(), DaemonInfo(port: 7424, host: "m.local"))
        XCTAssertEqual(d.current(), DaemonInfo(port: 7424, host: "m.local"), "the same until the attempt ends")
        d.attemptEnded(welcomed: false)
        XCTAssertEqual(d.current()?.host, "m.ts.net")
        d.attemptEnded(welcomed: false)
        XCTAssertEqual(d.current()?.host, "m.local", "it wraps round")
    }

    func testABonjourMatchComesFirstWithItsOwnPort() {
        let s = FakeSource()
        s.found = [service(fp: fp, host: "192.168.1.5", port: 9001)]
        let d = RemoteDiscovery(paired: daemon(), source: s)
        XCTAssertEqual(d.candidates().map(\.host), ["192.168.1.5", "m.local", "m.ts.net"])
        XCTAssertEqual(d.current(), DaemonInfo(port: 9001, host: "192.168.1.5"))
        d.attemptEnded(welcomed: false)
        XCTAssertEqual(d.current(), DaemonInfo(port: 7424, host: "m.local"))
    }

    func testAWelcomedAttemptKeepsItsEndpointForTheNext() {
        let d = RemoteDiscovery(paired: daemon(), source: nil)
        d.attemptEnded(welcomed: false)
        XCTAssertEqual(d.current()?.host, "m.ts.net")
        d.attemptEnded(welcomed: true)
        XCTAssertEqual(d.current()?.host, "m.ts.net", "the address that worked is tried first")
        d.attemptEnded(welcomed: false)
        XCTAssertEqual(d.current()?.host, "m.local", "then the rest")
    }

    func testANewlyFoundLocalAddressStillGoesFirst() {
        let s = FakeSource()
        let d = RemoteDiscovery(paired: daemon(), source: s)
        _ = d.current()
        d.attemptEnded(welcomed: false)
        _ = d.current()
        d.attemptEnded(welcomed: true)
        s.found = [service(fp: fp, host: "192.168.1.5", port: 9001)]
        XCTAssertEqual(d.candidates().map(\.host), ["192.168.1.5", "m.ts.net", "m.local"])
        // The same when the remembered address is one no longer listed.
        let gone = RemoteDiscovery(paired: daemon(), source: s, lastGood: "10.1.1.1:7424")
        XCTAssertEqual(gone.candidates().map(\.host), ["192.168.1.5", "10.1.1.1", "m.local", "m.ts.net"])
    }

    /// Stands in for the attempt's delay: each waits until `fire` or its cancellation.
    final class Delays: @unchecked Sendable {
        private let lock = NSLock()
        private var waits: [AsyncStream<Void>.Continuation] = []
        private var seen: [TimeInterval] = []
        var asked: [TimeInterval] { lock.lock(); defer { lock.unlock() }; return seen }
        func wait(_ seconds: TimeInterval) async throws {
            let (stream, c) = AsyncStream<Void>.makeStream()
            lock.lock(); waits.append(c); seen.append(seconds); lock.unlock()
            for await _ in stream { break }
            try Task.checkCancellation()
        }
        func fire(_ i: Int) { lock.lock(); defer { lock.unlock() }; if i < waits.count { waits[i].yield() } }
    }

    func testAnAttemptThatIsNotWelcomedInTimeIsEnded() async throws {
        let model = MonitorModel()
        let (store, tokens) = paired()
        let sockets = Box<[RemoteFakeSocket]>([])
        let delays = Delays()
        var t = ConnectionTiming()
        t.policy = ReconnectPolicy(scale: 0.01)
        t.watchEvery = 0.02
        t.pingEvery = 0.05
        t.attemptDelay = { try await delays.wait($0) }
        let s = RemoteSession(model: model, store: store, tokens: tokens, source: nil, timing: t, makeSocket: { _ in
            let socket = RemoteFakeSocket()
            sockets.value.append(socket)
            return socket
        })
        s.activate()
        await waitUntil("the first attempt's limit") { delays.asked.count == 1 }
        guard delays.asked == [RemoteSession.attemptLimit] else {
            s.deactivate()
            return XCTFail("the attempt has no limit: \(delays.asked)")
        }
        delays.fire(0)
        await waitUntil("the next attempt") { sockets.value.count == 2 && delays.asked.count == 2 }
        XCTAssertTrue(sockets.value[0].closed)
        XCTAssertEqual(sockets.value.map { $0.opened?.host }, ["m.local", "m.ts.net"])
        guard sockets.value.count == 2 else { return s.deactivate() }
        sockets.value[1].push(try welcomeJSON())
        await waitUntil("connected") { model.connected }
        delays.fire(1)
        let pings = sockets.value[1].sent.count
        await waitUntil("a later ping") { sockets.value[1].sent.count > pings }
        XCTAssertFalse(sockets.value[1].closed, "a welcomed connection has no limit")
        s.deactivate()
    }

    func testAResolveThatIsWaitingIsTriedAgain() {
        let source = BonjourServiceSource()
        let started = Started()
        source.startConnection = { started.add($0) }
        let record = ServiceRecord(instance: "MASON on m", proto: 1, fingerprint: fp, version: "1")
        source.update([(record, .hostPort(host: "127.0.0.1", port: 9))])
        _ = source.services()
        XCTAssertEqual(started.all.count, 1, "one at a time")
        started.all[0].stateUpdateHandler?(.waiting(.posix(.ENETUNREACH)))
        XCTAssertTrue(source.services().isEmpty)
        XCTAssertEqual(started.all.count, 2, "a waiting resolve is not resolved: it is tried again")
        source.stop()
    }

    final class Started: @unchecked Sendable {
        private let lock = NSLock()
        private var list: [NWConnection] = []
        var all: [NWConnection] { lock.lock(); defer { lock.unlock() }; return list }
        func add(_ c: NWConnection) { lock.lock(); list.append(c); lock.unlock() }
    }

    func testTheRememberedAddressBelongsToItsDaemon() {
        let (store, tokens) = paired()
        let s = session(model: MonitorModel(), store: store, tokens: tokens, sockets: Box([]))
        s.rememberGood("m.ts.net:7424", fingerprint: other)
        XCTAssertNil(store.load()?.lastGood, "a welcome from the daemon paired before")
        s.rememberGood("m.ts.net:7424", fingerprint: fp)
        XCTAssertEqual(store.load()?.lastGood, "m.ts.net:7424")
        // Pairing writes a new record, and unpairing clears it: neither keeps the address.
        store.save(PairedRecord(daemon()))
        XCTAssertNil(store.load()?.lastGood)
    }

    func testARecordWithAnotherFingerprintIsIgnored() {
        let s = FakeSource()
        s.found = [service(fp: other, host: "10.0.0.9", port: 9001)]
        let d = RemoteDiscovery(paired: daemon(), source: s)
        XCTAssertEqual(d.candidates().map(\.host), ["m.local", "m.ts.net"])
        XCTAssertFalse(d.candidates().contains { $0.host == "10.0.0.9" })
        // A match among others is still found.
        s.found.append(service(fp: fp.uppercased(), host: "10.0.0.7", port: 9002))
        XCTAssertEqual(d.candidates().first, Endpoint(host: "10.0.0.7", port: 9002, viaBonjour: true))
    }

    // MARK: last good address

    func testLastGoodGoesFirstAndNothingIsLost() {
        let d = RemoteDiscovery(paired: daemon(), source: nil, lastGood: "m.ts.net:7424")
        XCTAssertEqual(d.candidates().map(\.host), ["m.ts.net", "m.local"])
        let none = RemoteDiscovery(paired: daemon(), source: nil)
        XCTAssertEqual(none.candidates().map(\.host), ["m.local", "m.ts.net"])
        let other = RemoteDiscovery(paired: daemon(), source: nil, lastGood: "m.ts.net:9999")
        XCTAssertEqual(other.candidates().map(\.host), ["m.ts.net", "m.local", "m.ts.net"])
        XCTAssertEqual(d.current()?.host, "m.ts.net")
    }

    func testLastGoodIsRecordedOnWelcomeNotOnFailure() {
        let d = RemoteDiscovery(paired: daemon(), source: nil)
        let got = Box<[String]>([])
        d.onGood { got.value.append($0) }
        _ = d.current()
        d.attemptEnded(welcomed: false)
        XCTAssertEqual(got.value, [])
        _ = d.current()
        d.attemptEnded(welcomed: true)
        XCTAssertEqual(got.value, ["m.ts.net:7424"])
    }

    func testSessionStoresLastGoodAndStoreRoundTripsIt() {
        let name = "remote-tests-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: name)!
        defer { defaults.removePersistentDomain(forName: name) }
        let store = DefaultsPairedStore(defaults: defaults)
        var r = PairedRecord(daemon())
        r.lastGood = "m.ts.net:7424"
        store.save(r)
        XCTAssertEqual(store.load()?.lastGood, "m.ts.net:7424")
    }

    func testStatusWords() {
        XCTAssertEqual(LinkStatus.unreachable(instance: "studio", tried: ["a", "b"]), "Can't reach studio (tried a, b)")
        XCTAssertEqual(LinkStatus.revoked, "Revoked on the daemon: pair again")
    }

    // MARK: the paired store

    func testDefaultsStoreRoundTripsAndHoldsNoToken() {
        let name = "remote-tests-\(UUID().uuidString)"
        let defaults = UserDefaults(suiteName: name)!
        defer { defaults.removePersistentDomain(forName: name) }
        let store = DefaultsPairedStore(defaults: defaults)
        XCTAssertNil(store.load())
        let r = PairedRecord(daemon())
        store.save(r)
        XCTAssertEqual(store.load(), r)
        XCTAssertFalse(String(describing: defaults.dictionary(forKey: DefaultsPairedStore.key) ?? [:]).contains("tok"))
        store.clear()
        XCTAssertNil(store.load())
    }

    // MARK: the session

    func session(
        model: MonitorModel, store: MemoryPairedStore, tokens: MemoryTokenStore, source: ServiceSource? = nil,
        sockets: Box<[RemoteFakeSocket]>, configure: @escaping (RemoteFakeSocket) -> Void = { _ in }
    ) -> RemoteSession {
        var t = ConnectionTiming()
        t.policy = ReconnectPolicy(scale: 0.01)
        t.watchEvery = 0.02
        t.pingEvery = 0.05
        return RemoteSession(model: model, store: store, tokens: tokens, source: source, timing: t, makeSocket: { _ in
            let s = RemoteFakeSocket()
            configure(s)
            sockets.value.append(s)
            return s
        })
    }

    final class Box<T> { var value: T; init(_ v: T) { value = v } }

    func paired() -> (MemoryPairedStore, MemoryTokenStore) {
        let tokens = MemoryTokenStore()
        tokens.setToken("tok", forFingerprint: fp)
        return (MemoryPairedStore(PairedRecord(daemon())), tokens)
    }

    func testA401ClearsThePairingAndReturnsToThePairingScreen() async throws {
        let model = MonitorModel()
        let (store, tokens) = paired()
        let sockets = Box<[RemoteFakeSocket]>([])
        let s = session(model: model, store: store, tokens: tokens, sockets: sockets) { $0.failAtOnce = true; $0.refusal = 401 }
        XCTAssertEqual(s.state, .paired)
        s.activate()
        await waitUntil("unpaired") { s.state == .unpaired }
        XCTAssertNil(store.load())
        XCTAssertNil(tokens.token(forFingerprint: fp), "the token goes too")
        XCTAssertNil(model.linkStatus)
        XCTAssertEqual(sockets.value.count, 1, "it does not retry a revoked token")
    }

    func testAnOtherFailureKeepsThePairingAndWalksTheHosts() async throws {
        let model = MonitorModel()
        let (store, tokens) = paired()
        let sockets = Box<[RemoteFakeSocket]>([])
        let s = session(model: model, store: store, tokens: tokens, sockets: sockets) { $0.failAtOnce = true }
        s.activate()
        await waitUntil("three sockets") { sockets.value.count >= 3 }
        s.deactivate()
        XCTAssertEqual(s.state, .paired)
        XCTAssertNotNil(store.load())
        let hosts = sockets.value.prefix(3).map { $0.opened?.host }
        XCTAssertEqual(hosts, ["m.local", "m.ts.net", "m.local"])
    }

    func testReturningToTheForegroundResumesFromTheLastSequenceNumber() async throws {
        let model = MonitorModel()
        let (store, tokens) = paired()
        let sockets = Box<[RemoteFakeSocket]>([])
        let src = FakeSource()
        src.found = [service(fp: fp, host: "192.168.1.5", port: 9001)]
        let s = session(model: model, store: store, tokens: tokens, source: src, sockets: sockets)
        s.activate()
        await waitUntil("the first socket") { sockets.value.count == 1 }
        XCTAssertEqual(sockets.value[0].opened, DaemonInfo(port: 9001, host: "192.168.1.5"))
        XCTAssertTrue(model.linkStatus?.hasPrefix("Looking for MASON on") ?? false, model.linkStatus ?? "nil")
        sockets.value[0].push(try welcomeJSON())
        await waitUntil("connected") { model.connected }
        XCTAssertEqual(model.linkStatus, "Reached through 192.168.1.5")
        model.lastSeq = 41
        s.deactivate()
        XCTAssertTrue(sockets.value[0].closed)
        XCTAssertFalse(model.connected)
        s.activate()
        await waitUntil("a second socket") { sockets.value.count == 2 }
        await waitUntil("hello") { !sockets.value[1].sent.isEmpty }
        XCTAssertTrue(sockets.value[1].sent[0].contains("\"lastSeq\":\"41\""), sockets.value[1].sent[0])
        XCTAssertEqual(sockets.value.count, 2, "one connection, not two loops")
        s.deactivate()
    }

    func testNothingPairedStaysUnpairedAndOpensNoSocket() async throws {
        let model = MonitorModel()
        let sockets = Box<[RemoteFakeSocket]>([])
        let s = session(model: model, store: MemoryPairedStore(), tokens: MemoryTokenStore(), sockets: sockets)
        XCTAssertEqual(s.state, .unpaired)
        s.activate()
        XCTAssertEqual(s.state, .unpaired)
        XCTAssertTrue(sockets.value.isEmpty)
    }

    func testLinkStatusWords() {
        XCTAssertEqual(LinkStatus.looking(instance: "MASON on studio"), "Looking for MASON on studio…")
        XCTAssertEqual(LinkStatus.reached(host: "studio.local"), "Reached through studio.local")
        XCTAssertEqual(Reach.urlHost("fe80::1"), "[fe80::1]")
        XCTAssertEqual(Reach.urlHost("m.local"), "m.local")
    }
}
