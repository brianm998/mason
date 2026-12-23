// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import SwiftProtobuf

/// The rules of the Provider settings dialog (task #3314), kept here so the Compose monitor can
/// mirror them: the row order, names, dropdown entries, read-only effort and override text, and
/// the lines of the two ? popovers.
public struct ProviderTierGroup: Equatable, Sendable, Identifiable {
    public var id: String { heading }
    /// "deep", "light", "strong", "diagnose" or "repeat diagnose".
    public var heading: String
    public var rows: [Mason_V1_ProviderModelRow]
    public static func == (a: Self, b: Self) -> Bool { a.heading == b.heading && a.rows == b.rows }
}

/// One entry of a row's model dropdown.
public struct ProviderModelChoice: Equatable, Sendable, Identifiable {
    public var id: String { kind + ":" + model }
    /// "model" (the adapter's own), "cli-default" or "built-in".
    public var kind: String
    /// What `SetTierModel` carries: empty for the CLI default and the built-in table.
    public var model: String
    public var title: String
}

public enum ProviderSettings {
    public static let tierOrder = ["deep", "light", "strong"]
    public static let levelOrder = ["low", "medium", "high"]
    public static let diagnoseRows = ["diagnose", "repeat_diagnose"]

    /// Decodes `GET /providers/<name>/models` (proto3 JSON); nil when it is not one.
    public static func decode(_ json: String) -> Mason_V1_ProviderModelsView? {
        var o = JSONDecodingOptions()
        o.ignoreUnknownFields = true
        return try? Mason_V1_ProviderModelsView(jsonString: json, options: o)
    }

    /// MASON's name for a cell: "deep · low", "diagnose", "repeat diagnose".
    public static func rowTitle(_ r: Mason_V1_ProviderModelRow) -> String {
        let tier = r.tier.replacingOccurrences(of: "_", with: " ")
        return r.level.isEmpty ? tier : "\(tier) · \(r.level)"
    }

    /// The rows grouped deep, light, strong (levels low to high), then diagnose, repeat diagnose.
    public static func groups(_ rows: [Mason_V1_ProviderModelRow]) -> [ProviderTierGroup] {
        func lvl(_ r: Mason_V1_ProviderModelRow) -> Int { levelOrder.firstIndex(of: r.level) ?? levelOrder.count }
        var out: [ProviderTierGroup] = []
        for t in tierOrder {
            let rs = rows.filter { $0.tier == t }.sorted { lvl($0) < lvl($1) }
            if !rs.isEmpty { out.append(ProviderTierGroup(heading: t, rows: rs)) }
        }
        for d in diagnoseRows {
            let rs = rows.filter { $0.tier == d }
            if !rs.isEmpty { out.append(ProviderTierGroup(heading: d.replacingOccurrences(of: "_", with: " "), rows: rs)) }
        }
        return out
    }

    /// The dropdown of a row: the adapter's models strongest first (the daemon's order, its "CLI
    /// default" entry last), then "Built-in (<model>)" putting the cell back to the built-in table.
    public static func choices(_ view: Mason_V1_ProviderModelsView, for row: Mason_V1_ProviderModelRow) -> [ProviderModelChoice] {
        var out = view.models.map {
            ProviderModelChoice(kind: $0.cliDefault ? "cli-default" : "model", model: $0.model, title: $0.name.isEmpty ? $0.model : $0.name)
        }
        let builtin = row.source == "built-in" ? (row.model.isEmpty ? "CLI default" : row.model) : nil
        out.append(ProviderModelChoice(kind: "built-in", model: "", title: builtin.map { "Built-in (\($0))" } ?? "Built-in"))
        return out
    }

    /// The entry showing the model in use: the one whose model the row has (empty: CLI default,
    /// else the built-in entry).
    public static func selected(_ choices: [ProviderModelChoice], row: Mason_V1_ProviderModelRow) -> ProviderModelChoice? {
        if row.model.isEmpty {
            return choices.first { $0.kind == "cli-default" } ?? choices.first { $0.kind == "built-in" }
        }
        return choices.first { $0.kind == "model" && $0.model == row.model } ?? choices.first { $0.kind == "built-in" }
    }

    /// Effort, read-only beside the model; nil when none is passed.
    public static func effortText(_ r: Mason_V1_ProviderModelRow) -> String? {
        r.effort.isEmpty ? nil : "effort: \(r.effort)"
    }

    /// "project star: sonnet" for a project's own override of the cell, with its effort when it has one.
    public static func overrideText(_ o: Mason_V1_ProviderModelOverride) -> String {
        let m = o.model.isEmpty ? "CLI default" : o.model
        return "project \(o.project): " + m + (o.effort.isEmpty ? "" : " (effort \(o.effort))")
    }

    /// The popover of the left ?: where the tier is used, and its last seven days.
    public static func tierLines(_ r: Mason_V1_ProviderModelRow) -> [String] {
        var out: [String] = []
        let steps = r.uses.filter { $0.kind == "step" }
        var byProject: [String: [String]] = [:]
        for u in steps { byProject[u.project, default: []].append(u.name) }
        for p in byProject.keys.sorted() { out.append("\(p): " + (byProject[p] ?? []).joined(separator: ", ")) }
        for u in r.uses where u.kind != "step" {
            out.append(u.description_p.isEmpty ? u.name : "\(u.name): \(u.description_p)")
        }
        if r.uses.isEmpty { out.append("Not used by any step or internal session.") }
        out.append(usageLine(r))
        return out
    }

    /// "Last 7 days: 12 sessions, 8 tasks, 1.2M tokens, 34% of this adapter's sessions".
    public static func usageLine(_ r: Mason_V1_ProviderModelRow) -> String {
        guard r.hasLast7Days, r.last7Days.sessions > 0 else { return "Last 7 days: no sessions" }
        let u = r.last7Days
        return "Last 7 days: \(u.sessions) sessions, \(u.tasks) tasks, \(tokens(u.tokens)) tokens, "
            + "\(Int((u.share * 100).rounded()))% of this adapter's sessions"
    }

    /// The option of the model a row uses, if the adapter lists it.
    public static func option(_ view: Mason_V1_ProviderModelsView, model: String) -> Mason_V1_ProviderModelOption? {
        view.models.first { $0.model == model && !$0.cliDefault } ?? (model.isEmpty ? view.models.first { $0.cliDefault } : nil)
    }

    /// The popover of the right ?: the model's description, context window, tokens, share and
    /// average tokens per session, then the adapter's other models for comparison.
    public static func modelLines(_ view: Mason_V1_ProviderModelsView, model: String) -> [String] {
        guard let o = option(view, model: model) else {
            return [model.isEmpty ? "The adapter's CLI picks the model." : "\(model): no facts known."]
        }
        var out: [String] = []
        if !o.description_p.isEmpty { out.append(o.description_p) }
        if o.contextWindow > 0 { out.append("Context window: \(tokens(o.contextWindow)) tokens") }
        out.append(weekLine(o))
        let others = view.models.filter { $0.model != o.model || $0.cliDefault != o.cliDefault }
            .filter { $0.hasWeek && $0.week.sessions > 0 }
        if !others.isEmpty {
            out.append("Other \(view.adapter) models, last 7 days:")
            for x in others { out.append("\(x.name): " + weekLine(x, short: true)) }
        }
        return out
    }

    static func weekLine(_ o: Mason_V1_ProviderModelOption, short: Bool = false) -> String {
        guard o.hasWeek, o.week.sessions > 0 else { return short ? "no sessions" : "No sessions in 7 days" }
        let w = o.week
        let total = (w.hasInput_p ? w.input : 0) + (w.hasOutput_p ? w.output : 0)
        var parts = ["\(w.sessions) sessions"]
        if total > 0 { parts.append("\(tokens(total)) tokens") }
        parts.append("\(Int(w.sharePercent.rounded()))% of tokens")
        if w.avgTokensPerSession > 0 { parts.append("\(tokens(w.avgTokensPerSession)) per session") }
        return (short ? "" : "Last 7 days: ") + parts.joined(separator: ", ")
    }

    /// 1,234 -> "1.2k", 5,600,000 -> "5.6M".
    public static func tokens(_ n: UInt64) -> String {
        if n >= 1_000_000 { return String(format: "%.1fM", Double(n) / 1_000_000) }
        if n >= 1_000 { return String(format: "%.1fk", Double(n) / 1_000) }
        return "\(n)"
    }

    /// The note of a `SetTierModel` answer (`{"note": ...}`): set when the choice dropped the effort.
    public static func note(_ json: String) -> String? {
        guard let d = json.data(using: .utf8), let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any],
              let n = o["note"] as? String, !n.isEmpty else { return nil }
        return n
    }
}

extension MonitorModel {
    /// Open the Provider settings dialog on the first account in priority order and ask for each
    /// account's model view.
    public func openProviderSettings() {
        guard canAct else { return }
        providerSettingsOpen = true
        providerModelNote = nil
        let names = ProviderCards.ordered(usage?.providers ?? [], now: daemonNow()).map(\.name)
        if !names.contains(providerSettingsAccount) { providerSettingsAccount = names.first ?? "" }
        refreshProviderModels()
    }

    public func closeProviderSettings() { providerSettingsOpen = false }

    /// Ask for every account's mapping (reads: not tracked as pending).
    public func refreshProviderModels() {
        for p in usage?.providers ?? [] { raw("GET", "/providers/\(p.name)/models", id: "prov-models:\(p.name)") }
    }

    /// Choose a model for one cell of an adapter's mapping (shared by all its accounts); an empty
    /// `model` puts the cell back to the built-in table.
    public func setTierModel(adapter: String, tier: String, level: String, model: String) {
        guard canAct else { return }
        providerModelNote = nil
        send(.with { $0.setTierModel = .with { $0.adapter = adapter; $0.tier = tier; $0.level = level; $0.model = model } })
    }

    /// Change the name an account is shown under (empty clears it).
    public func setProviderLabel(_ name: String, _ label: String) {
        guard canAct else { return }
        send(.with { $0.setProviderLabel = .with { $0.name = name; $0.label = label } })
    }

    /// The pending key of one cell's dropdown.
    nonisolated public static func tierCellName(adapter: String, tier: String, level: String) -> String { "\(adapter)/\(tier)/\(level)" }

    /// The link of a project override: close the dialog and open that project's settings.
    public func openProjectSettings(_ p: String) {
        providerSettingsOpen = false
        project = p
        subscribe?()
        go(.settings)
    }

    func handleProviderModels(_ r: Mason_V1_CommandResult) {
        if r.id.hasPrefix("prov-models:") {
            let name = String(r.id.dropFirst("prov-models:".count))
            if r.ok, let v = ProviderSettings.decode(r.json) { providerModels[name] = v }
            return
        }
        // Answers of SetTierModel / SetProviderLabel (ids "act:<action>:<kind>:<name>:<n>").
        guard r.id.hasPrefix("act:set_tier_model:") || r.id.hasPrefix("act:set_provider_label:"), r.ok else { return }
        if r.id.hasPrefix("act:set_tier_model:") { providerModelNote = ProviderSettings.note(r.json) }
        refreshProviderModels()
    }
}
