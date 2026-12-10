// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task 2188: the top bar's card for each account level: symbol, glyph and colour family.
final class ProviderLevelTests: XCTestCase {
    func testEveryLevelHasItsSymbolGlyphAndTone() {
        let want: [(String, String, String, ProviderTone)] = [
            ("ok", "checkmark.circle.fill", "✓", .ok),
            ("low", "minus.circle.fill", "−", .caution),
            ("extra", "dollarsign.circle.fill", "$", .caution),
            ("full", "gauge.with.dots.needle.100percent", "▮", .error),
            ("waiting", "clock.fill", "◷", .error),
            ("paused", "pause.circle.fill", "⏸", .error),
            ("down", "icloud.slash.fill", "⚡", .error),
            ("not_logged_in", "lock.fill", "🔒", .error),
            ("unknown", "questionmark.circle", "?", .neutral),
        ]
        XCTAssertEqual(want.count, ProviderLevel.allCases.count)
        for (word, symbol, glyph, tone) in want {
            let l = ProviderLevel(word: word)
            XCTAssertEqual(l.rawValue, word)
            XCTAssertEqual(l.symbol, symbol, word)
            XCTAssertEqual(l.glyph, glyph, word)
            XCTAssertEqual(l.tone, tone, word)
        }
    }

    func testUnknownOrEmptyLevelWordIsUnknown() {
        XCTAssertEqual(ProviderLevel(word: "exploded"), .unknown)
        XCTAssertEqual(ProviderLevel(word: ""), .unknown)
        XCTAssertEqual(ProviderLevel(word: "OK"), .unknown)
    }

    private func status(_ name: String, label: String = "", level: String = "", text: String = "",
                        priority: Int64? = nil) -> Mason_V1_ProviderStatus {
        var p = Mason_V1_ProviderStatus()
        p.name = name
        p.label = label
        p.level = level
        p.levelText = text
        if let priority { p.priority = priority; p.hasPriority_p = true }
        return p
    }

    func testChipTakesLabelLevelAndHoverText() {
        let c = ProviderChip(status("claude_api_key", label: "Claude API", level: "low", text: "Running low: 5-hour 82%"))
        XCTAssertEqual(c.name, "claude_api_key")
        XCTAssertEqual(c.label, "Claude API")
        XCTAssertEqual(c.level, .low)
        XCTAssertEqual(c.levelText, "Running low: 5-hour 82%")
        XCTAssertEqual(c.accessibilityLabel, "Claude API: Running low: 5-hour 82%")
    }

    func testChipFallsBackToTheNameAndAKnownSentence() {
        let c = ProviderChip(status("codex", level: "nonsense"))
        XCTAssertEqual(c.label, "codex")
        XCTAssertEqual(c.level, .unknown)
        XCTAssertEqual(c.levelText, "Status unknown: no report from this account yet.")
    }

    func testChipsFollowTheOwnersPriorityOrder() {
        let chips = ProviderChip.ordered([status("c"), status("b", priority: 2), status("a", priority: 1)])
        XCTAssertEqual(chips.map(\.name), ["a", "b", "c"])
    }
}
