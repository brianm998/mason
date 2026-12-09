// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2147: the progress bar on a task graph card, drawn offscreen (ImageRenderer).
@MainActor
final class GraphCardBarTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func node(_ id: UInt64, slot: UInt32 = 0) -> Mason_V1_GraphNode {
        var n = Mason_V1_GraphNode()
        n.id = id; n.key = "#\(id)"; n.title = "task \(id)"; n.project = "web"; n.slot = slot
        n.status = "running"; n.statusText = "running"
        return n
    }

    private func model(cellsFor ids: [UInt64]) -> MonitorModel {
        let m = MonitorModel()
        var sec = SidebarSection(); sec.state = "developing"; sec.title = "Developing"
        for id in ids {
            var r = TaskRow(); r.id = id; r.key = "#\(id)"; r.state = "developing"
            var c = Mason_V1_ProgressCell()
            c.step = "develop"; c.state = .part; c.run = 1; c.done = 50; c.total = 200; c.totalSource = .sourceReported
            r.progress = [c]
            sec.rows.append(r)
        }
        var sb = SidebarView(); sb.sections = [sec]
        m.sidebar = sb
        return m
    }

    private func render<V: View>(_ v: V) -> NSBitmapImageRep? {
        let r = ImageRenderer(content: v.environment(\.theme, theme))
        r.scale = 1
        guard let cg = r.cgImage else { return nil }
        return NSBitmapImageRep(cgImage: cg)
    }

    private func rgb(_ rep: NSBitmapImageRep, x: Int, y: Int) -> [Double] {
        let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.sRGB)
        return [Double(c?.redComponent ?? -1), Double(c?.greenComponent ?? -1), Double(c?.blueComponent ?? -1)]
    }

    private func differs(_ a: [Double], _ b: [Double]) -> Bool { zip(a, b).contains { abs($0 - $1) > 0.06 } }

    func testBarDrawsInTheBottomInsetWithAQuarterFilled() throws {
        let m = model(cellsFor: [1])
        let rep = try XCTUnwrap(render(TaskGraphCard(node: node(1), showProject: false, model: m)))
        let y = Int(TaskGraphGeometry.cardHeight) - 4
        let card = rgb(rep, x: 48, y: 10)
        let filled = rgb(rep, x: 6 + 10, y: y), track = rgb(rep, x: 6 + 60, y: y)
        XCTAssertTrue(differs(filled, card), "filled part")
        XCTAssertTrue(differs(track, card), "track")
        XCTAssertTrue(differs(filled, track), "filled differs from track")
        // 84 pt wide: the filled part ends near 21 pt.
        XCTAssertTrue(differs(rgb(rep, x: 6 + 17, y: y), rgb(rep, x: 6 + 26, y: y)))
        XCTAssertFalse(differs(rgb(rep, x: 6 + 17, y: y), filled))
        XCTAssertFalse(differs(rgb(rep, x: 6 + 26, y: y), track))
    }

    func testACardWithoutCellsHasNoBar() throws {
        let m = model(cellsFor: [])
        let rep = try XCTUnwrap(render(TaskGraphCard(node: node(1), showProject: false, model: m)))
        let y = Int(TaskGraphGeometry.cardHeight) - 4
        XCTAssertFalse(differs(rgb(rep, x: 16, y: y), rgb(rep, x: 48, y: 10)))
        XCTAssertFalse(differs(rgb(rep, x: 66, y: y), rgb(rep, x: 48, y: 10)))
    }

    func testAProgressMessageEvaluatesOnlyItsCardsBar() {
        let m = model(cellsFor: [1, 2])
        var v = TaskGraphView()
        v.nodes = [node(1, slot: 0), node(2, slot: 1)]
        let r = ImageRenderer(content: AnyView(TaskGraphCanvas(model: m, graph: v).environment(\.theme, theme)))
        r.scale = 1
        func draw() {
            var n = 0
            while n < 10, RunLoop.main.run(mode: .default, before: Date()) { n += 1 }
            _ = r.cgImage
            n = 0
            while n < 10, RunLoop.main.run(mode: .default, before: Date()) { n += 1 }
            _ = r.cgImage
        }
        draw()
        let before = LiveProgressCounter.n
        var p = Mason_V1_StepProgress()
        p.task = 2
        var c = Mason_V1_ProgressCell()
        c.step = "develop"; c.state = .part; c.run = 1; c.done = 100; c.total = 200; c.totalSource = .sourceReported
        p.progress = c
        p.nowMs = 1_000_000
        m.apply(progress: p)
        draw()
        XCTAssertLessThanOrEqual(LiveProgressCounter.n - before, 2, "only task 2's bar")
    }

    /// Task #2173: the five cards of the owner's screenshot render, and no two text frames in a card intersect.
    func testNoTwoTextFramesOfACardIntersect() throws {
        let ids: [UInt64] = [2172, 2171, 2170, 2169, 2168]
        let m = model(cellsFor: ids)
        for id in ids {
            var n = node(id)
            n.title = "Task graph cards: text overlaps above the progress bar; reserve space or drop text"
            n.statusText = "develop"
            for scale in [1.5, 2.0, 3.0] {
                XCTAssertNotNil(render(TaskGraphCard(node: n, showProject: true, scale: scale, model: m)))
                let l = TaskGraphGeometry.cardLayout(scale: scale, titleLines: 99, hasStatus: true, hasProject: true, hasCount: true)
                let frames = TaskGraphGeometry.textFrames(scale: scale, layout: l, hasCount: true)
                for (i, a) in frames.enumerated() {
                    for b in frames[(i + 1)...] { XCTAssertFalse(a.intersects(b), "\(id) at \(scale): \(a) \(b)") }
                }
            }
        }
    }
}
