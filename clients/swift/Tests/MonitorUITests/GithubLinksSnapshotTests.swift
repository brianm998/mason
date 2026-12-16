// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Task #2664: GitHub links drawn offscreen (ImageRenderer) at Mac and iPhone widths.
@MainActor
final class GithubLinksSnapshotTests: XCTestCase {
    private func render<V: View>(_ v: V, width: CGFloat) -> NSImage? {
        let r = ImageRenderer(content: v.frame(width: width, alignment: .leading).environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 20, cg.height > 5 else { return nil }
        XCTAssertLessThanOrEqual(CGFloat(cg.width), width + 1, "clipped or overflowing")
        return NSImage(cgImage: cg, size: .zero)
    }

    private func png(_ i: NSImage?) -> Data? { i?.tiffRepresentation }

    private let widths: [CGFloat] = [900, 375]

    func testSuiteLineAndHeaderAndBatchLinks() {
        var s = Mason_V1_BatchSuiteProgress()
        s.name = "cargo-workspace"; s.place = "GitHub"; s.activity = "step 10 of 14 (run)"
        var plain = s
        plain.place = "marmot"
        s.url = "https://github.com/o/r/actions/runs/1"
        var b = Mason_V1_BatchLine()
        b.prURL = "https://github.com/o/r/pull/5"
        b.ci.url = "https://github.com/o/r/actions/runners"; b.ci.urlKind = "runners"
        var old = Mason_V1_BatchLine(); old.ci.url = "https://github.com/o/r/actions/runs/1"
        for w in widths {
            XCTAssertNotEqual(png(render(SuiteLine(suite: s), width: w)), png(render(SuiteLine(suite: plain), width: w)))
            XCTAssertNotNil(render(BatchGithubLinks(batch: b), width: w))
            XCTAssertNotNil(render(BatchGithubLinks(batch: old), width: w))
            let one = png(render(GithubHeaderLink(first: GithubLink(title: "a", url: URL(string: "https://github.com")!), rest: []), width: w))
            XCTAssertNotNil(one)
            XCTAssertNotNil(render(GithubLinkList(links: GithubLinks.batch(b)), width: w))
        }
    }

    func testTaskCardChipOnlyWhenActiveGithub() {
        var r = Mason_V1_TaskRow()
        r.id = 5; r.key = "#5"; r.project = "mason"; r.title = "A task"; r.state = "testing"
        let without = TaskCardContent(row: r)
        var l = Mason_V1_CiLink(); l.url = "https://github.com/o/r/actions/runs/1"; l.kind = "run"
        r.activeGithub = [l]
        let with = TaskCardContent(row: r)
        for w in [CGFloat(240), 340] {
            let a = png(render(TaskCard(content: without, size: .m, width: w), width: w))
            let b = png(render(TaskCard(content: with, size: .m, width: w), width: w))
            XCTAssertNotNil(a)
            XCTAssertNotEqual(a, b, "the chip did not show")
        }
    }
}
