// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import Foundation
import MonitorCore
import SwiftUI

/// Offscreen pictures of the phone's screens, portrait and landscape, with `ImageRenderer` (so it
/// runs on macOS and under UIKit alike; no simulator, no window, nothing on the Mac's screen).
@MainActor
public enum PhoneSnapshot {
    /// iPhone 15 Pro and iPhone SE (3rd generation), portrait, in points.
    public static let portraitSizes: [CGSize] = [CGSize(width: 393, height: 852), CGSize(width: 375, height: 667)]
    /// The same phones turned, plus the Pro Max: 852x393 and 932x430.
    public static let landscapeSizes: [CGSize] = [CGSize(width: 852, height: 393), CGSize(width: 932, height: 430)]
    /// Portrait sizes (what `sizes` always was).
    public static var sizes: [CGSize] { portraitSizes }
    public static var allSizes: [CGSize] { portraitSizes + landscapeSizes }
    public static let scale: CGFloat = 2

    public static func sizeName(_ size: CGSize) -> String { "\(Int(size.width))x\(Int(size.height))" }

    /// The phone root laid out at exactly `size`, with `pushed` on the stack over the sidebar.
    public static func view(_ model: MonitorModel, pushed: [Page], size: CGSize, dark: Bool, tab: PhoneTab? = nil) -> some View {
        PhoneRootView(model: model, pushed: pushed, tab: tab)
            .environment(\.colorScheme, dark ? .dark : .light)
            .frame(width: size.width, height: size.height)
    }

    /// The picture, at `scale` (pixels are size × 2).
    public static func image(_ model: MonitorModel, pushed: [Page], size: CGSize, dark: Bool, tab: PhoneTab? = nil) -> CGImage? {
        let r = ImageRenderer(content: view(model, pushed: pushed, size: size, dark: dark, tab: tab))
        r.scale = scale
        return r.cgImage
    }

    /// Write `name-393x852-light.png` (and dark) for each of `sizes` into `dir`; returns the file names.
    public static func write(_ model: MonitorModel, name: String, pushed: [Page], to dir: URL,
                             sizes: [CGSize]? = nil) throws -> [String] {
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        var names: [String] = []
        for size in sizes ?? Self.sizes {
            for dark in [false, true] {
                guard let img = image(model, pushed: pushed, size: size, dark: dark),
                      let png = IPadSnapshot.png(img) else { throw CocoaError(.fileWriteUnknown) }
                let file = IPadSnapshot.fileName(name, size: size, dark: dark)
                try png.write(to: dir.appendingPathComponent(file))
                names.append(file)
            }
        }
        return names
    }
}
