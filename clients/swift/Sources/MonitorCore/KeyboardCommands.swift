// SPDX-License-Identifier: GPL-3.0-or-later

/// The hardware-keyboard commands of the iPad root, as a pure ordered table. The view binds each
/// one with `keyboardShortcut` (so it shows in the ⌘-hold overlay); the table is what tests read.
public struct KeyboardCommand: Equatable, Sendable {
    public enum Action: Equatable, Sendable {
        case focusSearch, back, forward, sidebar(Int), escape
    }
    public let title: String
    /// The key as typed: "f", "[", "1", or "escape".
    public let key: String
    public let command: Bool
    public let action: Action
}

public enum KeyboardCommands {
    /// The sidebar destinations ⌘1-⌘6 go to, in the sidebar's order.
    public static let sidebarPages: [(title: String, page: Page)] = [
        ("Releases", .releases), ("Landing", .landing), ("LLM Providers", .usage),
        ("Pipeline", .pipeline), ("Health", .health), ("Settings", .settings),
    ]

    public static let all: [KeyboardCommand] = {
        var out = [
            KeyboardCommand(title: "Search", key: "f", command: true, action: .focusSearch),
            KeyboardCommand(title: "Back", key: "[", command: true, action: .back),
            KeyboardCommand(title: "Forward", key: "]", command: true, action: .forward),
        ]
        for (i, p) in sidebarPages.enumerated() {
            out.append(KeyboardCommand(title: p.title, key: String(i + 1), command: true, action: .sidebar(i)))
        }
        out.append(KeyboardCommand(title: "Cancel drag or close sheet", key: "escape", command: false, action: .escape))
        return out
    }()
}
