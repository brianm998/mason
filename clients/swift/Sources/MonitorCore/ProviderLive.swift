// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import Observation

/// A figure drawn as words over an optional bar.
public struct ProviderGauge: Equatable, Sendable {
    public var text: String
    /// 0...1; nil draws no bar (there is nothing to measure it against).
    public var fraction: Double?
    public var caution: Bool

    public init(text: String, fraction: Double?, caution: Bool = false) {
        self.text = text; self.fraction = fraction; self.caution = caution
    }
}

/// The provider's own share of the GPU over the last 10 minutes.
public struct ProviderGpuGraph: Equatable, Sendable {
    public static let spanMs: UInt64 = 600_000
    /// x is the place in the 10 minutes (0 oldest, 1 now), y the percentage; oldest first.
    public var samples: [GraphLayout.Point]
    /// The accessibility label: the current, lowest and highest value.
    public var label: String

    public init?(points: [Mason_V1_ProviderLivePoint], endMs: UInt64) {
        let start = endMs > Self.spanMs ? endMs - Self.spanMs : 0
        let kept = points.filter { $0.hasGpu_p && $0.atMs >= start }
        guard let last = kept.last else { return nil }
        samples = kept.map {
            GraphLayout.Point(x: min(Double($0.atMs - start) / Double(Self.spanMs), 1), y: $0.gpuPercent)
        }
        let values = kept.map(\.gpuPercent)
        label = "GPU over the last 10 minutes: now \(ProviderLiveLines.percent(last.gpuPercent)), "
            + "lowest \(ProviderLiveLines.percent(values.min() ?? 0)), highest \(ProviderLiveLines.percent(values.max() ?? 0))"
    }
}

/// What a local model account's card says in place of the usage windows, as plain values made from
/// `GET /providers/live` (task 4744). A figure the daemon does not give is nil: it has no line.
public struct ProviderLiveLines: Equatable, Sendable {
    public var state: String
    public var failed: Bool
    /// The daemon's sentence on the server's start or stop (task 4779), or nil.
    public var serverNote: String?
    /// The last start or stop failed: the note is drawn as an error.
    public var serverFailed: Bool
    public var graph: ProviderGpuGraph?
    /// The daemon's reason, in the graph's place, when the server's process is not measured.
    public var notMeasured: String?
    public var gpu: String?
    public var shared: String?
    public var cpu: String?
    public var memory: ProviderGauge?
    public var context: ProviderGauge?
    public var speed: String?
    public var waiting: String?

    /// `labels` are the accounts' headings by name, for "shared with".
    public init(_ p: Mason_V1_ProviderLive, labels: [String: String] = [:]) {
        serverFailed = p.canControl && p.serverState == "failed"
        serverNote = p.canControl && !p.serverNote.isEmpty ? p.serverNote : nil
        let ownerStopped = ProviderServerControl.ownerStopped(p)
        failed = serverFailed || (!p.up && !ownerStopped)
        if ownerStopped {
            state = "server stopped"
        } else if !p.up {
            state = "model server not answering: \(p.downReason)"
        } else if p.hasModelLoaded_p && !p.modelLoaded {
            state = "running, model not loaded"
        } else if p.hasRequestsRunning_p {
            let n = p.requestsRunning
            state = n == 0 ? "running, idle" : "running, \(n) request\(n == 1 ? "" : "s")"
        } else {
            state = "running"
        }
        notMeasured = p.notMeasuredReason.isEmpty ? nil : p.notMeasuredReason
        graph = notMeasured == nil ? ProviderGpuGraph(points: p.points, endMs: p.atMs) : nil

        var g: [String] = []
        if p.hasGpu_p { g.append("GPU \(Self.percent(p.gpuPercent))") }
        if p.hasMachineGpu_p { g.append("whole Mac \(Self.percent(p.machineGpuPercent))") }
        gpu = g.isEmpty ? nil : g.joined(separator: " · ")
        shared = p.sharedWith.isEmpty ? nil
            : "shared with \(p.sharedWith.map { labels[$0] ?? $0 }.joined(separator: ", ")), cannot be split"
        cpu = p.hasCpu_p
            ? String(format: "CPU %.1f of %u cores (%@)", p.cpuCoresUsed, p.cores, Self.percent(p.cpuPercent)) : nil

        memory = nil
        if p.hasMemoryUsed_p {
            if p.hasMemoryMax_p && p.memoryMaxBytes > 0 {
                let f = Double(p.memoryUsedBytes) / Double(p.memoryMaxBytes)
                memory = ProviderGauge(text: "memory \(Self.gb(p.memoryUsedBytes)) of \(Self.gb(p.memoryMaxBytes)) GB",
                                       fraction: min(f, 1), caution: f >= 0.85)
            } else {
                memory = ProviderGauge(text: "memory \(Self.gb(p.memoryUsedBytes)) GB", fraction: nil)
            }
        }
        context = nil
        if p.hasContext_p {
            if p.contextLimit > 0 {
                context = ProviderGauge(text: "context \(Self.tokens(p.contextUsed)) of \(Self.tokens(p.contextLimit)) tokens",
                                        fraction: min(Double(p.contextUsed) / Double(p.contextLimit), 1))
            } else {
                context = ProviderGauge(text: "context \(Self.tokens(p.contextUsed)) tokens", fraction: nil)
            }
        }

        var s: [String] = []
        // The last finished stretch, else the server's own average, as `mason provider list` picks.
        if p.hasLastGenerationTps_p { s.append(String(format: "%.0f tok/s writing", p.lastGenerationTps)) }
        else if p.hasGenerationTps_p { s.append(String(format: "%.0f tok/s writing", p.generationTps)) }
        if p.hasLastPromptTps_p { s.append(String(format: "%.0f tok/s reading", p.lastPromptTps)) }
        else if p.hasPromptTps_p { s.append(String(format: "%.0f tok/s reading", p.promptTps)) }
        if p.hasCacheShare_p { s.append("\(Self.percent(p.cacheShare * 100)) of the prompt from cache") }
        speed = s.isEmpty ? nil : s.joined(separator: " · ")

        let w = p.requestsWaiting
        waiting = p.hasRequestsWaiting_p && w > 0 ? "\(w) request\(w == 1 ? "" : "s") waiting" : nil
    }

    static func percent(_ v: Double) -> String { "\(Int(v.rounded()))%" }

    static func gb(_ bytes: UInt64) -> String { String(format: "%.0f", Double(bytes) / Double(1 << 30)) }

    static func tokens(_ n: UInt64) -> String {
        if n < 1000 { return String(n) }
        if n < 999_500 { return String(format: "%.0fk", Double(n) / 1e3) }
        return String(format: "%.1fM", Double(n) / 1e6)
    }
}

/// The server button on the card of an account whose server the owner can stop and start (task
/// 4780), as plain values made from the live row.
public struct ProviderServerControl: Equatable, Sendable {
    public enum Action: Equatable, Sendable {
        case stop, start
        /// Cancels a stop that waits for its sessions.
        case keepRunning
    }

    /// What "Stop server" asks first while sessions are running.
    public struct Ask: Equatable, Sendable {
        public var question: String
        public var whenFinished: String
        public static let now = "Stop now"
        public static let cancel = "Cancel"
    }

    public static let stopHelp = "Frees the model's memory. It starts again at the next login."
    public static let pauseHelp = "No new work; the model stays in memory."

    public var title: String
    /// nil: the button is disabled (the server is starting).
    public var action: Action?
    public var ask: Ask?

    public var help: String? { action == .stop ? Self.stopHelp : nil }

    /// nil when the card has no such button: no row yet, an account MASON cannot control, or a
    /// user who may not act.
    public init?(_ row: Mason_V1_ProviderLive?, canAct: Bool) {
        guard canAct, let row, row.canControl else { return nil }
        switch row.serverState {
        case "running":
            title = "Stop server"; action = .stop
            let n = row.sessionsRunning
            if n > 0 {
                ask = Ask(question: n == 1 ? "1 task is using this model." : "\(n) tasks are using this model.",
                          whenFinished: n == 1 ? "Stop when it has finished" : "Stop when they have finished")
            }
        case "stopped", "failed": title = "Start server"; action = .start
        case "starting": title = "Starting…"
        case "stopping": title = "Keep running"; action = .keepRunning
        default: return nil
        }
    }

    /// Stopped because the owner asked, not because it fell over: the daemon's note says which.
    public static func ownerStopped(_ row: Mason_V1_ProviderLive?) -> Bool {
        guard let row, row.canControl, row.serverState == "stopped" else { return false }
        return row.serverNote.hasPrefix("stopped by the owner")
    }
}

/// One account's latest live row; nil for an account the live view does not list.
@MainActor
@Observable
public final class ProviderLiveSlot {
    public internal(set) var row: Mason_V1_ProviderLive?
}

/// The live view, one observable slot per account, so that an answer redraws only the cards of the
/// accounts it lists: a card reads its own slot and nothing reads them all.
@MainActor
public final class ProviderLiveStore {
    private var slots: [String: ProviderLiveSlot] = [:]

    public func slot(_ name: String) -> ProviderLiveSlot {
        if let s = slots[name] { return s }
        let s = ProviderLiveSlot()
        slots[name] = s
        return s
    }

    func apply(_ view: Mason_V1_ProviderLiveView) {
        let listed = Set(view.providers.map(\.name))
        for p in view.providers {
            let s = slot(p.name)
            if s.row != p { s.row = p }
        }
        for (name, s) in slots where !listed.contains(name) && s.row != nil { s.row = nil }
    }
}
