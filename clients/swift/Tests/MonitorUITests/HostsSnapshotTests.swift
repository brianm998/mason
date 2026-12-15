// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// Home's Hosts section and the task page's Running on line drawn offscreen (ImageRenderer;
/// nothing is put on screen). No golden files: the states are compared with each other, and when
/// `HOSTS_SNAPSHOT_DIR` names a folder the pictures are written there.
@MainActor
final class HostsSnapshotTests: XCTestCase {
    // The same recorded view as MonitorCoreTests/HostsTests (the test targets cannot share code).
    private static let json = #"""
    {"status": "ok", "github": {"enabled": true}, "hosts": [
      {"kind": "local", "name": "this Mac", "status": "held for heat: die 95 °C", "runs": []},
      {"kind": "node", "name": "marmot", "status": "accepting, 2 of 4 jobs", "runs": [
        {"task": {"id": "7", "key": "mason #7", "title": "Fix the thing", "project": "mason",
                  "state": "developing", "activity": "writing the tests"},
         "kind": "agent", "name": "develop", "host": "node:marmot", "sinceMs": "1000"},
        {"kind": "batch", "name": "b12", "host": "node:marmot"}]},
      {"kind": "github", "name": "GitHub", "status": "6 of 20 runners", "runs": [
        {"task": {"id": "9", "key": "mason #9", "title": "Other", "state": "testing"},
         "kind": "check", "name": "cargo-workspace", "host": "github:macos",
         "sinceMs": "61000", "url": "https://github.com/o/r/actions/runs/1"}]}]}
    """#

    private func model() throws -> MonitorModel {
        let m = MonitorModel()
        m.home = try HomeView(jsonString: Self.json)
        return m
    }

    private func render<V: View>(_ v: V, name: String, width: CGFloat = 520, bare: Bool = false) -> [UInt8]? {
        let themed = v.environment(\.theme, Theme(dark: false, scale: 1)).environment(\.colorScheme, .light)
        let content: AnyView = bare
            ? AnyView(themed)
            : AnyView(themed.padding(16).frame(width: width, alignment: .leading).background(Color.white))
        let r = ImageRenderer(content: content)
        r.scale = 2
        guard let cg = r.cgImage, cg.width > 100, cg.height > 40,
              let png = NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:])
        else { return nil }
        if let dir = ProcessInfo.processInfo.environment["HOSTS_SNAPSHOT_DIR"] {
            try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
            try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
        }
        return [UInt8](png)
    }

    func testHomeWithThreeHostsRendersAndTheSectionIsHiddenWithoutHosts() throws {
        XCTAssertNotNil(render(HostsSection(model: try model()), name: "hosts-home"))
        XCTAssertNil(render(HostsSection(model: MonitorModel()), name: "hosts-none", bare: true))
    }

    func testTheCardsAreOnePerTaskAndPlainForARunNoTaskOwns() throws {
        let m = try model()
        let cards = Hosts.cards(m.home!.hosts[1])
        XCTAssertEqual(cards.tasks.count, 1)
        XCTAssertEqual(cards.other.count, 1)
        XCTAssertTrue(Hosts.cards(m.home!.hosts[0]).tasks.isEmpty)
        let h = m.home!.hosts
        XCTAssertEqual("hosts:card:\(h[1].name):\(cards.tasks[0].row.id)", "hosts:card:marmot:7")
        XCTAssertNotNil(render(HostsSection(model: m), name: "hosts-cards"))
    }

    func testThePhoneLayoutRendersCardsNotDisclosures() throws {
        let m = try model()
        let phone = render(HostsSection(model: m, compact: true), name: "hosts-phone", width: 375)
        XCTAssertNotNil(phone)
        XCTAssertNotEqual(phone, render(HostsSection(model: m), name: "hosts-wide", width: 375))
    }

    func testTheTaskPageShowsRunningOnWithTwoEntriesAndWithNone() throws {
        let m = try model()
        let runs = Array(m.home!.hosts[1].runs + m.home!.hosts[2].runs)
        let two = render(RunningOnLine(model: m, text: Hosts.runningOn(runs, now: 100_000) ?? "", runs: runs), name: "running-on-two")
        let none = render(RunningOnLine(model: m, text: Hosts.runningOn([], now: 0) ?? "", runs: []), name: "running-on-none")
        XCTAssertNotNil(two)
        XCTAssertNotNil(none)
        XCTAssertNotEqual(two, none)
    }

    func testTappingARunsTaskLinkGoesToThatTask() throws {
        let m = try model()
        let r = m.home!.hosts[1].runs[0]
        XCTAssertTrue(Hosts.hasLink(r))
        // The row's link calls exactly this.
        m.go(.task(r.task.id))
        XCTAssertEqual(m.page, .task(7))
    }

    // MARK: Layout (#2851): the section's height follows its tallest card.

    private static func github(tasks n: Int) -> String {
        let runs = (1...max(n, 1)).map { i in
            """
            {"task": {"id": "\(100 + i)", "key": "mason #\(100 + i)", "title": "A task with a fairly long title number \(i)", "state": "testing"},
             "kind": "check", "name": "cargo-workspace-with-a-long-name-\(i)", "host": "github:macos", "sinceMs": "61000",
             "url": "https://github.com/o/r/actions/runs/\(i)"},
            {"task": {"id": "\(100 + i)", "key": "mason #\(100 + i)", "title": "A task with a fairly long title number \(i)", "state": "testing"},
             "kind": "check", "name": "swift-clients", "host": "github:macos", "sinceMs": "5000",
             "url": "https://github.com/o/r/actions/runs/\(i + 50)"}
            """
        }.joined(separator: ",")
        return #"{"status": "ok", "github": {"enabled": true}, "hosts": [{"kind": "github", "name": "GitHub", "status": "6 of 20 runners", "runs": [\#(n == 0 ? "" : runs)]}]}"#
    }

    private final class Frames { var section = CGRect.zero; var cards: [CGRect] = []; var below = CGRect.zero }

    private struct SectionKey: PreferenceKey {
        static var defaultValue: CGRect { .zero }
        static func reduce(value: inout CGRect, nextValue: () -> CGRect) { value = nextValue() }
    }
    private struct BelowKey: PreferenceKey {
        static var defaultValue: CGRect { .zero }
        static func reduce(value: inout CGRect, nextValue: () -> CGRect) { value = nextValue() }
    }

    private func measure(_ m: MonitorModel, width: CGFloat = 400) -> Frames {
        let f = Frames()
        let v = VStack(alignment: .leading, spacing: 0) {
            HostsSection(model: m)
                .background(GeometryReader { g in Color.clear.preference(key: SectionKey.self, value: g.frame(in: .named(HostCardFramesKey.space))) })
            Text("Compilation (all projects)")
                .background(GeometryReader { g in Color.clear.preference(key: BelowKey.self, value: g.frame(in: .named(HostCardFramesKey.space))) })
        }
        .coordinateSpace(name: HostCardFramesKey.space)
        .onPreferenceChange(SectionKey.self) { f.section = $0 }
        .onPreferenceChange(BelowKey.self) { f.below = $0 }
        .onPreferenceChange(HostCardFramesKey.self) { f.cards = $0 }
        _ = render(v, name: "hosts-layout", width: width)
        return f
    }

    private func assertContained(_ f: Frames, cards: Int, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertEqual(f.cards.count, cards, file: file, line: line)
        for c in f.cards {
            XCTAssertGreaterThanOrEqual(f.section.maxY + 0.5, c.maxY, file: file, line: line)
        }
        XCTAssertGreaterThanOrEqual(f.below.minY + 0.5, f.section.maxY, file: file, line: line)
    }

    func testSectionContainsThreeTaskCardsAndTheNextSectionStartsBelowIt() throws {
        let m = MonitorModel()
        m.home = try HomeView(jsonString: Self.github(tasks: 3))
        assertContained(measure(m), cards: 1)
    }

    func testSectionContainsOneCardAndAnIdleHost() throws {
        let m = MonitorModel()
        m.home = try HomeView(jsonString: Self.github(tasks: 1))
        assertContained(measure(m), cards: 1)
        m.home = try HomeView(jsonString: Self.github(tasks: 0))
        assertContained(measure(m), cards: 1)
    }

    func testSectionFollowsACardThatGrowsAfterFirstLayout() throws {
        let m = MonitorModel()
        m.home = try HomeView(jsonString: Self.github(tasks: 1))
        let before = measure(m)
        m.home = try HomeView(jsonString: Self.github(tasks: 3))
        let after = measure(m)
        assertContained(after, cards: 1)
        XCTAssertGreaterThan(after.section.height, before.section.height)
    }
}
