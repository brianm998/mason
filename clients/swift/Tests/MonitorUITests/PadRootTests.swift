// SPDX-License-Identifier: GPL-3.0-or-later

import MasonTokens
import MonitorCore
import XCTest

@testable import MonitorUI

@MainActor
final class PadRootTests: XCTestCase {
    func testRendersAtAllFourSizesLightAndDark() {
        let model = MonitorModel()
        for size in IPadSnapshot.allSizes {
            for dark in [false, true] {
                let img = IPadSnapshot.image(model, size: size, dark: dark)
                XCTAssertNotNil(img, IPadSnapshot.sizeName(size))
                XCTAssertEqual(img?.width, Int(size.width * IPadSnapshot.scale))
                XCTAssertEqual(img?.height, Int(size.height * IPadSnapshot.scale))
            }
        }
    }

    func testLandscapeSidebarAndMainFit() {
        let model = MonitorModel()
        for size in IPadSnapshot.sizes {
            let w = Double(size.width)
            let scale = PlatformFeatures.defaultTextScale(iPad: true, width: w)
            let column = PadLayout.sidebarColumn(desired: model.panelWidth(scale: scale), available: w, scale: scale)
            XCTAssertLessThanOrEqual(column + Double(MasonTokens.sizeMainWidthMin), w)
        }
    }
}
