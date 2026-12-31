// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The wand's Review tab (#2082): the prompt `GET /sessions/review/draft` gave, the owner's
/// edits and choice of account, model and effort, and what `POST /sessions/review` is sent.
/// Nothing is created until the owner presses Start.
public struct ReviewPopup: Equatable, Sendable {
    public var prompt = ""
    public var account = ""
    /// "" is the account's default model / effort.
    public var model = ""
    public var effort = ""
    /// The id of a review chat that is already open (the tab offers to open it).
    public var openSession: UInt64?
    /// The draft has arrived (or failed to).
    public var loaded = false
    public var starting = false
    /// The session went to the provider's app: the popup only says so.
    public var handedOff = false
    /// A refusal or a failed draft; the edited text stays.
    public var error: String?

    public init() {}

    /// Fill from the draft. Text the owner already typed is kept.
    public mutating func apply(draft json: String) {
        loaded = true
        guard let d = json.data(using: .utf8), let o = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return }
        if prompt.isEmpty { prompt = o["prompt"] as? String ?? "" }
        if let c = o["default"] as? [String: Any] {
            account = c["account"] as? String ?? account
            model = c["model"] as? String ?? model
            effort = c["effort"] as? String ?? effort
        }
        openSession = (o["open_session"] as? NSNumber)?.uint64Value
    }

    public var canStart: Bool {
        !starting && !handedOff && openSession == nil && !prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// Effort is offered only where the account's adapter takes some.
    public func showsEffort(_ choices: ChatChoices?) -> Bool {
        (choices?.effortLevels(for: account).count ?? 0) > 1
    }

    /// A new account: a model or effort it does not offer goes back to its default.
    public mutating func choose(account a: String, in choices: ChatChoices?) {
        account = a
        if !(choices?.models(for: a).contains(model) ?? false) { model = "" }
        if !(choices?.effortLevels(for: a).contains(effort) ?? false) { effort = "" }
    }

    /// The body of `POST /sessions/review`: the prompt as edited, and the choice.
    public var body: String { body(start: true) }

    /// With `start` false the daemon stores the prompt and starts no turn.
    public func body(start: Bool) -> String {
        var o: [String: Any] = ["prompt": prompt]
        if !start { o["start"] = false }
        if !account.isEmpty { o["account"] = account }
        if !model.isEmpty { o["model"] = model }
        if !effort.isEmpty { o["effort"] = effort }
        let d = (try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys])) ?? Data("{}".utf8)
        return String(decoding: d, as: UTF8.self)
    }
}
