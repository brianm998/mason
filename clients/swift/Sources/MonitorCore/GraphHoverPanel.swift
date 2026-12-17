// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// What the task graph's hover panel says about one card (#2144), built apart from any view.
public struct GraphHoverPanel: Equatable, Sendable {
    /// One task the card depends on: the line of its link, its state for the icon, and where it goes.
    public struct Need: Equatable, Sendable {
        public let id: UInt64
        public let line: String
        public let state: String
        public var destination: Page { .task(id) }
    }

    /// "#2091 · mason".
    public let header: String
    public let title: String
    /// Empty when the task has no body.
    public let summary: String
    /// Running, Waiting, Problem or Done.
    public let statusWord: String
    public let statusText: String
    public let tone: GraphTone
    public let needs: [Need]
    /// The health badge, led with in the panel (#2209); nil when the task has none.
    public let badge: TaskBadgeStyle?
    /// "waiting: for another task to land" and the like (#3057); empty when the task is not waiting.
    public let waitingPhrase: String

    /// What the panel says when there is no need.
    public static let needsNothing = "Needs nothing"

    public init(_ n: Mason_V1_GraphNode) {
        header = "\(n.key) · \(n.project)"
        title = n.title
        summary = n.summary
        tone = GraphTone(status: n.status)
        statusWord = GraphHoverPanel.word(tone)
        statusText = n.statusText
        badge = TaskBadgeStyle(n.hasBadge ? n.badge : nil)
        waitingPhrase = CardFade.phrase(waitingOn: n.hasRow ? n.row.waitingOn : "")
        needs = n.needs.map { d in
            Need(id: d.id, line: d.title.isEmpty ? d.key : "\(d.key) \(d.title)", state: d.state)
        }
    }

    public static func word(_ t: GraphTone) -> String {
        switch t {
        case .running: return "Running"
        case .waiting: return "Waiting"
        case .problem: return "Problem"
        case .done: return "Done"
        }
    }

    /// "needs #a, #b", or empty when nothing is needed; for the card's accessibility label.
    public var needsSpoken: String {
        needs.isEmpty ? "" : "needs " + needs.map { "#\($0.id)" }.joined(separator: ", ")
    }

    /// The card's accessibility label: key, title, status word and text, then what it needs.
    public func accessibilityLabel(key: String, running: String = "") -> String {
        var s = "\(key) \(title). \(statusWord)"
        if !statusText.isEmpty { s += ", \(statusText)" }
        s += "."
        if !waitingPhrase.isEmpty { s += " \(waitingPhrase)." }
        if !needs.isEmpty { s += " \(needsSpoken)." }
        if !running.isEmpty { s += " \(running)." }
        return s
    }
}
