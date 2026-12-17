// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
@testable import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s586: the notification bar shows three rows, then a scroll view with a resize handle; every
/// row has a dismiss X; a button brings dismissed rows back. Offscreen only: no window.
@MainActor
final class NotificationBarTests: XCTestCase {
    private func model(rows: Int, text: (Int) -> String = { "Notification number \($0)" }) -> MonitorModel {
        let m = MonitorModel()
        m.connected = true
        var h = HeaderView()
        h.banners = (0..<rows).map { i in
            var b = Mason_V1_Banner()
            b.kind = "info"
            b.project = "p"
            b.text = text(i)
            return b
        }
        m.header = h
        return m
    }

    /// The frames the bar reported, by id.
    private var probed: [String: CGRect] = [:]

    private func laidOut(_ m: MonitorModel, width: CGFloat = 600) -> NSHostingView<AnyView> {
        probed = [:]
        let view = NSHostingView(rootView: AnyView(
            BannersView(model: m, windowHeight: 2000, onProbe: { [self] in probed = $0 })
                .environment(\.theme, Theme(dark: false, scale: 1))))
        view.frame = CGRect(x: 0, y: 0, width: width, height: 2000)
        // Row heights arrive as preferences, so lay out until they have been applied.
        for _ in 0..<5 {
            view.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        return view
    }

    private func height(_ view: NSHostingView<AnyView>) -> CGFloat { view.fittingSize.height }

    private func identifiers(_ view: NSView) -> Set<String> { Set(probed.keys) }

    func testTenRowsAreAsTallAsThreePlusTheHandle() {
        let three = height(laidOut(model(rows: 3)))
        let ten = height(laidOut(model(rows: 10)))
        XCTAssertGreaterThan(three, 0)
        XCTAssertEqual(ten, three + 10, accuracy: 1, "ten rows show three rows and the 10 pt handle")
    }

    func testThreeRowsHaveNoScrollViewAndNoHandle() {
        let ids = identifiers(laidOut(model(rows: 3)))
        XCTAssertFalse(ids.contains("notifications-resize"))
        XCTAssertFalse(ids.contains("notifications-scroll"))
        let more = identifiers(laidOut(model(rows: 4)))
        XCTAssertTrue(more.contains("notifications-resize"), "ids: \(more.sorted())")
    }

    func testEveryRowHasADismissButton() {
        let m = model(rows: 3)
        let ids = identifiers(laidOut(m))
        for key in m.notificationRows().map(\.key) {
            XCTAssertTrue(ids.contains("dismiss:\(key)"), "no dismiss button for \(key)")
        }
    }

    func testShowHiddenButtonAppearsAndTheTopRowEndsBeforeIt() {
        let m = model(rows: 2, text: { "A long notification, number \($0), that has to wrap beside the button " + String(repeating: "word ", count: 12) })
        XCTAssertFalse(identifiers(laidOut(m)).contains("show-hidden-notifications"))
        m.dismissNotification(m.notificationRows()[1].key)
        let view = laidOut(m)
        _ = view
        guard let button = probed["show-hidden-notifications"], let text = probed["banner:0-text"] else {
            return XCTFail("button or top row text not found: \(probed.keys.sorted())")
        }
        XCTAssertLessThanOrEqual(text.maxX, button.minX + 0.5)
    }

    func testPauseRowHasNoXmarkButItsDismiss() {
        let m = MonitorModel()
        m.connected = true
        var b = Mason_V1_Banner()
        b.kind = "paused"
        b.project = "p"
        b.mode = "all"
        b.text = "p is paused"
        var h = HeaderView()
        h.banners = [b]
        m.header = h
        let ids = identifiers(laidOut(m))
        XCTAssertTrue(ids.contains("collapse-pause:0"))
        XCTAssertEqual(ids.filter { $0.hasPrefix("dismiss:") }.count, 1)
    }

    /// s927: a 1 pt line sits on each boundary between neighbouring rows, none above or below.
    func testDividersSitBetweenRowsOnly() {
        let m = model(rows: 3, text: { $0 == 1 ? "A long notification that has to wrap onto several lines. " + String(repeating: "word ", count: 30) : "Short \($0)" })
        _ = laidOut(m, width: 400)
        let dividers = probed.filter { $0.key.hasPrefix("divider:") }
        XCTAssertEqual(dividers.count, 2, "ids: \(probed.keys.sorted())")
        guard let one = probed["divider:1"], let two = probed["divider:2"],
              let t0 = probed["banner:0-text"], let t1 = probed["banner:1-text"], let t2 = probed["banner:2-text"]
        else { return XCTFail("frames missing: \(probed.keys.sorted())") }
        XCTAssertEqual(one.height, 1, accuracy: 0.01)
        XCTAssertEqual(two.height, 1, accuracy: 0.01)
        XCTAssertEqual(t1.height, t0.height, accuracy: 1, "a long row is one line, truncated (#951)")
        XCTAssertLessThanOrEqual(t0.maxY, one.minY + 0.5)
        XCTAssertLessThanOrEqual(one.maxY, t1.minY + 0.5)
        XCTAssertLessThanOrEqual(t1.maxY, two.minY + 0.5)
        XCTAssertLessThanOrEqual(two.maxY, t2.minY + 0.5)
        XCTAssertGreaterThan(one.minY, t0.minY, "nothing above the first row")
    }

    /// #951: a row with detail has a "?" button; a short row without has none; the dialog shows
    /// the summary, the detail and an "Open task #N" action.
    func testDetailsButtonAndDialog() {
        let m = MonitorModel()
        m.connected = true
        var ci = Mason_V1_Banner()
        ci.kind = "ci_watch"
        ci.text = "mason: red on the base branch, waiting for a second red run"
        ci.detail = "mason: red on the base branch, waiting for a second red run: smoke. #42 is fixing it."
        var short = Mason_V1_Banner()
        short.kind = "warn"
        short.text = "Just a note"
        var h = HeaderView()
        h.banners = [ci, short]
        m.header = h
        let ids = identifiers(laidOut(m))
        let rows = m.notificationRows()
        XCTAssertTrue(ids.contains("details:\(rows[0].key)"), "ids: \(ids.sorted())")
        XCTAssertFalse(ids.contains("details:\(rows[1].key)"))
        XCTAssertEqual(rows[0].taskNumbers, [42])
        m.notificationDetailKey = rows[0].key
        let view = laidOut(m)
        _ = view
        let host = NSHostingView(rootView: BannersView(model: m).detailSheet(rows[0])
            .environment(\.theme, Theme(dark: false, scale: 1)))
        host.frame = CGRect(x: 0, y: 0, width: 500, height: 400)
        host.layoutSubtreeIfNeeded()
        XCTAssertGreaterThan(host.fittingSize.height, 0)
    }

    /// #1736: the "?" dialog of a row with a very long detail and 20 tasks stays within its bounds
    /// at the smallest and largest text scale, and keeps every task action and Close.
    func testLongDetailDialogStaysBounded() {
        let checks = (1...20).map { "mason #\(100 + $0) test step, suite number \($0)" }
        let m = MonitorModel()
        m.connected = true
        var b = Mason_V1_Banner()
        b.kind = "info"
        b.text = "masond f57eac71 is built and tested, and will take over when these finish: " + checks.joined(separator: ", ")
        b.detail = b.text + ", or at 12:00 at the latest. " + String(repeating: "More words that wrap. ", count: 40)
        var h = HeaderView()
        h.banners = [b]
        m.header = h
        let row = m.notificationRows()[0]
        XCTAssertGreaterThanOrEqual(row.taskNumbers.count, 20)
        for scale in [0.8, 2.0] {
            var frames: [String: CGRect] = [:]
            let host = NSHostingView(rootView: BannersView(model: m, windowHeight: 2000, onProbe: { frames.merge($0) { $1 } })
                .detailSheet(row, theme: Theme(dark: false, scale: scale))
                .environment(\.theme, Theme(dark: false, scale: scale)))
            host.frame = CGRect(x: 0, y: 0, width: 640 * scale, height: 560 * scale)
            for _ in 0..<5 {
                host.layoutSubtreeIfNeeded()
                RunLoop.main.run(until: Date().addingTimeInterval(0.02))
            }
            let fit = host.fittingSize
            XCTAssertLessThanOrEqual(fit.width, BannersView.detailMaxWidth * scale + 0.5, "scale \(scale)")
            XCTAssertLessThanOrEqual(fit.height, BannersView.detailMaxHeight * scale + 0.5, "scale \(scale)")
            XCTAssertGreaterThan(fit.height, 0)
            XCTAssertNotNil(frames["notification-detail-close"], "scale \(scale): \(frames.keys.sorted())")
            for n in row.taskNumbers {
                guard let f = frames["open-task:\(n)"] else { XCTFail("no action for #\(n)"); continue }
                XCTAssertGreaterThanOrEqual(f.width, 16, "#\(n) button collapsed at scale \(scale)")
                XCTAssertLessThanOrEqual(f.maxX, host.frame.width + 0.5, "#\(n) outside the dialog at scale \(scale)")
            }
        }
        let title = BannersView.detailTitle(row.text)
        XCTAssertLessThanOrEqual(title.count, 91, "title: \(title)")
        XCTAssertLessThanOrEqual(title.count, row.text.count)
        XCTAssertNotNil(BannersView.listParts(row.detail), "detail: \(row.detail.prefix(200))")
    }
}

/// s1789: pressing an extension notice's button sends the Raw POST. No window, no XCUITest.
@MainActor
final class NoticeActionPressTests: XCTestCase {
    private final class Log { var commands: [Mason_V1_Command] = [] }

    private func model(owner: Bool) -> (MonitorModel, Log) {
        let m = MonitorModel()
        m.connected = true
        m.isOwner = owner
        var b = Mason_V1_Banner()
        b.kind = "extension"
        b.level = "action"
        b.text = "2 horizon submissions to review"
        b.action = "notice:star/horizon-review"
        b.actionLabel = "Review"
        var h = HeaderView()
        h.banners = [b]
        m.header = h
        let log = Log()
        m.sender = { log.commands.append($0) }
        return (m, log)
    }

    func testPressingSendsTheRawPostAndShowsWorkingThenTheMessage() {
        let (m, log) = model(owner: true)
        XCTAssertEqual(m.notificationRows().first?.button, "Review")
        m.actOnNotice("notice:star/horizon-review")
        XCTAssertEqual(log.commands.count, 1)
        if case .raw(let r)? = log.commands.first?.body {
            XCTAssertEqual(r.method, "POST")
            XCTAssertEqual(r.path, "/notices/star/horizon-review/act")
        } else { XCTFail("expected a Raw command") }
        XCTAssertTrue(m.noticeWorking)
        m.actOnNotice("notice:star/horizon-review")
        XCTAssertEqual(log.commands.count, 1, "a second press while it works sends nothing")
        var r = Mason_V1_CommandResult()
        r.id = "notice-act"
        r.ok = true
        r.json = #"{"ok":true,"message":"Opened 2 reviews"}"#
        m.handle(result: r)
        XCTAssertFalse(m.noticeWorking)
        XCTAssertEqual(m.noticeResult, "Opened 2 reviews")
        XCTAssertEqual(m.notificationRows().count, 1, "the row stays")
    }

    func testReadOnlyViewerSendsNothing() {
        let (m, log) = model(owner: false)
        m.actOnNotice("notice:star/horizon-review")
        XCTAssertTrue(log.commands.isEmpty)
    }
}

/// #2985: a spoken row shows the speaker mark before its title. Offscreen only.
@MainActor
final class SpokenRowTests: XCTestCase {
    func testSpokenRowShowsSpeakerBeforeTitle() {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        m.header = HeaderView()
        m.announcer.handle(claim: "{\"speaker\":true,\"announcements\":[{\"key\":\"landed:3\",\"kind\":\"landed\",\"sentence\":\"Task 3 landed.\",\"title\":\"Task 3 landed.\",\"target\":\"mason://task/3\",\"speech\":true,\"sound\":false}]}")
        var probed: [String: CGRect] = [:]
        let view = NSHostingView(rootView: AnyView(
            BannersView(model: m, windowHeight: 2000, onProbe: { probed = $0 })
                .environment(\.theme, Theme(dark: false, scale: 1))))
        view.frame = CGRect(x: 0, y: 0, width: 600, height: 2000)
        for _ in 0..<5 {
            view.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.02))
        }
        guard let marker = probed["spoken-marker"], let title = probed["spoken:landed:3-text"] else {
            return XCTFail("missing frames: \(probed.keys.sorted())")
        }
        XCTAssertLessThanOrEqual(marker.maxX, title.minX)
    }
}
