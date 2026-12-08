// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2082, offscreen (ImageRenderer; nothing is put on screen): the wand's popup has a Review tab
/// on the Mac and the quick-idea box alone where there are no agent sessions.
@MainActor
final class ReviewPopupViewTests: XCTestCase {
    private func draw(_ model: MonitorModel, allowsReview: Bool, features: PlatformFeatures) -> [UInt8]? {
        let v = ImprovePopup(model: model, isPresented: .constant(true), allowsReview: allowsReview)
            .environment(\.theme, Theme(dark: false, scale: 1)).environment(\.features, features).frame(width: 640, height: 600)
        let r = ImageRenderer(content: v)
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 100 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    func testThePhoneAndIPadLayoutsHaveNoReviewTab() {
        let model = MonitorModel()
        var sent = 0
        model.sender = { _ in sent += 1 }
        guard let mac = draw(model, allowsReview: true, features: .mac),
              let phone = draw(model, allowsReview: false, features: .mac),
              let ipad = draw(model, allowsReview: true, features: .iPad)
        else { return XCTFail("the popup did not render") }
        XCTAssertNotEqual(mac, phone)
        XCTAssertEqual(phone, ipad)
        XCTAssertNil(model.reviewPopup, "the phone's popup asks for no draft")
    }
}
