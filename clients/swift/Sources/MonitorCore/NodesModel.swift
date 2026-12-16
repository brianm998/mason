// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// Running work on other Macs (`docs/nodes.md`). Two views of the same feature:
/// on a Mac that serves as a node, the owner's switch ("Accept work from other Macs"), which is the
/// working-hours control and so takes one click; on a coordinator, the nodes it is paired with and
/// whether each takes work. Both come from the daemon's own routes (`GET /node/status`,
/// `GET /nodes`), read again every few seconds while Home is on screen.

/// `GET /node/status` of this Mac's own daemon.
public struct NodeSelf: Equatable, Sendable {
    /// `[node] serve = true`: only then is there a switch to show.
    public var serving = false
    public var switchOn = false
    /// Why a node that is on takes no work now ("too hot: die 96 °C"); `nil` when it takes work.
    public var whyNot: String?
    public var running = 0
    public var maxJobs = 0
    public var coordinators: [String] = []

    public init() {}

    public init(json: String) {
        guard let data = json.data(using: .utf8),
              let v = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return }
        serving = v["serving"] as? Bool ?? false
        switchOn = (v["switch"] as? [String: Any])?["on"] as? Bool ?? false
        if let w = v["why_not"] as? String, !w.isEmpty { whyNot = w }
        let jobs = v["jobs"] as? [String: Any]
        running = (jobs?["running"] as? NSNumber)?.intValue ?? 0
        maxJobs = (jobs?["max"] as? NSNumber)?.intValue ?? 0
        coordinators = (v["coordinators"] as? [[String: Any]] ?? []).compactMap { $0["name"] as? String }
    }

    /// The line under the switch: what the node is doing, or why it is not taking work.
    public var status: String {
        if !switchOn {
            return running > 0
                ? "Off. \(running) job\(running == 1 ? "" : "s") still running here will finish."
                : "Off: nothing from other Macs runs here."
        }
        if let w = whyNot { return "On, but not taking work now: \(w)." }
        return running > 0 ? "On. \(running) of \(maxJobs) jobs running." : "On: taking work from other Macs."
    }
}

/// One node of a coordinator, from `GET /nodes`.
public struct NodeRow: Equatable, Sendable, Identifiable {
    public var id: String { nid.isEmpty ? name : nid }
    public var name = ""
    public var nid = ""
    public var paired = false
    public var usable = false
    /// "accepting", "not accepting (the owner turned remote work off)", "lost (6 polls …)", …
    public var state = ""
    public var cpuPct: Int?
    public var dieC: Int?
    public var running = 0
    public var maxJobs = 0
    /// The node's CPU ceiling for other work (`max_other_cpu_pct`, 1 to 100) and swap ceiling
    /// (`max_swap_used_gb`, 0 to 100000; 0 = not checked), as the coordinator sends them. 0 = not told.
    public var maxOtherCpuPct = 0
    public var maxSwapUsedGb = -1
    /// Where this node's update to the coordinator's runtime stands: "up to date", "building for arm64",
    /// "installed; taking over now, 2 running jobs carry on", "failed (…)", "will update when it returns". Empty when unknown.
    public var update = ""
    /// A word to key on: `up-to-date`, `building`, `sending`, `sent`, `installing`, `failed`, `pending`, `queued`.
    public var updateState = ""

    public init() {}

    public init(json v: [String: Any]) {
        update = v["update"] as? String ?? ""
        updateState = v["update_state"] as? String ?? ""
        name = v["name"] as? String ?? "?"
        nid = v["nid"] as? String ?? ""
        paired = v["paired"] as? Bool ?? false
        usable = v["usable"] as? Bool ?? false
        state = v["state"] as? String ?? ""
        cpuPct = (v["cpu_pct"] as? NSNumber)?.intValue
        dieC = ((v["thermal"] as? [String: Any])?["die_c"] as? NSNumber).map { Int($0.doubleValue.rounded()) }
        let jobs = v["jobs"] as? [String: Any]
        running = (jobs?["running"] as? NSNumber)?.intValue ?? 0
        maxJobs = (jobs?["max"] as? NSNumber)?.intValue ?? 0
        let settings = v["settings"] as? [String: Any]
        maxOtherCpuPct = (settings?["max_other_cpu_pct"] as? NSNumber)?.intValue ?? 0
        maxSwapUsedGb = (settings?["max_swap_used_gb"] as? NSNumber)?.intValue ?? -1
    }

    /// The ranges `daemon.toml` allows for the ceilings.
    public static let cpuRange = 1...100
    public static let swapRange = 0...100_000

    /// Whether the card offers the ceilings: a paired node that sent its settings.
    public var canSetCeilings: Bool { paired && maxOtherCpuPct > 0 }

    /// "2 of 2": the jobs running out of the limit, for the card's corner.
    public var jobsOfLimit: String { "\(running) of \(maxJobs)" }

    /// A node's row for a host card, or `nil` for this Mac, GitHub and anything not paired.
    public static func forHost(_ h: HostView, in s: NodesSnapshot?) -> NodeRow? {
        guard h.kind == "node" else { return nil }
        return s?.nodes.first { $0.name == h.name && $0.paired }
    }

    /// A paired node whose runtime is not the coordinator's and is not already on its way: the row
    /// offers "Update now" (`POST /nodes/update`).
    public var canUpdateNow: Bool {
        paired && ["failed", "pending", "queued"].contains(updateState)
    }

    /// The most jobs the node takes at once that the owner can change: 1 to 64, as `daemon.toml` allows.
    public static let jobsRange = 1...64

    /// Whether the row offers the jobs control: a paired node that has told its limit.
    public var canSetJobs: Bool { paired && maxJobs > 0 }

    /// The limit one step up or down from what the node uses now, `nil` at the ends of the range.
    public func steppedJobs(by delta: Int) -> Int? {
        let n = maxJobs + delta
        return NodeRow.jobsRange.contains(n) && canSetJobs ? n : nil
    }

    /// Said under the row when the limit is under the jobs running: they carry on, new ones wait.
    public var lowerThanRunning: String? {
        guard canSetJobs, running > maxJobs else { return nil }
        return "\(running) jobs are running, more than the \(maxJobs) it takes now: they carry on, and new jobs wait until fewer run."
    }

    /// "CPU 23%, 61 °C, 1 of 4 jobs" for a node that answered.
    public var load: String {
        var parts: [String] = []
        if let c = cpuPct { parts.append("CPU \(c)%") }
        if let d = dieC { parts.append("\(d) °C") }
        if maxJobs > 0 { parts.append("\(running) of \(maxJobs) jobs") }
        return parts.joined(separator: ", ")
    }
}

/// `GET /nodes`.
public struct NodesSnapshot: Equatable, Sendable {
    /// `[nodes] enabled`: runs may go to nodes.
    public var enabled = false
    public var prefer = "nodes"
    public var nodes: [NodeRow] = []

    public init() {}

    public init(json: String) {
        guard let data = json.data(using: .utf8),
              let v = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return }
        enabled = v["enabled"] as? Bool ?? false
        prefer = v["prefer"] as? String ?? "nodes"
        nodes = (v["nodes"] as? [[String: Any]] ?? []).map { NodeRow(json: $0) }
    }

    /// Show the section when there is something to say: a node paired or found, or nodes turned on.
    public var worthShowing: Bool { enabled || !nodes.isEmpty }

    /// "2 of 3 nodes taking work".
    public var header: String {
        let paired = nodes.filter { $0.paired }
        let usable = paired.filter { $0.usable }.count
        if paired.isEmpty { return enabled ? "No node is paired." : "No node is paired; nodes are off." }
        return "\(usable) of \(paired.count) node\(paired.count == 1 ? "" : "s") taking work" + (enabled ? "" : " (nodes are off)")
    }
}

extension NodesSnapshot {
    /// What the update banner adds under "Update masond": how the paired nodes stand, or `nil`
    /// when there is nothing to say (no node is paired, or the daemon did not report updates).
    /// "2 nodes up to date", "marmot: building for arm64", "marmot: failed (the node said no)".
    public var updateSummary: String? {
        let rows = nodes.filter { $0.paired && !$0.updateState.isEmpty }
        if rows.isEmpty { return nil }
        let behind = rows.filter { $0.updateState != "up-to-date" }
        if behind.isEmpty { return "\(rows.count) node\(rows.count == 1 ? "" : "s") up to date" }
        return behind.map { "\($0.name): \($0.update)" }.joined(separator: "; ")
    }
}

extension MonitorModel {
    /// Send the coordinator's runtime to one node (`name`), or to every node (`nil`), now. The answer
    /// reloads the list, which shows how each goes.
    public func updateNode(_ name: String?) {
        let body: String
        if let name {
            let data = try? JSONSerialization.data(withJSONObject: ["name": name], options: [.sortedKeys])
            body = data.flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
        } else {
            body = "{\"all\":true}"
        }
        raw("POST", "/nodes/update", json: body, id: "node-update")
    }

    /// Change how many jobs the node called `name` takes at once (`POST /nodes/settings`). The answer
    /// says what was saved ("saved; marmot takes up to 12 from its next poll") and reloads the list.
    public func setNodeMaxJobs(_ name: String, _ n: Int) {
        guard NodeRow.jobsRange.contains(n) else { return }
        let data = try? JSONSerialization.data(withJSONObject: ["name": name, "max_jobs": n] as [String: Any], options: [.sortedKeys])
        let body = data.flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
        raw("POST", "/nodes/settings", json: body, id: "node-max-jobs:\(name)")
    }

    /// Change one of a node's ceilings (`POST /nodes/settings`): `max_other_cpu_pct` or `max_swap_used_gb`.
    /// A value outside the range `daemon.toml` allows is not sent.
    public func setNodeCeiling(_ name: String, key: String, _ n: Int) {
        let range: ClosedRange<Int>
        switch key {
        case "max_other_cpu_pct": range = NodeRow.cpuRange
        case "max_swap_used_gb": range = NodeRow.swapRange
        default: return
        }
        guard range.contains(n) else { return }
        let data = try? JSONSerialization.data(withJSONObject: ["name": name, key: n] as [String: Any], options: [.sortedKeys])
        let body = data.flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
        raw("POST", "/nodes/settings", json: body, id: "node-setting:\(name)")
    }

    /// One step of the control: `delta` jobs more or fewer than the node takes now.
    public func stepNodeMaxJobs(_ name: String, by delta: Int) {
        guard let row = nodes?.nodes.first(where: { $0.name == name }),
              let next = row.steppedJobs(by: delta) else { return }
        setNodeMaxJobs(name, next)
    }

    /// What the daemon said to a change of a node's limit: the note of the reply, or its refusal.
    func nodeJobsAnswered(_ r: Mason_V1_CommandResult) {
        let name = String(r.id.drop(while: { $0 != ":" }).dropFirst())
        if r.ok {
            let v = (try? JSONSerialization.jsonObject(with: Data(r.json.utf8))) as? [String: Any]
            let note = v?["note"] as? String
            nodeNotices[name] = note ?? "saved"
            loadNodes()
        } else {
            nodeNotices[name] = r.error
        }
    }

    /// Ask for both views; each answer lands in `nodeSelf` and `nodes`.
    public func loadNodes() {
        raw("GET", "/node/status", id: "node-self")
        raw("GET", "/nodes", id: "nodes")
    }

    /// The owner's switch. The answer reloads both views.
    public func setNodeAccept(_ on: Bool) {
        raw("POST", "/node/accept", json: on ? "{\"on\":true}" : "{\"on\":false}", id: "node-accept")
    }

    /// Whether this coordinator sends runs to nodes (`[nodes] enabled`).
    public func setNodesUse(_ on: Bool) {
        raw("POST", "/nodes/use", json: on ? "{\"on\":true}" : "{\"on\":false}", id: "nodes-use")
    }
}
