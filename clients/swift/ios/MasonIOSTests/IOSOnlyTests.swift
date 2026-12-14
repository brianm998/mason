// SPDX-License-Identifier: GPL-3.0-or-later

import MonitorCore
import SwiftUI
import UIKit
import XCTest

@testable import MonitorUI

private final class CopyResult: @unchecked Sendable { var ok = false }

/// The `#if os(iOS)` / `!canImport(AppKit)` branches, run under UIKit (the Mac test targets only
/// compile them). Host-less: nothing is launched and no window opens.
@MainActor
final class IOSOnlyTests: XCTestCase {
    private func idiom(_ t: UITraitCollection) -> RootChoice.Idiom { t.userInterfaceIdiom == .pad ? .pad : .phone }

    func testRootChoiceFromRealTraits() {
        let phone = UITraitCollection(userInterfaceIdiom: .phone)
        let pad = UITraitCollection(userInterfaceIdiom: .pad)
        XCTAssertEqual(RootChoice.choose(idiom: idiom(phone), width: 932), .phone)
        XCTAssertEqual(RootChoice.choose(idiom: idiom(pad), width: 1024), .pad)
        XCTAssertEqual(RootChoice.choose(idiom: idiom(pad), width: 820), .pad)
        XCTAssertEqual(RootChoice.choose(idiom: idiom(pad), width: 375), .phone)
    }

    private func size<V: View>(_ v: V) -> CGSize {
        UIHostingController(rootView: v).sizeThatFits(in: CGSize(width: 1000, height: 1000))
    }

    func testTouchTargetGrowsSmallControlsToFortyFourPoints() {
        let min = CGFloat(PlatformFeatures.minTouchTarget)
        let small = size(Color.clear.frame(width: 10, height: 10).touchTarget())
        XCTAssertGreaterThanOrEqual(small.width, min)
        XCTAssertGreaterThanOrEqual(small.height, min)
        let big = size(Color.clear.frame(width: 100, height: 80).touchTarget())
        XCTAssertEqual(big.width, 100, accuracy: 0.5)
        XCTAssertEqual(big.height, 80, accuracy: 0.5)
    }

    func testPasteboardCopierWritesTheSystemPasteboard() {
        // Run the real write off the main thread under a timeout: a blocked pasteboard call fails
        // here in seconds instead of holding the CI job to its limit. The value is not read back
        // (reading `.string` can block on an unattended simulator); changeCount and hasStrings
        // are enough to show the write reached the system pasteboard.
        let before = UIPasteboard.general.changeCount
        let done = expectation(description: "copy returns")
        let result = CopyResult()
        DispatchQueue.global().async {
            result.ok = CommandPasteboard.copy("mason pair --now")
            done.fulfill()
        }
        wait(for: [done], timeout: 10)
        XCTAssertTrue(result.ok)
        XCTAssertGreaterThan(UIPasteboard.general.changeCount, before)
        XCTAssertTrue(UIPasteboard.general.hasStrings)
    }

    func testPairingURLIsRecognisedAndNotTakenForAPage() throws {
        let fp = String(repeating: "ab", count: 32)
        let text = "mason://pair?host=studio.local&port=7424&fp=\(fp)&code=12345678"
        let pair = try XCTUnwrap(PairURL.parse(text))
        XCTAssertEqual(pair.host, "studio.local")
        XCTAssertEqual(pair.port, 7424)
        XCTAssertNil(Page.from(url: try XCTUnwrap(URL(string: text))))
    }

    func testModelOpensLinksThroughTheHandlerTheAppSets() {
        let m = MonitorModel()
        var opened: [URL] = []
        m.onOpenURL = { opened.append($0) }
        m.onOpenURL?(URL(string: "https://example.com/x")!)
        XCTAssertEqual(opened.map(\.absoluteString), ["https://example.com/x"])
    }

    func testPushPayloadRouting() throws {
        let task = try XCTUnwrap(PushPayload(userInfo: ["mason": ["kind": "question", "key": "k", "task": 42]]))
        XCTAssertEqual(task.page, .task(42))
        let none = try XCTUnwrap(PushPayload(userInfo: ["mason": ["kind": "health"]]))
        XCTAssertEqual(none.page, .home)
        XCTAssertNil(PushPayload(userInfo: ["aps": [:]]))
        XCTAssertFalse(task.showsBanner(whileShowing: .task(42)))
        XCTAssertTrue(task.showsBanner(whileShowing: .home))
    }

    func testPagesRenderUnderUIKit() throws {
        let m = MonitorModel()
        m.connected = true
        for (size, pushed) in [(PhoneSnapshot.portraitSizes[0], [Page]()), (PhoneSnapshot.landscapeSizes[0], [.landing])] {
            let img = try XCTUnwrap(PhoneSnapshot.image(m, pushed: pushed, size: size, dark: false))
            XCTAssertEqual(img.width, Int(size.width * 2))
        }
        let pad = try XCTUnwrap(IPadSnapshot.image(m, size: IPadSnapshot.portraitSizes[1], dark: true))
        XCTAssertEqual(pad.height, 2360)
    }
}
