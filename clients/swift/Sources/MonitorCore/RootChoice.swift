// SPDX-License-Identifier: GPL-3.0-or-later

/// Which root layout the iOS app shows. The device idiom and the scene's width in points decide,
/// not the size class: an iPhone Pro Max in landscape reports a regular size class but is still a
/// phone, and an iPad in Slide Over reports compact but may still be wide enough for the pad layout.
public enum RootChoice: Equatable, Sendable {
    case pad
    case phone

    public enum Idiom: Equatable, Sendable {
        case phone
        case pad
    }

    /// The least scene width, in points, that gets the pad layout on an iPad. 700 keeps 1/2 Split
    /// View on an 11" iPad in landscape (590 pt of 1180) on the phone layout, and gives 2/3 Split View
    /// (about 780 pt) and every full-screen width (820 pt portrait and up) the pad layout; 1/3
    /// (about 320-400 pt) and Slide Over (about 320-400 pt) get the phone layout.
    public static let padMinimumWidth = 700.0

    public static func choose(idiom: Idiom, width: Double) -> RootChoice {
        idiom == .pad && width >= padMinimumWidth ? .pad : .phone
    }
}
