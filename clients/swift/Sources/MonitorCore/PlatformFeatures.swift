// SPDX-License-Identifier: GPL-3.0-or-later

/// What the monitor offers on a platform. The Mac has everything; the iPad shows the same
/// layout without agent sessions (there is no terminal) and without graph editing (the pipeline
/// graph is read-only there, and the edit controls are absent, not disabled).
public struct PlatformFeatures: Equatable, Sendable {
    public var agentSessions: Bool
    public var graphEditing: Bool
    /// Release-building actions (the Releases page's build and publish buttons); off on the phone.
    public var releaseActions: Bool
    /// The owner chat; on everywhere.
    public var ownerChat: Bool

    public init(agentSessions: Bool, graphEditing: Bool, releaseActions: Bool = true, ownerChat: Bool = true) {
        self.agentSessions = agentSessions
        self.graphEditing = graphEditing
        self.releaseActions = releaseActions
        self.ownerChat = ownerChat
    }

    public static let mac = PlatformFeatures(agentSessions: true, graphEditing: true)
    public static let iPad = PlatformFeatures(agentSessions: false, graphEditing: false)
    /// The iPhone layout: no terminal, a read-only graph, no release actions, chat on.
    public static let phone = PlatformFeatures(agentSessions: false, graphEditing: false, releaseActions: false, ownerChat: true)

    /// A sheet's minimum size where windows have room for it (the Mac); none on a touch screen,
    /// where the sheet takes what the screen gives.
    public func sheetMinimum(_ points: Double) -> Double? { agentSessions ? points : nil }

    /// The single source for the release pages' read-only state: an explicit override wins,
    /// otherwise they are read-only exactly when `releaseActions` is off.
    public func releasesReadOnly(override: Bool? = nil) -> Bool { override ?? !releaseActions }

    /// The text scale an iPad starts at when the user has not chosen one. 0.9 makes the Mac layout
    /// (top bar, sidebar and page together) fit the 11" iPad's 1180 pt landscape width; a stored
    /// preference always wins.
    public static let iPadTextScale = 0.9

    /// The default text scale for a scene `width` points wide: an iPhone is 1.0; an iPad is 0.9 at
    /// 1180 pt (the 11" landscape), 1.0 from 1366 pt (the 13" landscape) up, in between linearly,
    /// and never below 0.8 (the model's floor; the 820 pt portrait width gets it). A stored user
    /// choice wins over this; the model applies it only when there is none.
    public static func defaultTextScale(iPad: Bool, width: Double) -> Double {
        guard iPad else { return 1.0 }
        let s = 0.9 + (width - 1180) / (1366 - 1180) * 0.1
        return (min(1.0, max(0.8, s)) * 10).rounded() / 10
    }

    /// The least a tappable control's hit area is, in points (Apple's touch guideline).
    public static let minTouchTarget = 44.0

    /// Actions the daemon offers that need a terminal, hidden where `agentSessions` is off.
    public func allows(action: String) -> Bool {
        action == "open_session" ? agentSessions : true
    }
}
