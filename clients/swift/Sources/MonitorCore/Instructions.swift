// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

// The Instructions dialog's logic (s1685), with no window: which options open it, the state of each
// step, when "Done" is enabled, what carries over when the agent revises the steps, and the JSON
// the answer sends. `InstructionsDialog` in MonitorUI only draws what these say.

/// What the owner did with one step.
public enum StepStatus: String, Equatable, Sendable {
    case pending
    case done
    case skipped
    case changed
}

public struct StepProgress: Equatable, Sendable {
    public var status: StepStatus = .pending
    /// The owner's note; meant for "changed", kept for any status.
    public var note = ""
    public init(status: StepStatus = .pending, note: String = "") {
        self.status = status
        self.note = note
    }
}

public enum OwnerStepsRules {
    /// The owner does the work of this option: `who` is "owner" or "both". An empty `who` (an older
    /// daemon) is not owner work.
    public static func ownerActs(_ o: Mason_V1_CardOption) -> Bool { o.who == "owner" || o.who == "both" }

    /// An option the owner acts on, or with steps, opens the dialog instead of answering.
    public static func opensDialog(_ o: Mason_V1_CardOption) -> Bool { ownerActs(o) || !o.steps.isEmpty }

    /// The badge in front of an owner option's number; nil for an option MASON carries out.
    public static func youDoThisBadge(_ o: Mason_V1_CardOption) -> String? { ownerActs(o) ? "YOU DO THIS" : nil }

    /// The line above the options of a card with at least one owner option; nil otherwise.
    public static func cardPreface(_ card: Mason_V1_DecisionCard) -> String? {
        card.options.contains(where: ownerActs)
            ? "Options marked YOU DO THIS are work you do yourself. Picking one opens instructions and a chat for help; MASON waits until you press Done."
            : nil
    }

    /// The quieter line under a "both" option; nil unless `who` is "both" and the card gave an action.
    public static func continuesLine(_ o: Mason_V1_CardOption, action: String?) -> String? {
        guard o.who == "both", let a = action?.trimmingCharacters(in: .whitespacesAndNewlines), !a.isEmpty else { return nil }
        return "then MASON continues: \(a)"
    }

    /// "waiting on you: <label>" for the sidebar row and the Needs-you list.
    public static func waitingLine(_ label: String) -> String { "waiting on you: \(label)" }

    /// The machines an option's steps are on, in order, each once.
    public static func hosts(_ o: Mason_V1_CardOption) -> [String] {
        var seen: [String] = []
        for s in o.steps where !seen.contains(s.host) { seen.append(s.host) }
        return seen
    }

    /// How a host is named: "any" is any machine.
    public static func hostName(_ host: String) -> String {
        switch host {
        case "any", "": return "any machine"
        case "coordinator": return "the coordinator"
        default: return host
        }
    }

    /// "needs you on marmot", "needs you on marmot and the coordinator"; nil for an option without steps.
    public static func marker(_ o: Mason_V1_CardOption) -> String? {
        let h = hosts(o).map(hostName)
        guard !h.isEmpty else { return nil }
        let list = h.count == 1 ? h[0] : h.dropLast().joined(separator: ", ") + " and " + h[h.count - 1]
        return "needs you on \(list)"
    }

    /// "Open instructions: 3 steps on marmot and the coordinator ›"; nil for an option without steps.
    public static func hint(_ o: Mason_V1_CardOption) -> String? {
        guard !o.steps.isEmpty else { return nil }
        let h = hosts(o).map(hostName)
        let list = h.count == 1 ? h[0] : h.dropLast().joined(separator: ", ") + " and " + h[h.count - 1]
        let n = o.steps.count
        return "Open instructions: \(n) step\(n == 1 ? "" : "s") on \(list) ›"
    }

    /// A step with no command: work the owner does by hand, shown as text with nothing to copy.
    public static func byHand(_ s: Mason_V1_OwnerStep) -> Bool {
        s.run.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    /// With a step by hand, the chat about it is the dialog's prominent action.
    public static func chatIsProminent(_ steps: [Mason_V1_OwnerStep]) -> Bool { steps.contains(where: byHand) }

    /// The button on a step by hand.
    public static let chatAboutStep = "Chat with an agent about this step"

    /// The first message of the chat that button opens.
    public static func chatMessage(_ index: Int, _ s: Mason_V1_OwnerStep) -> String {
        "Help me with step \(index + 1): \(s.why)"
    }

    /// The first step's command (or, by hand, what to do) on one line, cut to `max` characters with an ellipsis; nil without steps.
    public static func preview(_ o: Mason_V1_CardOption, max: Int = 60) -> String? {
        guard let s = o.steps.first else { return nil }
        let line = (byHand(s) ? s.why : s.run).split(whereSeparator: \.isNewline).map { $0.trimmingCharacters(in: .whitespaces) }
            .joined(separator: " ")
        return line.count <= max ? line : String(line.prefix(max - 1)) + "…"
    }

    /// What the row says to assistive tech and in its tooltip: the label, and that it opens instructions.
    public static func accessibility(_ o: Mason_V1_CardOption) -> String {
        opensDialog(o) ? "\(o.label). Opens the instructions; does not send an answer." : o.label
    }

    /// The command with its directory in front, as one line to paste: `cd <dir> && <run>`.
    public static func oneLine(_ s: Mason_V1_OwnerStep) -> String {
        if byHand(s) { return s.why }
        return s.dir.isEmpty ? s.run : "cd \(OpenSession.shellQuote(s.dir)) && \(s.run)"
    }
}

/// One open Instructions dialog: the option, its steps at a version, the owner's state per step,
/// and the previous version after a revision.
public struct InstructionsState: Equatable, Sendable {
    public let task: UInt64
    public let option: Int
    public let cardHash: String
    public let question: String
    public let label: String
    public private(set) var version: UInt32
    public private(set) var steps: [Mason_V1_OwnerStep]
    public var progress: [StepProgress]
    /// The version before the latest revision, for "see the previous version".
    public private(set) var previous: (version: UInt32, steps: [Mason_V1_OwnerStep])?
    /// The steps session, once the owner first wrote.
    public var session: UInt64?
    /// The answer box: pasted output or a problem report, kept with the ticks for the card.
    public var draft = ""

    /// The option number the daemon routes use: cards count options from 1.
    public var cardOption: Int { option + 1 }

    public static func == (a: InstructionsState, b: InstructionsState) -> Bool {
        a.task == b.task && a.option == b.option && a.cardHash == b.cardHash && a.version == b.version
            && a.steps == b.steps && a.progress == b.progress && a.session == b.session && a.draft == b.draft
            && a.previous?.version == b.previous?.version && a.previous?.steps == b.previous?.steps
    }

    public init?(task: UInt64, card: Mason_V1_DecisionCard, option: Int) {
        guard card.options.indices.contains(option), OwnerStepsRules.opensDialog(card.options[option]) else { return nil }
        let o = card.options[option]
        self.task = task
        self.option = option
        cardHash = card.hash
        question = card.ask
        label = o.label
        version = o.stepsVersion
        steps = o.steps
        progress = Array(repeating: StepProgress(), count: o.steps.count)
    }

    /// The key the ticks are kept under while the monitor runs.
    public var key: String { Self.key(task: task, hash: cardHash, option: option) }
    public static func key(task: UInt64, hash: String, option: Int) -> String { "\(task):\(hash):\(option)" }

    public var revised: Bool { previous != nil }

    /// The box holds something besides whitespace.
    public var hasText: Bool { !draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }

    /// An option without steps has nothing to tick: Done sends the plain answer.
    public var sendsSteps: Bool { !steps.isEmpty }

    /// "Send" is enabled when every step is ticked, skipped or changed, the box has text, or the
    /// option has no steps.
    public var canSend: Bool { hasText || progress.isEmpty || progress.allSatisfy { $0.status != .pending } }

    public var remaining: Int { progress.filter { $0.status == .pending }.count }

    /// Tick a step; ticking the state it already has clears it.
    public mutating func set(_ i: Int, _ status: StepStatus) {
        guard progress.indices.contains(i) else { return }
        progress[i].status = progress[i].status == status ? .pending : status
    }

    public mutating func setNote(_ i: Int, _ note: String) {
        guard progress.indices.contains(i) else { return }
        progress[i].note = note
    }

    /// The card now carries another version of the steps: a newer one replaces the list (ticks
    /// stay for steps whose command did not change), an equal or older one is ignored.
    /// Returns whether the list changed.
    @discardableResult
    public mutating func update(version v: UInt32, steps new: [Mason_V1_OwnerStep]) -> Bool {
        guard v > version, !new.isEmpty else { return false }
        var free = Array(steps.indices)
        var next: [StepProgress] = []
        for s in new {
            if let at = free.firstIndex(where: { steps[$0].run == s.run && steps[$0].host == s.host && steps[$0].dir == s.dir
                && (!OwnerStepsRules.byHand(s) || steps[$0].why == s.why) }) {
                next.append(progress[free[at]])
                free.remove(at: at)
            } else {
                next.append(StepProgress())
            }
        }
        previous = (version, steps)
        version = v
        steps = new
        progress = next
        return true
    }

    /// Read the card as it stands now; false when the option is gone or has the same version.
    @discardableResult
    public mutating func follow(_ card: Mason_V1_DecisionCard) -> Bool {
        guard card.options.indices.contains(option) else { return false }
        return update(version: card.options[option].stepsVersion, steps: card.options[option].steps)
    }

    /// `steps_run` as the daemon reads it: the version followed, the steps session when there was
    /// one, and each step's state and note.
    public func stepsRunJSON() -> String {
        var steps: [[String: Any]] = []
        for p in progress {
            var s: [String: Any] = ["status": p.status.rawValue]
            let n = p.note.trimmingCharacters(in: .whitespacesAndNewlines)
            if !n.isEmpty { s["note"] = n }
            steps.append(s)
        }
        var o: [String: Any] = ["version": version, "steps": steps]
        if let session { o["session"] = session }
        let d = (try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys])) ?? Data("{}".utf8)
        return String(decoding: d, as: UTF8.self)
    }

    /// The answer command for "Send", or for "Answer without doing them"
    /// (`withSteps: false`: the plain option answer). The daemon takes the actor from the
    /// connection, so the typed `Answer` is sent and not a raw POST.
    public func answer(context: String = "", withSteps: Bool = true) -> Mason_V1_Answer {
        .with {
            $0.task = task
            $0.answer = String(cardOption)
            $0.cardHash = cardHash
            $0.context = contextText(context.isEmpty ? draft : context) ?? ""
            if withSteps { $0.stepsRun = stepsRunJSON() }
        }
    }
}

/// The answer box's size: about four lines high at least, growing to a cap, then it scrolls inside itself.
public enum AnswerBoxLayout {
    public static let lineHeight = 18.0
    public static let minLines = 4
    public static let maxLines = 12
    public static var minHeight: Double { Double(minLines) * lineHeight }
    public static var maxHeight: Double { Double(maxLines) * lineHeight }

    /// The height for a text of `lines` lines, kept between the minimum and the cap.
    public static func height(lines: Int) -> Double {
        min(maxHeight, max(minHeight, Double(lines) * lineHeight))
    }

    /// Whether a text of `lines` lines is taller than the box and so scrolls.
    public static func scrolls(lines: Int) -> Bool { Double(lines) * lineHeight > maxHeight }
}
