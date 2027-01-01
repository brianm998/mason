// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import SwiftProtobuf

final class WelcomeBox { var value = false }

/// When a frame last arrived, readable from any thread. The receive task records it as soon as a frame
/// is read, before the main actor has applied anything, so a busy main thread never looks like a silent daemon.
final class Liveness: @unchecked Sendable {
    private let lock = NSLock()
    private var last: Date
    init(_ now: Date = Date()) { last = now }
    func record(_ now: Date) { lock.lock(); last = now; lock.unlock() }
    func silence(since now: Date) -> TimeInterval { lock.lock(); defer { lock.unlock() }; return now.timeIntervalSince(last) }
}

/// Turns one text frame into a message. Runs off the main thread, so it must not touch the model.
public typealias MessageDecoder = @Sendable (String) -> Mason_V1_ServerMessage?

/// Carries a value that is only ever used from one place at a time across a task boundary.
struct UncheckedBox<T>: @unchecked Sendable { let value: T }

extension MonitorConnection {
    /// The JSON (proto3 mapping) decoder, tolerant of fields this build does not know.
    public static let jsonDecoder: MessageDecoder = { text in
        var opts = JSONDecodingOptions()
        opts.ignoreUnknownFields = true
        return try? Mason_V1_ServerMessage(jsonString: text, options: opts)
    }
}

/// The monitor's one WebSocket to `masond`. It says hello with the last
/// sequence number it saw, so a reconnect costs only what was missed, and it
/// reconnects by itself: 1, 2, 4, 8 seconds, then every 10, re-reading
/// `daemon.json` each time, so a restarted daemon is found on its new port.
/// A changed pid or start time, or 15 seconds of silence, also reconnects. The protocol is the JSON
/// encoding (the proto3 mapping), spoken with the generated types.
@MainActor
public final class MonitorConnection {
    enum Down: Error { case noDaemon, restarted, stalled }

    private let model: MonitorModel
    private let discover: () -> DaemonInfo?
    private let makeSocket: () -> MonitorSocket
    private let decode: MessageDecoder
    private var timing: ConnectionTiming
    private var socket: MonitorSocket?
    /// The newest write on `socket`; the next one waits for it, so messages go out in order.
    private var lastWrite: Task<Void, Never>?
    private var running = false
    private var nextId = 1
    let liveness = Liveness()
    private var pings: UInt64 = 0
    /// Bumped by every `start`, so a loop left over from before a `stop` ends instead of racing the new one.
    private var generation = 0
    private let onAttemptEnd: ((Bool) -> Void)?
    private let onRefused: ((Int) -> Void)?

    /// `discover` is asked again after every failure and while connected, so a
    /// restarted daemon is found wherever it now listens.
    public init(
        model: MonitorModel,
        discover: @escaping () -> DaemonInfo?,
        timing: ConnectionTiming = ConnectionTiming(),
        makeSocket: (() -> MonitorSocket)? = nil,
        decode: MessageDecoder? = nil,
        onAttemptEnd: ((Bool) -> Void)? = nil,
        onRefused: ((Int) -> Void)? = nil
    ) {
        self.onAttemptEnd = onAttemptEnd
        self.onRefused = onRefused
        self.decode = decode ?? MonitorConnection.jsonDecoder
        self.model = model
        self.discover = discover
        self.timing = timing
        self.makeSocket = makeSocket ?? { URLSessionSocket() }
        model.sender = { [weak self] c in self?.send(command: c) }
        if model.attachments.transport == nil {
            let find = UncheckedBox(value: discover)
            model.attachments.transport = LoopbackAttachmentTransport(actor: model.identity) { find.value() }
        }
        model.subscribe = { [weak self] in self?.sendSubscription() }
    }

    /// A fixed port, for callers that were given one.
    public convenience init(model: MonitorModel, port: UInt16) {
        self.init(model: model, discover: { DaemonInfo(port: port) })
    }

    public func start() {
        guard !running else { return }
        running = true
        generation += 1
        let g = generation
        Task { await self.loop(g) }
    }

    public func stop() {
        running = false
        socket?.close()
    }

    /// The app went to the background: drop the socket (iOS would anyway) and show it as down.
    /// `start()` on return says hello with the last sequence number again.
    public func suspend() {
        stop()
        model.connected = false
        model.reconnecting = true
    }

    private func loop(_ g: Int) async {
        while running, g == generation {
            var welcomed = false
            do {
                try await session(welcomed: &welcomed)
            } catch {
                // The daemon answered and refused this monitor: "too old", never "daemon down" (#2547).
                if g == generation, running, onRefused == nil, let code = socket?.refusal, MonitorModel.isClientRefusal(code) {
                    model.refused(code)
                } else if g == generation, running {
                    // Down for any reason: show "reconnecting", not an error.
                    model.disconnected()
                }
            }
            guard running, g == generation else { break }
            onAttemptEnd?(welcomed)
            if let code = socket?.refusal, code == 401 {
                // The daemon no longer knows this token: stop retrying and say so.
                running = false
                onRefused?(code)
                break
            }
            if welcomed { timing.policy.reset() }
            var pause = timing.policy.nextPause()
            // A planned restart: try once right when the daemon is due back.
            if let wait = model.restartRetryWait(now: Date()), wait < pause { pause = wait }
            try? await Task.sleep(nanoseconds: UInt64(pause * 1_000_000_000))
        }
    }

    /// One connection, from open to the first failure. Returns by throwing.
    private func session(welcomed: inout Bool) async throws {
        guard let info = await findDaemon() else { throw Down.noDaemon }
        model.daemonIsRemote = info.host != nil
        let s = makeSocket()
        socket = s
        lastWrite = nil
        s.open(info: info)
        defer { s.close() }
        let box = WelcomeBox()
        // Closing the socket ends whatever the attempt is waiting on, the hello included.
        let delay = timing.attemptDelay
        let limit = timing.attemptLimit.map { seconds in
            Task {
                do { try await delay(seconds) } catch { return }
                if !box.value { s.close() }
            }
        }
        defer { limit?.cancel() }
        try await hello(s)
        sendSubscription()
        liveness.record(timing.clock())
        let decode = self.decode
        let timing = self.timing
        let liveness = self.liveness
        do {
            try await withThrowingTaskGroup(of: Void.self) { g in
                // Reading and decoding run off the main actor; only the finished message comes back.
                g.addTask {
                    while true {
                        let text = try await s.receive()
                        liveness.record(timing.clock())
                        await self.deliver(decode(text), welcome: box)
                    }
                }
                // The daemon.json read is file I/O, so it also runs off the main actor.
                g.addTask {
                    var lastPing = Date()
                    let tick = min(timing.watchEvery, timing.pingEvery)
                    while true {
                        try await Task.sleep(nanoseconds: UInt64(tick * 1_000_000_000))
                        let now = await self.findDaemon()
                        if let ping = try await self.watch(info: info, now: now, lastPing: lastPing) {
                            lastPing = Date()
                            try await s.send(ping)
                        }
                    }
                }
                defer { s.close() }
                do { try await g.next() } catch { s.close(); g.cancelAll(); throw error }
            }
        } catch {
            welcomed = box.value
            throw error
        }
    }

    /// `discover` on a background thread: it reads `daemon.json`.
    private func findDaemon() async -> DaemonInfo? {
        let d = UncheckedBox(value: discover)
        return await Task.detached { d.value() }.value
    }

    /// A decoded message (nil when the frame did not decode) arrives on the main actor, in order.
    private func deliver(_ msg: Mason_V1_ServerMessage?, welcome: WelcomeBox) {
        guard let msg else { return }
        if case .welcome? = msg.body { welcome.value = true }
        model.apply(msg)
    }

    /// One watch tick on the main actor: throws when the daemon restarted or went quiet;
    /// returns the text of a ping when one is due.
    func watch(info: DaemonInfo, now: DaemonInfo?, lastPing: Date) throws -> String? {
        if let now, info.pid != nil || info.startedMs != nil, now.replaces(info) { throw Down.restarted }
        if liveness.silence(since: timing.clock()) > timing.stallAfter { throw Down.stalled }
        guard timing.clock().timeIntervalSince(lastPing) >= timing.pingEvery else { return nil }
        pings += 1
        var p = Mason_V1_Ping()
        p.nonce = pings
        var m = Mason_V1_ClientMessage()
        m.ping = p
        return try m.jsonString()
    }

    private func hello(_ t: MonitorSocket) async throws {
        var h = Mason_V1_Hello()
        h.protocol = 2
        h.lastSeq = model.lastSeq
        h.client = "mason-monitor-swiftui"
        h.clientVersion = model.ownVersion
        h.actor = model.identity
        var m = Mason_V1_ClientMessage()
        m.hello = h
        try await t.send(try m.jsonString())
    }

    /// Which views to keep sending, given the page being shown.
    public func sendSubscription() {
        var m = Mason_V1_ClientMessage()
        m.subscribe = Self.subscribe(for: model)
        model.noteAwaited(m.subscribe.views)
        write(m)
    }

    /// What to subscribe to, given the model: a pure read (it sends nothing), so tests can check what would be sent.
    public static func subscribe(for model: MonitorModel) -> Mason_V1_Subscribe {
        var views: [Mason_V1_ViewKind] = [.header, .sidebar, .home, .usage]
        var taskId: UInt64 = 0
        var releaseId: UInt64 = 0
        if !model.visible { views = [.header, .sidebar] }
        else { switch model.page {
        case .task(let id): views.append(.taskDetail); taskId = id
        case .landing, .landingQueue: views.append(.landing)
        case .landed: views.append(.landed)
        case .projects: views.append(contentsOf: [.projects, .landing])
        case .timeline: views.append(.timeline)
        case .hosts: views.append(contentsOf: [.cpuHistory, .diskHistory])
        case .releases: views.append(.releases)
        case .release(let id): views.append(.release); releaseId = id
        case .downloads: views.append(.downloads)
        case .diagnosis: break  // asked for below, with the id
        case .home: views.append(contentsOf: [.landing, .cpuHistory, .diskHistory, .taskGraph])
        case .section("cpu"), .section("disk"): views.append(contentsOf: [.cpuHistory, .diskHistory])
        case .graph: views.append(.taskGraph)
        case .pipeline: views.append(.editor)
        case .health:
            break  // the Health page fetches its own data when it appears
        case .settings:
            break  // so does Settings
        default: break
        } }
        // The sidebar's Releases block needs the releases (of the selected project, or of all) on every page: its row
        // is the way onto the Releases page, so asking only from that page left it unreachable.
        if model.visible, !views.contains(.releases) { views.append(.releases) }
        var s = Mason_V1_Subscribe()
        s.views = views
        s.project = model.project
        s.task = taskId
        s.release = releaseId
        s.editorStep = model.editorStep
        s.cpuSpanMs = model.cpu.span.ms
        s.timelineSpanMs = model.timelineSpanMs
        s.rowBodies = model.search.wantsRowBodies
        s.diskSpanMs = model.disk.span.ms
        s.session = model.ownerSessionDialog ?? 0
        // The pause dialog asks for what it would cover, for its one project, only while it is open.
        if let a = model.testingPauseAsk, model.visible {
            s.views.append(.testingPauseOptions)
            if model.project.isEmpty { s.projects = [a.project] }
        }
        // A diagnosis page, or the Make fixes sheet, asks for that one diagnosis (task 3293).
        if model.visible, let d = model.diagnosisSubscription {
            s.views.append(.diagnosis)
            s.diagnosis = d
        }
        s.downloadsBy = model.downloadsBy
        s.downloadsOther = model.downloadsOther
        // Only the graph page asks for its chosen layout; Home's mini graph always takes `auto`.
        if case .graph = model.page { s.graphLayout = model.taskGraphLayout.rawValue }
        return s
    }

    public func send(command c: Mason_V1_Command) {
        var c = c
        if c.id.isEmpty {
            c.id = "m\(nextId)"
            nextId += 1
        }
        if case .raw(let r)? = c.body, r.path == "/resources" { c.id = "health" }
        if case .raw(let r)? = c.body, r.path == "/health" { c.id = "introspection" }
        if case .raw(let r)? = c.body, r.path == "/announce/claim" { c.id = "announce" }
        var m = Mason_V1_ClientMessage()
        m.command = c
        let id = c.id
        write(m) { [weak self] in self?.model.chatNotSent(command: id) }
    }

    /// `notSent` is called when the message was not handed to the socket: at once without one,
    /// later when the send fails.
    /// Each send starts only when the one before it has ended: two sends started side by side can
    /// reach the socket in either order, and the daemon keeps whichever subscription arrives last (#4635).
    private func write(_ m: Mason_V1_ClientMessage, notSent: (@MainActor () -> Void)? = nil) {
        guard let t = socket, let text = try? m.jsonString() else { notSent?(); return }
        let before = lastWrite
        lastWrite = Task {
            await before?.value
            do { try await t.send(text) } catch { notSent?() }
        }
    }
}
