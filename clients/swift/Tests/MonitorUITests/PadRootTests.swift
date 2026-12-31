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

    /// The grid button's action, and the pad's main pane drawing the cards for it. The button is
    /// compiled for touch platforms only, so it is not pressed here.
    func testTheProjectsButtonOpensTheCards() {
        let m = IPadSnapshotTests.projectsModel()
        XCTAssertEqual(ProjectCardContent.buttonIdentifier, "nav:projects")
        m.go(.projects)
        XCTAssertEqual(m.page, .projects)
        let frames = IPadSnapshotTests.frames(MainPane(model: m), width: 1024, scale: 1, features: .iPad)
        for name in ["a-project-with-a-long-name", "green", "paused"] {
            XCTAssertEqual(frames["card:\(name)"]?.width ?? 0, CGFloat(LandingCards.initialWidth), accuracy: 0.5, name)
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
