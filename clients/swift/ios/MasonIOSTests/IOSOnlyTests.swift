// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import MonitorCore
import SwiftUI
import UIKit
import XCTest

@testable import MonitorUI

/// The `#if os(iOS)` / `!canImport(AppKit)` branches, run under UIKit (the Mac test targets only
/// compile them). A minimal simulator app hosts these tests without starting Mason.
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

    /// Every control of a Project view card is at least 44 points high, as laid out under UIKit.
    func testProjectCardControlsAreTouchSized() {
        let m = MonitorModel()
        var w = Mason_V1_ServerMessage()
        w.welcome = .with { $0.protocol = 2; $0.owner = true }
        m.apply(w)
        m.header = .with {
            $0.projectPlacements = [.with {
                $0.project = "p"
                $0.placement = .with { $0.mode = "remote"; $0.source = "project"; $0.own = true; $0.settable = true }
            }]
        }
        var c = Mason_V1_ProjectCard()
        c.project = "p"
        c.active = true
        c.counts = [.with { $0.state = "developing"; $0.count = 1; $0.label = "Developing" }]
        c.health = .with {
            $0.level = "error"; $0.line = "The base is red"; $0.open = "mason://landing"
            $0.problems = ["none", "ready", "diagnosing"].map { state in
                .with { $0.kind = "red_base"; $0.key = state; $0.line = "Red"; $0.open = "mason://landing"; $0.fixState = state; $0.diagnosisID = 5 }
            }
        }
        c.ci = .with {
            $0.state = "red"; $0.sha = "0374173"; $0.url = "https://github.com/o/r/actions/runs/7"
            $0.fullState = "red"; $0.fullLine = "Full CI: red"; $0.fullURL = "https://github.com/o/r/actions/runs/8"
        }
        c.release = .with { $0.known = true; $0.configured = false }
        var bare = c
        bare.ci = .with { $0.state = "none"; $0.setup = .none }

        var frames: [String: CGRect] = [:]
        for card in [c, bare] {
            let view = ProjectCardView(model: m, content: ProjectCardContent(card, canAct: true), card: card)
                .environment(\.features, .iPad)
                .environment(\.theme, Theme(dark: false, scale: 1))
                .frame(width: 345)
                .onPreferenceChange(LayoutFrames.self) { frames.merge($0) { _, new in new } }
            let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 400, height: 2000))
            window.rootViewController = UIHostingController(rootView: view)
            window.isHidden = false
            for _ in 0..<8 {
                window.layoutIfNeeded()
                RunLoop.main.run(until: Date().addingTimeInterval(0.03))
            }
            window.isHidden = true
        }
        let controls = ["title:p", "problem:none", "fix:none", "make-fixes:ready", "diagnosing:diagnosing",
                        "tile:p:developing", "ci-link:p", "ci-full-link:p", "ci-setup:p", "releases:p",
                        "setup-releases:p", "change", "pause", "express"]
        for name in controls {
            XCTAssertGreaterThanOrEqual(frames[name]?.height ?? 0, CGFloat(PlatformFeatures.minTouchTarget) - 0.5, name)
        }
    }

    func testPasteboardCopierWritesTheSystemPasteboard() {
        // Keep UIKit on the main actor. Xcode bounds the test even if the setter blocks.
        // Check metadata only so the simulator never needs to grant paste access.
        let before = UIPasteboard.general.changeCount
        XCTAssertTrue(CommandPasteboard.copy("mason pair --now"))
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
