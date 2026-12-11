// SPDX-License-Identifier: GPL-3.0-or-later

import XCTest
@testable import MonitorCore

final class RootChoiceTests: XCTestCase {
    func testTable() {
        let rows: [(RootChoice.Idiom, Double, RootChoice)] = [
            (.phone, 393, .phone),      // iPhone portrait
            (.phone, 852, .phone),      // iPhone Pro landscape
            (.phone, 932, .phone),      // iPhone Pro Max landscape (932x430): regular class, still a phone
            (.pad, 1366, .pad),
            (.pad, 1180, .pad),
            (.pad, 1024, .pad),
            (.pad, 820, .pad),          // portrait
            (.pad, 780, .pad),          // 2/3 Split View
            (.pad, 590, .phone),        // 1/2 Split View on the 11" in landscape
            (.pad, 375, .phone),        // Slide Over
        ]
        for (idiom, width, want) in rows {
            XCTAssertEqual(RootChoice.choose(idiom: idiom, width: width), want, "\(idiom) \(width)")
        }
    }

    func testTextScale() {
        XCTAssertEqual(PlatformFeatures.defaultTextScale(iPad: false, width: 1366), 1.0)
        XCTAssertEqual(PlatformFeatures.defaultTextScale(iPad: false, width: 393), 1.0)
        XCTAssertEqual(PlatformFeatures.defaultTextScale(iPad: true, width: 1180), 0.9)
        XCTAssertEqual(PlatformFeatures.defaultTextScale(iPad: true, width: 1366), 1.0)
        XCTAssertEqual(PlatformFeatures.defaultTextScale(iPad: true, width: 1600), 1.0)
        XCTAssertEqual(PlatformFeatures.defaultTextScale(iPad: true, width: 820), 0.8)
    }

    @MainActor
    func testStoredTextScaleWinsOverTheWidthDefault() {
        let prefs = MemoryPreferences()
        prefs.setDouble(1.3, for: "textScale")
        let m = MonitorModel(preferences: prefs)
        m.adoptDefaultTextScale(0.9)
        XCTAssertEqual(m.textScale, 1.3)
        let fresh = MonitorModel(preferences: MemoryPreferences())
        fresh.adoptDefaultTextScale(0.9)
        XCTAssertEqual(fresh.textScale, 0.9)
        fresh.adoptDefaultTextScale(1.0)
        XCTAssertEqual(fresh.textScale, 1.0, "an adopted default is not stored")
    }

    @MainActor
    func testNavigationSurvivesPhonePadPhone() {
        let m = MonitorModel()
        m.phoneNav.select(.landing)
        m.phoneNav.select(.task(7))
        m.go(.task(7))
        // phone -> pad: the pad reads the model's page
        XCTAssertEqual(m.page, .task(7))
        m.go(.usage)   // navigated on the pad
        // pad -> phone: the phone follows the model's page over the kept stack
        m.phoneNav.follow(m.page)
        XCTAssertEqual(m.phoneNav.stack, [.landing, .task(7), .usage])
        XCTAssertEqual(m.phoneNav.screen, .detail(.usage))
    }
}
