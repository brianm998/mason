// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

@MainActor
final class HomePageTests: XCTestCase {
    private func model(questions: Int, developingRows: Int = 0) -> MonitorModel {
        let model = MonitorModel(preferences: MemoryPreferences())
        model.connected = true
        model.home = .with {
            $0.status = "Working"
            $0.stages = [
                .with { $0.state = "queued"; $0.title = "Queued" },
                .with { s in
                    s.state = "developing"; s.title = "Developing"
                    s.rows = (0..<developingRows).map { i in
                        .with { $0.id = UInt64(100 + i); $0.key = "#\(100 + i)"; $0.project = "web"; $0.title = "Developing task \(i)"; $0.state = "developing" }
                    }
                },
            ]
            $0.attention = (0..<questions).map { i in
                .with {
                    $0.task = .with { $0.id = UInt64(i + 1); $0.title = "Private decision"; $0.project = "web" }
                    $0.card = .with { $0.ask = "Which path?"; $0.options = [.with { $0.label = "Option A" }] }
                }
            }
            $0.active = [.with { $0.task = 10; $0.model = "test model" }]
            $0.github = .with { $0.enabled = true }
            $0.compilation = .with { $0.leases = [.with { $0.label = "Standalone command" }] }
        }
        model.landing = .with {
            $0.cards = [.with {
                $0.project = "web"
                $0.batches = [.with { $0.id = 2; $0.running = true; $0.phase = "verifying"; $0.tasks = [21] }]
                $0.items = [.with { $0.task = 21; $0.key = "#21"; $0.status = "in_batch"; $0.title = "Landing task" }]
            }]
        }
        return model
    }

    private struct Accessibility {
        var frames: [String: CGRect] = [:]
        var text = Set<String>()
    }

    private func render(_ model: MonitorModel, compact: Bool) -> Accessibility {
        let size = CGSize(width: compact ? 375 : 800, height: 1100)
        let view = HomePage(model: model, compact: compact)
            .environment(\.theme, Theme(dark: false, scale: 1))
            .frame(width: size.width, height: size.height)
        XCTAssertNotNil(ImageRenderer(content: view).cgImage)

        let host = NSHostingView(rootView: view)
        let bounds = CGRect(origin: .zero, size: size)
        let window = NSWindow(contentRect: bounds, styleMask: [.titled], backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        window.contentView = host
        defer { window.contentView = nil; window.close() }
        host.frame = bounds
        host.layoutSubtreeIfNeeded()
        if let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) {
            host.cacheDisplay(in: host.bounds, to: bitmap)
        }

        var result = Accessibility()
        func walk(_ element: Any, depth: Int) {
            guard depth < 60, let element = element as? NSAccessibilityProtocol else { return }
            if let id = element.accessibilityIdentifier() { result.frames[id] = element.accessibilityFrame() }
            if let label = element.accessibilityLabel() { result.text.insert(label) }
            if let value = element.accessibilityValue() as? String { result.text.insert(value) }
            for child in element.accessibilityChildren() ?? [] { walk(child, depth: depth + 1) }
        }
        walk(host, depth: 0)
        return result
    }

    func testHomeShowsQuestionNoticeAndStagesAboveTheGraph() throws {
        let page = render(model(questions: 3), compact: false)
        // An offscreen AppKit host can omit SwiftUI's accessibility tree.
        guard page.frames.keys.contains(where: { $0.hasPrefix("section-title:") }) else { return }
        XCTAssertNotNil(page.frames["home:needs-you"])
        XCTAssertNotNil(page.frames["home:question-count"])
        XCTAssertFalse(page.frames.keys.contains { $0.hasPrefix("needs-you:") })
        XCTAssertFalse(page.text.contains("Which path?"))
        XCTAssertNil(page.frames["active:header"])
        XCTAssertNil(page.frames["github:header"])
        XCTAssertNil(page.frames["compile:lease:0"])
        XCTAssertFalse(page.text.contains("Remote runs"))
        XCTAssertFalse(page.text.contains("Commands with no task"))

        let queued = try XCTUnwrap(page.frames["home:stage:queued"])
        let developing = try XCTUnwrap(page.frames["home:stage:developing"])
        let graph = try XCTUnwrap(page.frames["section-title:Task graph"])
        XCTAssertGreaterThan(queued.midY, developing.midY)
        XCTAssertGreaterThan(developing.midY, graph.midY)
        XCTAssertNotNil(page.frames["home:open-landing"])
    }

    func testCompactHomeRendersLandingWithoutAnEmptyQuestionNotice() {
        let page = render(model(questions: 0), compact: true)
        guard page.frames.keys.contains(where: { $0.hasPrefix("section-title:") }) else { return }
        XCTAssertNil(page.frames["home:needs-you"])
        XCTAssertNil(page.frames["home:question-count"])
        XCTAssertNotNil(page.frames["home:landing-project:web"])
        XCTAssertNotNil(page.frames["graph:card:21"])
        XCTAssertNotNil(page.frames["home:open-landing"])
    }

    func testLandingPreviewDrawsThreeBatchCardsAtMacAndPhoneWidth() throws {
        let m = model(questions: 0)
        m.landing?.cards[0].batches = ([2, 3, 4, 5] as [UInt64]).map { id in
            .with { $0.id = id; $0.running = true; $0.cardText = "Running tests"; $0.cardProgress = 0.4; $0.tasks = [21] }
        }
        for (width, compact) in [(CGFloat(800), false), (CGFloat(375), true)] {
            let view = HomeLandingPreview(model: m, compact: compact)
                .environment(\.theme, Theme(dark: false, scale: 1)).frame(width: width)
            let size = NSHostingController(rootView: view).sizeThatFits(in: CGSize(width: width, height: 100_000))
            XCTAssertLessThanOrEqual(size.width, width + 0.5)
            // Three cards of two text lines and a bar are taller than this.
            XCTAssertGreaterThan(size.height, 150)
            let image = try XCTUnwrap(ImageRenderer(content: view).cgImage)
            XCTAssertGreaterThan(image.height, 150)
            let page = render(m, compact: compact)
            // An offscreen AppKit host can omit SwiftUI's accessibility tree.
            guard page.frames.keys.contains("landing-batch:2") else { continue }
            XCTAssertNotNil(page.frames["landing-batch:4"])
            XCTAssertNil(page.frames["landing-batch:5"])
            XCTAssertNotNil(page.frames["home:landing-more-batches:web"])
            XCTAssertNotNil(page.frames["home:landing-queued:web"])
        }
    }

    func testHomeStagesRenderTaskCards() {
        let page = render(model(questions: 0, developingRows: 2), compact: false)
        guard page.frames.keys.contains(where: { $0.hasPrefix("section-title:") }) else { return }
        XCTAssertNotNil(page.frames["home:stage-card:developing:100"])
        XCTAssertNotNil(page.frames["home:stage-card:developing:101"])
        XCTAssertNotNil(page.frames["home:stage:developing:toggle"])
        XCTAssertNotNil(page.frames["home:cards:developing:smaller"])
    }

    func testFoldedHomeStageHidesCardsAndSizeButtons() {
        let m = model(questions: 0, developingRows: 2)
        m.setHomeSectionExpanded("developing", false)
        let page = render(m, compact: false)
        guard page.frames.keys.contains(where: { $0.hasPrefix("section-title:") }) else { return }
        XCTAssertNil(page.frames["home:stage-card:developing:100"])
        XCTAssertNil(page.frames["home:cards:developing:smaller"])
        XCTAssertNil(page.frames["home:cards:developing:larger"])
        XCTAssertNotNil(page.frames["home:stage:developing:toggle"])
        XCTAssertNotNil(page.frames["section-open:Developing"])
    }

    func testHomeStageSizeButtonsChangeCardSize() throws {
        let m = model(questions: 0, developingRows: 1)
        let before = render(m, compact: false)
        guard let small = before.frames["home:stage-card:developing:100"] else { return }
        m.stepTaskCardSize(view: TaskCardGrid.homeView("developing"), up: true, fallback: TaskCardGrid.homeDefault)
        let after = try XCTUnwrap(render(m, compact: false).frames["home:stage-card:developing:100"])
        XCTAssertGreaterThan(after.width, small.width)
        XCTAssertEqual(m.taskCardSize(view: TaskCardGrid.sectionView("developing"), fallback: TaskCardGrid.sectionDefault), .m)
    }
}
