// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The iPhone's landscape layout (#2317): wide phones show a tab's list and the selected page side
/// by side; narrower ones keep the tab stack with its content capped. Nothing is drawn here.
public enum PhoneLandscape {
    /// Landscape width (points) from which the split is used; 812-pt phones and wider qualify.
    public static let splitMinimumWidth = 800.0
    /// The list's share of the width in the split.
    public static let listFraction = 0.4
    /// The divider between the two panes; list + divider + detail is exactly the width.
    public static let dividerWidth = 1.0
    /// The widest the stack's content gets before it is centred with margins.
    public static let maxStackWidth = 720.0

    public enum Shape: Equatable, Sendable {
        case split(listWidth: Double, detailWidth: Double)
        case stack(contentWidth: Double)
    }

    /// Landscape means wider than tall (square counts as portrait, as for the iPad).
    public static func shape(width: Double, height: Double) -> Shape {
        if width > height && width >= splitMinimumWidth {
            let list = width * listFraction
            return .split(listWidth: list, detailWidth: width - list - dividerWidth)
        }
        return .stack(contentWidth: min(width, maxStackWidth))
    }

    /// The page the split's right pane shows: the top of the tab's stack, none when empty.
    public static func detail(stack: [Page]) -> Page? { stack.last }
}
