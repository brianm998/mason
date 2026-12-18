// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The icon buttons after Home in the top bar (#3056): one click to a page people open often.
public struct TopBarShortcut: Equatable, Sendable {
    public let identifier: String
    public let symbol: String
    public let help: String
    public let page: Page

    /// In order: needs you, task graph, timeline, projects, hosts.
    public static let all: [TopBarShortcut] = [
        TopBarShortcut(identifier: "nav:needs-you", symbol: "exclamationmark.bubble", help: "Tasks that need you", page: .section("needs_attention")),
        TopBarShortcut(identifier: "nav:graph", symbol: "point.3.connected.trianglepath.dotted", help: "Task graph", page: .graph),
        TopBarShortcut(identifier: "nav:timeline", symbol: "chart.bar.xaxis", help: "Task timeline", page: .timeline),
        TopBarShortcut(identifier: "nav:projects", symbol: "square.grid.2x2", help: "Project view", page: .projects),
        TopBarShortcut(identifier: "nav:hosts", symbol: "server.rack", help: "Hosts: nodes, machines, CPU and disk", page: .hosts),
    ]

    /// How the needs-you button looks: red with the count as a badge while anything needs the owner, plain otherwise.
    public struct NeedsYouLook: Equatable, Sendable {
        public let useAttentionColour: Bool
        public let badge: String?
    }

    public static func needsYouLook(attention: UInt32) -> NeedsYouLook {
        attention > 0 ? NeedsYouLook(useAttentionColour: true, badge: "\(attention)") : NeedsYouLook(useAttentionColour: false, badge: nil)
    }

    /// Whether the button for `page` shows as selected while `current` is shown.
    public func isSelected(current: Page) -> Bool { current == page }
}
