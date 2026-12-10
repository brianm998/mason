// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MasonTokens
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s147: at the sidebar's floor width a crowded row and a long section header fit the panel.
/// Pieces give way (model, typical range, then the line wraps; the title truncates) instead of
/// asking for more width than the panel has, which used to clip both edges.
@MainActor
final class SidebarFitTests: XCTestCase {
    private func needed<V: View>(_ view: V, width: CGFloat, scale: Double) -> CGSize {
        let host = NSHostingController(rootView: view.environment(\.theme, Theme(dark: false, scale: scale)))
        return host.sizeThatFits(in: CGSize(width: width, height: 10_000))
    }

    private func crowdedRow() -> TaskRow {
        var r = TaskRow()
        r.id = 1234
        r.key = "#1234"
        r.title = "Make the sidebar fit every row at narrow widths without clipping either edge"
        r.project = "a-project-with-a-long-name"
        r.state = "developing"
        r.activity = "running"
        r.inStateMs = 3_725_000
        r.typical = "usually 15 to 20 min"
        r.display = "deep (Opus medium, extended thinking)"
        r.progress = ["explore", "develop", "test", "review", "land"].enumerated().map { (i: Int, step: String) -> Mason_V1_ProgressCell in
            var c = Mason_V1_ProgressCell()
            c.step = step
            c.state = i < 1 ? .filled : (i == 1 ? .part : .empty)
            if i == 1 {
                c.done = 212
                c.total = 340
                c.unit = "tests"
                c.message = "running the slow integration suite against every fixture"
            }
            return c
        }
        return r
    }

    func testRowAndHeaderFitAtTheFloorWidth() {
        let model = MonitorModel()
        model.connected = true
        var section = SidebarSection()
        section.state = "needs_attention"
        section.title = "Waiting for you, with a section title far too long for the panel"
        section.count = 12345
        let floor = CGFloat(MasonTokens.sizeSidebarWidthMin)
        for scale in [1.0, 1.5] {
            let width = floor * CGFloat(MonitorModel.sidebarFactor(scale: scale))
            let row = needed(RowView(row: crowdedRow(), selected: false, canAct: model.canAct, clock: model.live, store: model.progress, go: { _ in }, approve: { _ in }), width: width, scale: scale)
            XCTAssertLessThanOrEqual(row.width, width + 0.5, "row at \(scale)x needs \(row.width) of \(width)")
            let header = needed(SectionHeader(model: model, section: section), width: width, scale: scale)
            XCTAssertLessThanOrEqual(header.width, width + 0.5, "header at \(scale)x needs \(header.width) of \(width)")
        }
    }
}

/// Task #2218: the sidebar's task cards, drawn offscreen at the narrowest and widest panel widths.
@MainActor
final class SidebarCardRenderTests: XCTestCase {
    private func row(state: String) -> TaskRow {
        var r = TaskRow()
        r.id = 77; r.key = "#77"; r.title = "A card in the sidebar with a title long enough to wrap"; r.project = "mason"
        r.state = state; r.inStateMs = 90_000; r.typical = "usually 5 min"; r.display = "deep"
        r.issue = 9; r.blockers = [1, 2]
        return r
    }

    private func render(width: CGFloat, selected: Bool, state: String = "developing") -> NSBitmapImageRep? {
        let model = MonitorModel()
        let view = RowView(row: row(state: state), selected: selected, canAct: false, clock: model.live, store: model.progress,
                           go: { _ in }, approve: { _ in })
            .frame(width: width)
            .environment(\.theme, Theme(dark: false, scale: 1))
        let r = ImageRenderer(content: view)
        r.scale = 1
        return r.cgImage.map { NSBitmapImageRep(cgImage: $0) }
    }

    func testCardsFollowThePanelWidthAtBothEnds() throws {
        for w in [CGFloat(MasonTokens.sizeSidebarWidthMin), CGFloat(MasonTokens.sizeSidebarWidthMax)] {
            let rep = try XCTUnwrap(render(width: w, selected: false))
            XCTAssertEqual(CGFloat(rep.pixelsWide), w)
            // The side padding is bare panel; the card's fill starts inside it.
            let inside = try XCTUnwrap(rep.colorAt(x: 14, y: 14)?.usingColorSpace(.sRGB))
            let edge = try XCTUnwrap(rep.colorAt(x: 1, y: 14)?.usingColorSpace(.sRGB))
            XCTAssertNotEqual(inside.greenComponent, edge.greenComponent, "card fill at \(w)")
        }
    }

    func testSelectedCardHasAnAccentRingNotATint() throws {
        let plain = try XCTUnwrap(render(width: 300, selected: false))
        let ringed = try XCTUnwrap(render(width: 300, selected: true))
        XCTAssertEqual(plain.pixelsHigh, ringed.pixelsHigh)
        let a = try XCTUnwrap(plain.colorAt(x: Int(Theme(dark: false, scale: 1).spacing) + 1, y: 40)?.usingColorSpace(.sRGB))
        let b = try XCTUnwrap(ringed.colorAt(x: Int(Theme(dark: false, scale: 1).spacing) + 1, y: 40)?.usingColorSpace(.sRGB))
        XCTAssertNotEqual(a.blueComponent, b.blueComponent)
    }

    func testTheMetaLineHasNoCellsPieceAndStillGivesWay() {
        XCTAssertEqual(MetaFit.choose(available: 400, spacing: 8, duration: 40, typical: 60, cells: nil, model: 80, icon: 16), .all)
        XCTAssertEqual(MetaFit.choose(available: 150, spacing: 8, duration: 40, typical: 60, cells: nil, model: 80, icon: 16), .noModel)
        XCTAssertEqual(MetaFit.choose(available: 60, spacing: 8, duration: 40, typical: 60, cells: nil, model: 80, icon: 16), .wrapped)
    }
}
