// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// Frozen pre-s2852 scanner for output comparisons on small inputs.
private enum ReferenceLinkify {
    static let notTask = ["pr", "pull request", "batch", "debt", "issue"]
    static func isWebURL(_ s: String) -> Bool { Linkify.isWebURL(s) }

    static func segments(
        _ text: String, isKnownTask: (UInt64) -> Bool, ciLinks: [Mason_V1_CiLink] = []
    ) -> [LinkSegment] {
        let chars = Array(text)
        let labels = ciLinks.filter { !$0.label.isEmpty && isWebURL($0.url) }
            .sorted { $0.label.count > $1.label.count }
        var out: [LinkSegment] = []
        var plain = ""
        func flush() { if !plain.isEmpty { out.append(.text(plain)); plain = "" } }
        func isWord(_ c: Character) -> Bool { c.isLetter || c.isNumber || c == "_" }
        func matches(_ s: [Character], at i: Int) -> Bool {
            i + s.count <= chars.count && Array(chars[i..<i + s.count]) == s
        }
        var i = 0
        scan: while i < chars.count {
            let c = chars[i]
            let prevWord = i > 0 && isWord(chars[i - 1])
            // A CI label, exactly as the notes write it.
            if !prevWord {
                for l in labels {
                    let s = Array(l.label)
                    guard matches(s, at: i) else { continue }
                    let end = i + s.count
                    if end < chars.count, isWord(chars[end]), isWord(s[s.count - 1]) { continue }
                    flush()
                    out.append(.url(url: l.url, text: l.label))
                    i = end
                    continue scan
                }
            }
            // A bare URL.
            if (c == "h" || c == "H") && !prevWord, matches(Array("http"), at: i) || matches(Array("HTTP"), at: i) {
                var j = i
                while j < chars.count, !chars[j].isWhitespace, !"<>\"'".contains(chars[j]) { j += 1 }
                while j > i, ".,;:!?)]}".contains(chars[j - 1]) { j -= 1 }
                let s = String(chars[i..<j])
                if isWebURL(s) {
                    flush()
                    out.append(.url(url: s, text: s))
                    i = j
                    continue scan
                }
            }
            // A task number.
            if c == "#", !prevWord, i + 1 < chars.count, chars[i + 1].isASCII, chars[i + 1].isNumber {
                var j = i + 1
                while j < chars.count, chars[j].isASCII, chars[j].isNumber { j += 1 }
                let digits = String(chars[i + 1..<j])
                let before = String(chars[0..<i]).lowercased()
                let notATask = notTask.contains { w in
                    before.hasSuffix(w + " ") && (before.count == w.count + 1
                        || !isWord(Array(before)[before.count - w.count - 2]))
                } || before.hasSuffix("pull request's checks (")
                    || before.hasSuffix("(pr ") || before.hasSuffix("#")
                if !notATask, let n = UInt64(digits), isKnownTask(n) {
                    flush()
                    out.append(.task(id: n, text: "#" + digits))
                    i = j
                    continue scan
                }
                // "the pull request's checks (#7)": the pull request, when its URL is known.
                if before.hasSuffix("pull request's checks ("),
                   let l = labels.first(where: { $0.label == "PR #" + digits }) {
                    flush()
                    out.append(.url(url: l.url, text: "#" + digits))
                    i = j
                    continue scan
                }
                plain += "#" + digits
                i = j
                continue scan
            }
            plain.append(c)
            i += 1
        }
        flush()
        return out
    }
}

final class LinkifyTests: XCTestCase {
    private func ci(_ label: String, _ url: String = "https://example.org/check") -> CiLink {
        var link = CiLink()
        link.label = label
        link.url = url
        return link
    }

    func testMatchesOriginalScanner() {
        let corpus = [
            "", "#12 #005, #99 #18446744073709551616", "##12 #12a a#12 _#12",
            "PR #12, issue #5, BATCH #7, Debt #5, Pull Request #7, (pr #12)",
            "the pull request's checks (#7)", "PULL REQUEST'S CHECKS (#12)",
            "xissue #5 xPR #12 αpr #12 🐝PR #12 中文 #5 e\u{301} #7",
            "lint lint2 _lint lint_ lint fast; bad #7", "échec e\u{301}chec",
            "<https://example.org/a#12>, HTTP://example.org!). httpS://foo.bar",
            "http-http-http://a HTTPs://x HtTp://example.org http://a... #5",
            String(repeating: "🦊", count: 60) + " pull request's checks (#7) #12",
        ]
        let links = [ci("PR #7"), ci("lint"), ci("lint fast"), ci("échec"), ci("bad", "file:///tmp"), ci("")]
        let known: (UInt64) -> Bool = { [5, 7, 12].contains($0) }
        for list in [[], links] {
            for text in corpus {
                XCTAssertEqual(Linkify.segments(text, isKnownTask: known, ciLinks: list),
                               ReferenceLinkify.segments(text, isKnownTask: known, ciLinks: list), text)
            }
        }
    }

    func testBoundedScanWork() {
        let text = String(repeating: String(repeating: "a", count: 96) + " #12", count: 2_000)
        XCTAssertEqual(text.utf8.count, 200_000)
        var visits = 0
        let result = Linkify.segments(text, isKnownTask: { $0 == 12 }, visits: &visits)
        XCTAssertEqual(result.count, 4_000)
        XCTAssertEqual(result.filter { $0 == .task(id: 12, text: "#12") }.count, 2_000)
        XCTAssertGreaterThanOrEqual(visits, text.count)
        XCTAssertLessThan(visits, 2 * text.count)

        visits = 0
        let invalid = String(repeating: "http-", count: 2_000)
        XCTAssertEqual(Linkify.segments(invalid, isKnownTask: { _ in false }, visits: &visits), [.text(invalid)])
        XCTAssertLessThan(visits, 4 * invalid.count)
    }

    @MainActor
    func testPushesInvalidateOnlyForLinkChanges() {
        let model = MonitorModel()
        func push(_ ids: [UInt64], title: String) {
            var section = SidebarSection()
            section.rows = ids.map { id in
                var row = TaskRow()
                row.id = id
                row.title = title
                return row
            }
            var sidebar = SidebarView()
            sidebar.sections = [section]
            var message = Mason_V1_ServerMessage()
            message.view.view.body = .sidebar(sidebar)
            model.apply(message)
        }
        push([1, 2], title: "before")
        let text = "#1 #3 lint"
        let changes = ChangeCounter { _ = model.linkify(text) }
        let passes = model.linkifyPasses
        push([2, 1], title: "after")
        var detail = TaskDetailView()
        detail.row.id = 1
        detail.body = "updated"
        model.taskDetail = detail
        _ = model.linkify(text)
        XCTAssertEqual(changes.count, 0)
        XCTAssertEqual(model.linkifyPasses, passes)
        push([1, 2, 3], title: "new")
        XCTAssertEqual(changes.count, 1)
        changes.cancel()
        XCTAssertTrue(model.linkify(text).contains(.task(id: 3, text: "#3")))
        XCTAssertEqual(model.linkifyPasses, passes + 1)
        detail.ciLinks = [ci("lint")]
        model.taskDetail = detail
        XCTAssertEqual(model.linkify("lint"), [.url(url: detail.ciLinks[0].url, text: "lint")])
        XCTAssertTrue(model.linkify(text).contains(.url(url: detail.ciLinks[0].url, text: "lint")))
        detail.row.blockers = [4]
        model.taskDetail = detail
        XCTAssertTrue(model.isKnownTask(4))
    }

    @MainActor
    func testPlainTextBypassesCacheAndEvictionPreservesHotEntries() {
        let model = MonitorModel()
        for line in ["waiting 2m 31s", "compiled 43 files"] {
            XCTAssertEqual(model.linkify(line), [.text(line)])
        }
        XCTAssertEqual(model.linkCacheCount, 0)
        XCTAssertEqual(model.linkifyPasses, 0)
        for i in 1...512 { _ = model.linkify("#\(i)") }
        _ = model.linkify("#1")
        _ = model.linkify("#513")
        XCTAssertEqual(model.linkCacheCount, 512)
        _ = model.linkify("#1")
        XCTAssertEqual(model.linkifyPasses, 513)
        _ = model.linkify("#2")
        XCTAssertEqual(model.linkifyPasses, 514)
    }
}
