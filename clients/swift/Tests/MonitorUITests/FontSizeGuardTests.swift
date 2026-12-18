// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import XCTest

/// Task #2835: no view hard-codes a font size. Text uses the theme's styles (`theme.body()` and the
/// like), which follow the tokens and the text zoom; only `Theme.swift` builds a font from a number.
final class FontSizeGuardTests: XCTestCase {
    /// `file:line: text` for each line of `source` with a literal font size.
    static func findings(in source: String, file: String) -> [String] {
        var out: [String] = []
        for (i, line) in source.split(separator: "\n", omittingEmptySubsequences: false).enumerated() {
            if line.range(of: #"\.system\(size:\s*[0-9]"#, options: .regularExpression) != nil {
                out.append("\(file):\(i + 1): \(line.trimmingCharacters(in: .whitespaces))")
            }
        }
        return out
    }

    func testTheGuardFlagsALiteralSize() {
        XCTAssertEqual(Self.findings(in: "a\nText(\"x\").font(.system(size: 9))\n", file: "F.swift").count, 1)
        XCTAssertEqual(Self.findings(in: "Text(\"x\").font(.system(size: 9))", file: "F.swift"), ["F.swift:1: Text(\"x\").font(.system(size: 9))"])
        XCTAssertTrue(Self.findings(in: "Text(\"x\").font(theme.body())\n.font(.system(size: s(MasonTokens.sizeTextBody)))", file: "F.swift").isEmpty)
    }

    func testNoViewHardCodesAFontSize() throws {
        let sources = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Sources")
        var found: [String] = []
        for module in ["MonitorUI", "MonitorPhone"] {
            let dir = sources.appendingPathComponent(module)
            let names = try FileManager.default.contentsOfDirectory(atPath: dir.path).filter { $0.hasSuffix(".swift") }.sorted()
            for name in names where !(module == "MonitorUI" && name == "Theme.swift") {
                let text = try String(contentsOf: dir.appendingPathComponent(name), encoding: .utf8)
                found += Self.findings(in: text, file: "\(module)/\(name)")
            }
        }
        XCTAssertEqual(found, [], "literal font sizes; use the theme's styles")
    }
}
