// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The owner chat sheet's minimum size per platform (#2316). The Mac's dialog is a fixed 600x520;
/// on the phone it has no minimum, so it fits a 375 pt screen.
public enum ChatSheetFit {
    public static func frame(for features: PlatformFeatures) -> (width: CGFloat?, height: CGFloat?) {
        features.agentSessions ? (600, 520) : (nil, nil)
    }

    /// The sheet's height after growing by what its content lacks: no taller than the screen's
    /// `room`, and never shorter than it is.
    public static func grown(_ height: CGFloat, by lacking: CGFloat, room: CGFloat) -> CGFloat {
        max(height, min(height + lacking, room))
    }
}
