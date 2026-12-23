// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// Task #3314: the Provider settings dialog's commands and layout rules.
@MainActor
final class ProviderSettingsTests: XCTestCase {
    private func fixture() -> (MonitorModel, () -> [Mason_V1_Command]) {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = true
        var sent: [Mason_V1_Command] = []
        m.sender = { c in sent.append(c) }
        return (m, { sent })
    }

    static func view() -> Mason_V1_ProviderModelsView {
        var v = Mason_V1_ProviderModelsView()
        v.account = "claude"; v.adapter = "claude"; v.shared = true; v.sharedText = "shared by every claude account"
        func opt(_ m: String, _ n: String, cli: Bool = false) -> Mason_V1_ProviderModelOption {
            var o = Mason_V1_ProviderModelOption()
            o.model = m; o.name = n; o.cliDefault = cli
            return o
        }
        v.models = [opt("opus", "Opus"), opt("sonnet", "Sonnet"), opt("haiku", "Haiku"), opt("", "CLI default", cli: true)]
        func row(_ t: String, _ l: String, _ m: String) -> Mason_V1_ProviderModelRow {
            var r = Mason_V1_ProviderModelRow()
            r.tier = t; r.level = l; r.model = m; r.source = "built-in"
            return r
        }
        v.rows = [row("repeat_diagnose", "", "opus"), row("strong", "high", "opus"), row("deep", "high", "opus"),
                  row("deep", "low", "sonnet"), row("light", "low", "haiku"), row("diagnose", "", "opus")]
        return v
    }

    func testTierModelChoiceSendsSetTierModel() throws {
        let (m, sent) = fixture()
        m.setTierModel(adapter: "claude", tier: "deep", level: "low", model: "opus")
        let c = try XCTUnwrap(sent().first)
        guard case .setTierModel(let x)? = c.body else { return XCTFail("not SetTierModel") }
        XCTAssertEqual([x.adapter, x.tier, x.level, x.model], ["claude", "deep", "low", "opus"])
        XCTAssertEqual(m.pendingLabel(kind: "tier-model", name: "claude/deep/low"), "Saving model…")
        // A refusal is shown beside the dropdown and frees it.
        var r = Mason_V1_CommandResult()
        r.id = c.id; r.ok = false; r.error = "no such model"
        var s = Mason_V1_ServerMessage(); s.result = r
        m.apply(s)
        XCTAssertNil(m.pendingNamed("tier-model", "claude/deep/low"))
        XCTAssertEqual(m.namedError(kind: "tier-model", name: "claude/deep/low"), "no such model")
        XCTAssertEqual(ProviderSettings.note("{\"effort\":\"dropped\",\"note\":\"high is not offered by haiku\"}"), "high is not offered by haiku")
        XCTAssertNil(ProviderSettings.note("{}"))
    }

    func testLabelEditSendsSetProviderLabel() throws {
        let (m, sent) = fixture()
        m.setProviderLabel("claude_api_key", "Work account")
        let c = try XCTUnwrap(sent().first)
        guard case .setProviderLabel(let x)? = c.body else { return XCTFail("not SetProviderLabel") }
        XCTAssertEqual([x.name, x.label], ["claude_api_key", "Work account"])
        XCTAssertEqual(m.pendingLabel(kind: "provider-label", name: "claude_api_key"), "Saving name…")
        m.isOwner = false
        m.setProviderLabel("claude_api_key", "x")
        XCTAssertEqual(sent().count, 1, "a viewer sends nothing")
    }

    func testModelsListedStrongestFirst() {
        let v = Self.view()
        let groups = ProviderSettings.groups(v.rows)
        XCTAssertEqual(groups.map(\.heading), ["deep", "light", "strong", "diagnose", "repeat diagnose"])
        XCTAssertEqual(groups[0].rows.map(\.level), ["low", "high"])
        let choices = ProviderSettings.choices(v, for: v.rows[2])
        XCTAssertEqual(choices.map(\.title), ["Opus", "Sonnet", "Haiku", "CLI default", "Built-in (opus)"])
        XCTAssertEqual(ProviderSettings.selected(choices, row: v.rows[2])?.title, "Opus")
        XCTAssertEqual(ProviderSettings.rowTitle(v.rows[3]), "deep · low")
        var o = Mason_V1_ProviderModelOverride()
        o.project = "star"; o.model = "sonnet"
        XCTAssertEqual(ProviderSettings.overrideText(o), "project star: sonnet")
    }
}
