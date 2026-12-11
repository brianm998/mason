// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// iPad split-view rules that depend only on the size: pure, no SwiftUI.
public enum PadLayout {
    /// Landscape means wider than tall; a square counts as portrait.
    public static func landscape(width: Double, height: Double) -> Bool { width > height }

    /// The sidebar column is visible without being asked for in landscape only.
    public static func sidebarShownByDefault(width: Double, height: Double) -> Bool {
        landscape(width: width, height: height)
    }

    /// In portrait the sidebar overlays the page and gives way once something is selected.
    public static func hidesSidebarOnSelection(width: Double, height: Double) -> Bool {
        !landscape(width: width, height: height)
    }

    /// The sidebar column width: the desktop's fit, so the main pane keeps its minimum.
    @MainActor public static func sidebarColumn(desired: Double, available: Double, scale: Double) -> Double {
        MonitorModel.fit(desired: desired, available: available, scale: scale)
    }
}
