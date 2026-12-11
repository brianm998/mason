// SPDX-License-Identifier: GPL-3.0-or-later

import ImageIO
import MonitorCore
import XCTest

@testable import MonitorUI

/// The App Store sets render offscreen at Apple's pixel sizes, with the names the tool promises.
@MainActor
final class AppStoreSnapshotTests: XCTestCase {
    func testWritesTheExpectedFilesAtAppleSizes() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("appstore-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        let model = MonitorModel()
        model.connected = true
        let names = try AppStoreSnapshot.write(model, page: "home", pushed: [], to: dir)
        XCTAssertEqual(Set(names), [
            "iphone-6.9-portrait-home.png", "iphone-6.9-landscape-home.png",
            "ipad-13-portrait-home.png", "ipad-13-landscape-home.png",
        ])
        let expected = [
            "iphone-6.9-portrait-home.png": (1320, 2868), "iphone-6.9-landscape-home.png": (2868, 1320),
            "ipad-13-portrait-home.png": (2064, 2752), "ipad-13-landscape-home.png": (2752, 2064),
        ]
        for (name, wh) in expected {
            let data = try Data(contentsOf: dir.appendingPathComponent(name))
            let img = CGImageSourceCreateWithData(data as CFData, nil).flatMap { CGImageSourceCreateImageAtIndex($0, 0, nil) }
            XCTAssertEqual(img?.width, wh.0, name)
            XCTAssertEqual(img?.height, wh.1, name)
        }
    }
}
