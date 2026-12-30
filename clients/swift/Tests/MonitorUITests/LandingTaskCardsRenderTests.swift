// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2220: Landing task cards, drawn offscreen (ImageRenderer).
@MainActor
final class LandingTaskCardsRenderTests: XCTestCase {
    private let theme = Theme(dark: false, scale: 1)

    private func item(_ t: UInt64, batch: UInt64 = 0) -> Mason_V1_TaskLanding {
        var i = Mason_V1_TaskLanding()
        i.task = t; i.key = "#\(t)"; i.title = "Task number \(t) with a longer title"; i.project = "web"
        if batch > 0 { i.status = "in_batch"; i.batch = batch; i.standing = "verifying" }
        else { i.status = "queued"; i.position = UInt32(t); i.why = "behind 1 batch" }
        return i
    }

    private func render<V: View>(_ v: V) -> NSBitmapImageRep? {
        let r = ImageRenderer(content: v.environment(\.theme, theme))
        r.scale = 1
        guard let cg = r.cgImage else { return nil }
        return NSBitmapImageRep(cgImage: cg)
    }

    func testATaskCardTakesTheInnerWidthAndGrowsWithIt() throws {
        let model = MonitorModel()
        let narrow = try XCTUnwrap(render(LandingTaskCard(model: model, item: item(1, batch: 3)).environment(\.landingInnerWidth, 200)))
        let wide = try XCTUnwrap(render(LandingTaskCard(model: model, item: item(1, batch: 3)).environment(\.landingInnerWidth, 460)))
        XCTAssertEqual(narrow.pixelsWide, 200)
        XCTAssertEqual(wide.pixelsWide, 460)
    }

    func testAProjectCardDrawsAtItsNarrowestAndWidestWithAGripLine() throws {
        var card = Mason_V1_ProjectLanding()
        card.project = "web"
        card.items = [item(1, batch: 3), item(2, batch: 3), item(4), item(5)]
        var b = Mason_V1_BatchLine()
        b.id = 3; b.running = true; b.phase = "running suites"
        b.members = ([1, 2] as [UInt64]).map { var m = Mason_V1_BatchMember(); m.task = $0; m.standing = "verifying"; return m }
        card.batches = [b]
        var g = Mason_V1_PlannedGroup(); g.ordinal = 1; g.tasks = [4]
        card.planned = [g]
        let model = MonitorModel()
        var widths: [Int] = []
        for w in [LandingCards.minWidth, LandingCards.maxWidth] {
            let view = ProjectLandingCard(model: model, card: card)
                .padding(8).frame(width: CGFloat(w))
                .environment(\.landingInnerWidth, LandingCards.innerWidth(cardWidth: w, padding: 8))
            let rep = try XCTUnwrap(render(view), "width \(w)")
            XCTAssertEqual(rep.pixelsWide, Int(w))
            widths.append(rep.pixelsHigh)
        }
        XCTAssertGreaterThan(widths[0], 0)
        // #4284: a freeze, a hold and "develop red" are one line each, however long their text.
        func height(_ c: Mason_V1_ProjectLanding, _ w: Double) throws -> Int {
            try XCTUnwrap(render(ProjectLandingCard(model: model, card: c).padding(8).frame(width: CGFloat(w)))).pixelsHigh
        }
        func troubled(_ words: String) -> Mason_V1_ProjectLanding {
            var c = card
            c.developRed = "develop red at 0123456789: \(words)"
            c.freezes = [.with { $0.project = "web"; $0.reason = words; $0.fixNote = words; $0.lifting = words }]
            c.holds = ["frozen: \(words)", "paused (\(words))"]
            return c
        }
        let long = Array(repeating: "fix #4101, #4102,", count: 40).joined(separator: " ")
        for w in [LandingCards.minWidth, LandingCards.maxWidth] {
            let short = try height(troubled("x"), w)
            XCTAssertGreaterThan(short, try height(card, w), "width \(w): the lines are drawn")
            XCTAssertEqual(try height(troubled(long), w), short, "width \(w)")
            XCTAssertEqual(try height(troubled("x\ny\nz"), w), short, "width \(w)")
        }
        let framed = try XCTUnwrap(render(
            LandingCardFrame(model: model, key: "web") { Text("x").frame(height: 120) }.frame(height: 160)))
        // The grip line is ink at the right edge, where the card has none otherwise.
        let x = framed.pixelsWide - 3
        let ink = (20..<140).contains { y in
            (framed.colorAt(x: x, y: y)?.usingColorSpace(.sRGB)?.alphaComponent ?? 0) > 0.2
        }
        XCTAssertTrue(ink, "the grip line is drawn")
    }

    /// #4283: the queue page draws a card for every waiting task, planned or not, and the
    /// project card does not grow with them.
    func testTheQueuePageDrawsEveryWaitingTask() throws {
        func project(_ n: Int) -> Mason_V1_ProjectLanding {
            var card = Mason_V1_ProjectLanding()
            card.project = "web"
            card.items = (1...n).map { item(UInt64($0)) }
            card.planned = (1...3).map { o in
                var g = Mason_V1_PlannedGroup(); g.ordinal = UInt32(o); g.tasks = [UInt64(o)]; g.endsText = "full"; return g
            }
            return card
        }
        let model = MonitorModel()
        func page(_ n: Int, compact: Bool) throws -> Int {
            model.landing = .with { $0.cards = n == 0 ? [] : [project(n)] }
            let width: CGFloat = compact ? 360 : 900
            let view = LandingQueueContent(model: model, project: "web", compact: compact)
                .frame(width: width).fixedSize(horizontal: false, vertical: true)
            let host = NSHostingController(rootView: view.environment(\.theme, theme))
            return Int(host.sizeThatFits(in: CGSize(width: width, height: 100_000)).height)
        }
        // Three planned tasks and then unplanned ones: each further card, or row of cards, adds height.
        for compact in [false, true] {
            let empty = try page(0, compact: compact)
            let few = try page(4, compact: compact), many = try page(24, compact: compact)
            XCTAssertLessThan(empty, few, "compact \(compact)")
            let box = TaskCardGrid.sectionDefault.box(zoom: 1)
            let rows = compact ? 20 : 20 / TaskCardGrid.columns(width: 900, size: TaskCardGrid.sectionDefault)
            XCTAssertGreaterThanOrEqual(many - few, (rows - 1) * Int(box.height), "compact \(compact)")
        }
        func cardHeight(_ n: Int) throws -> Int {
            try XCTUnwrap(render(ProjectLandingCard(model: model, card: project(n)).frame(width: 320))).pixelsHigh
        }
        XCTAssertEqual(try cardHeight(24), try cardHeight(4))
    }

    /// Task #4277: a bordered label of `lines` lines. `text` and `border` pick what is drawn; the
    /// layout is the same whichever is clear.
    private func label(lines: Int, scale: Double, text: Color, border: Color) throws -> NSBitmapImageRep {
        let t = Theme(dark: false, scale: scale)
        // Tall and deep glyphs at both ends of each line, where the corners are.
        let words = Array(repeating: "(jÉ| conflicts with #3593 |Égj)", count: lines).joined(separator: "\n")
        let view = Text(words).font(t.small(.semibold)).foregroundStyle(text).borderedLabel(border)
            .fixedSize().environment(\.theme, t)
        let r = ImageRenderer(content: view)
        r.scale = 1
        return NSBitmapImageRep(cgImage: try XCTUnwrap(r.cgImage))
    }

    private func alpha(_ rep: NSBitmapImageRep, _ x: Int, _ y: Int) -> Double {
        Double(rep.colorAt(x: x, y: y)?.alphaComponent ?? 0)
    }

    func testAWrappedLabelKeepsTheOneLineCornerRadius() throws {
        for scale in [1.0, 3.0] {
            let one = try label(lines: 1, scale: scale, text: .clear, border: .red)
            // A block that holds a whole corner: half the one-line label's height.
            let n = one.pixelsHigh / 2
            for lines in [3, 13] {
                let many = try label(lines: lines, scale: scale, text: .clear, border: .red)
                XCTAssertGreaterThan(many.pixelsHigh, one.pixelsHigh * 2)
                XCTAssertEqual(many.pixelsWide, one.pixelsWide)
                var differing = 0
                for x in 0..<n {
                    for y in 0..<n {
                        if abs(alpha(one, x, y) - alpha(many, x, y)) > 0.1 { differing += 1 }
                        let top = alpha(one, x, one.pixelsHigh - 1 - y)
                        if abs(top - alpha(many, x, many.pixelsHigh - 1 - y)) > 0.1 { differing += 1 }
                    }
                }
                XCTAssertEqual(differing, 0, "corners at scale \(scale), \(lines) lines")
            }
        }
    }

    func testALabelsBorderNeverTouchesItsText() throws {
        for scale in [1.0, 3.0] {
            for lines in [1, 3, 13] {
                let ink = try label(lines: lines, scale: scale, text: .green, border: .clear)
                let edge = try label(lines: lines, scale: scale, text: .clear, border: .red)
                XCTAssertEqual(ink.pixelsHigh, edge.pixelsHigh)
                var inked = 0, touching = 0
                for x in 0..<ink.pixelsWide {
                    for y in 0..<ink.pixelsHigh where alpha(ink, x, y) > 0.25 {
                        inked += 1
                        if alpha(edge, x, y) > 0.25 { touching += 1 }
                    }
                }
                XCTAssertGreaterThan(inked, 0)
                XCTAssertEqual(touching, 0, "scale \(scale), \(lines) lines")
            }
        }
    }

    /// Task #4279: a conflict label and the difficult chip are cut after three lines.
    func testALongConflictLabelIsAtMostThreeLines() throws {
        func height(evidence: String = "", difficult: String = "") throws -> Int {
            var i = item(1)
            i.difficult = difficult
            if !evidence.isEmpty {
                var c = Mason_V1_ConflictInfo(); c.with = "#9"; c.kind = "semantic"; c.evidence = evidence
                i.conflicts = [c]
            }
            return try XCTUnwrap(render(ConflictBadges(item: i).frame(width: 200))).pixelsHigh
        }
        let long = Array(repeating: "crates/daemon/src/conflict_view.rs:91 breaks literals", count: 13).joined(separator: "; ")
        let one = try height(evidence: "a.rs"), three = try height(evidence: "a.rs\nb.rs\nc.rs")
        XCTAssertLessThan(one, three)
        XCTAssertEqual(try height(evidence: long), three)
        // The chip starts with "difficult: ", so its three lines are as tall as the badge's.
        XCTAssertEqual(try height(difficult: long), try height(difficult: "a\nb\nc"))
        XCTAssertLessThan(try height(difficult: "a"), try height(difficult: long))
    }
}
