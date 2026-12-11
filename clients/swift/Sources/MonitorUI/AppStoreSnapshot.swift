// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import Foundation
import MonitorCore
import SwiftUI

/// App Store screenshot sets, rendered offscreen with `ImageRenderer` (no simulator, no window):
/// the iPhone 6.9" and iPad 13" sizes App Store Connect asks for, portrait and landscape.
@MainActor
public enum AppStoreSnapshot {
    public struct Device: Equatable, Sendable {
        public var name: String
        /// Portrait size in points and the scale that makes the pixels Apple's size.
        public var portrait: CGSize
        public var scale: CGFloat
        public var isPad: Bool
    }

    /// iPhone 6.9": 1320x2868 px (440x956 pt at 3x). iPad 13": 2064x2752 px (1032x1376 pt at 2x).
    public static let devices: [Device] = [
        Device(name: "iphone-6.9", portrait: CGSize(width: 440, height: 956), scale: 3, isPad: false),
        Device(name: "ipad-13", portrait: CGSize(width: 1032, height: 1376), scale: 2, isPad: true),
    ]

    /// `iphone-6.9-portrait-home.png`: device, orientation, page.
    public static func fileName(_ device: Device, landscape: Bool, page: String) -> String {
        "\(device.name)-\(landscape ? "landscape" : "portrait")-\(page).png"
    }

    public static func pixelSize(_ device: Device, landscape: Bool) -> (width: Int, height: Int) {
        let w = Int(device.portrait.width * device.scale), h = Int(device.portrait.height * device.scale)
        return landscape ? (h, w) : (w, h)
    }

    public static func image(_ model: MonitorModel, _ device: Device, landscape: Bool, pushed: [Page]) -> CGImage? {
        let p = device.portrait
        let size = landscape ? CGSize(width: p.height, height: p.width) : p
        let r: ImageRenderer<AnyView>
        if device.isPad {
            r = ImageRenderer(content: AnyView(PadRootView(model: model).frame(width: size.width, height: size.height)))
        } else {
            r = ImageRenderer(content: AnyView(PhoneRootView(model: model, pushed: pushed, tab: nil).frame(width: size.width, height: size.height)))
        }
        r.scale = device.scale
        return r.cgImage
    }

    /// Writes `page` for every device, portrait and landscape (light only: App Store shots are one set);
    /// returns the file names.
    public static func write(_ model: MonitorModel, page: String, pushed: [Page], to dir: URL) throws -> [String] {
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        var names: [String] = []
        for d in devices {
            for landscape in [false, true] {
                guard let img = image(model, d, landscape: landscape, pushed: pushed), let png = IPadSnapshot.png(img) else {
                    throw CocoaError(.fileWriteUnknown)
                }
                let name = fileName(d, landscape: landscape, page: page)
                try png.write(to: dir.appendingPathComponent(name))
                names.append(name)
            }
        }
        return names
    }
}
