// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest
#if canImport(AppKit)
import AppKit
#endif

@testable import MonitorCore

/// s586: the notification bar's rows have stable keys, can be dismissed and shown again, and the
/// bar's height is remembered and clamped.
@MainActor
final class NotificationRowsTests: XCTestCase {
    private func banner(_ kind: String, project: String = "p", mode: String = "", session: UInt64 = 0, _ text: String) -> Mason_V1_Banner {
        var b = Mason_V1_Banner()
        b.kind = kind
        b.project = project
        b.mode = mode
        b.session = session
        b.text = text
        return b
    }

    private func model(_ banners: [Mason_V1_Banner], prefs: Preferences = MemoryPreferences()) -> MonitorModel {
        let m = MonitorModel(preferences: prefs)
        m.connected = true
        setHeader(m, banners)
        return m
    }

    private func setHeader(_ m: MonitorModel, _ banners: [Mason_V1_Banner]) {
        var h = HeaderView()
        h.banners = banners
        m.header = h
    }

    private func keys(_ m: MonitorModel) -> [String] { m.notificationRows().map(\.key) }

    func testKeysSurviveReorderingAndChangeWithTheText() {
        let a = banner("ci", "CI still red on run 5; #9 covered it")
        let b = banner("info", "Something else")
        let m = model([a, b])
        let before = Set(keys(m))
        setHeader(m, [b, a])
        XCTAssertEqual(Set(keys(m)), before)
        setHeader(m, [banner("ci", "CI still red on run 6; #9 covered it"), b])
        XCTAssertNotEqual(Set(keys(m)), before)
        XCTAssertEqual(Set(keys(m)).intersection(before).count, 1)
    }

    func testDismissHidesOnlyThatRow() {
        let m = model([banner("a", "one"), banner("b", "two")])
        let all = keys(m)
        m.dismissNotification(all[0])
        XCTAssertEqual(keys(m), [all[1]])
        XCTAssertEqual(m.hiddenNotificationCount(), 1)
    }

    func testPruneForgetsAGoneRowAndItShowsAgainWhenItReturns() {
        let a = banner("a", "one")
        let m = model([a, banner("b", "two")])
        let key = keys(m)[0]
        m.dismissNotification(key)
        setHeader(m, [banner("b", "two")])
        XCTAssertEqual(m.hiddenNotificationCount(), 0)
        setHeader(m, [a, banner("b", "two")])
        XCTAssertTrue(keys(m).contains(key))
        XCTAssertEqual(m.hiddenNotificationCount(), 0)
    }

    func testShowHiddenClearsOnlyThePresentOnes() {
        let m = model([banner("a", "one"), banner("b", "two")])
        let all = keys(m)
        m.dismissNotification(all[0])
        m.dismissNotification("gone-key")
        XCTAssertEqual(m.hiddenNotificationCount(), 1)
        m.showHiddenNotifications()
        XCTAssertEqual(keys(m), all)
        XCTAssertEqual(m.hiddenNotificationCount(), 0)
    }

    func testDismissalsAndHeightSurviveANewModel() {
        let prefs = MemoryPreferences()
        let banners = [banner("a", "one"), banner("b", "two")]
        let m = model(banners, prefs: prefs)
        let key = keys(m)[0]
        m.dismissNotification(key)
        m.setNotificationHeight(123)
        let again = model(banners, prefs: prefs)
        XCTAssertEqual(again.hiddenNotificationCount(), 1)
        XCTAssertFalse(keys(again).contains(key))
        XCTAssertEqual(again.notificationHeight, 123)
    }

    func testClientRowsKeepTheirIDs() {
        let m = MonitorModel()
        m.connected = false
        XCTAssertEqual(m.notificationRows().map(\.key), ["connection"])
    }

    func testHeightClamp() {
        let clamp = MonitorModel.clampNotificationHeight
        XCTAssertEqual(clamp(5, 30, 300, 1000), 30)
        XCTAssertEqual(clamp(900, 30, 300, 1000), 300)
        XCTAssertEqual(clamp(900, 30, 900, 1000), 600)
        XCTAssertEqual(clamp(100, 30, 300, 1000), 100)
        // A tiny window never squeezes the bar below one row.
        XCTAssertEqual(clamp(100, 30, 300, 20), 30)
    }

    /// #951: a long or multi-line text becomes one short line with the whole text as detail.
    func testOneLineKeepsTheWholeTextAsDetail() {
        let short = MonitorModel.oneLine("Paused for p")
        XCTAssertEqual(short.text, "Paused for p")
        XCTAssertEqual(short.detail, "")
        let long = "Landing is frozen for p:\nonly the fix task lands " + String(repeating: "until green ", count: 12)
        let one = MonitorModel.oneLine(long)
        XCTAssertFalse(one.text.contains("\n"))
        XCTAssertLessThanOrEqual(one.text.count, MonitorModel.notificationTextLimit)
        XCTAssertEqual(one.detail, long)
    }

    func testRowsCarryDetailAndTaskNumbers() {
        var b = banner("ci_watch", "p: 2 red CI jobs being fixed")
        b.detail = "p: 2 red CI jobs being fixed: #7, #9"
        var plain = banner("warn", "Short")
        plain.level = "warning"
        b.level = "warning"
        let m = model([b, plain])
        let rows = m.notificationRows()
        XCTAssertTrue(rows[0].hasDetails)
        XCTAssertEqual(rows[0].taskNumbers, [7, 9])
        XCTAssertFalse(rows[1].hasDetails)
        m.readOnlyReason = String(repeating: "because of a long reason ", count: 8)
        let ro = m.notificationRows().first { $0.clientID == "read-only" }
        XCTAssertEqual(ro?.hasDetails, true)
        XCTAssertTrue(ro?.detail.contains("long reason") == true)
    }
}

/// s929: info banners make no bar row and appear in the status-line summary.
@MainActor
final class NotificationLevelTests: XCTestCase {
    private func banner(_ kind: String, _ level: String, _ text: String) -> Mason_V1_Banner {
        var b = Mason_V1_Banner()
        b.kind = kind
        b.level = level
        b.text = text
        return b
    }

    func testOnlyActionAndWarningMakeRowsAndInfoIsSummarised() {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        var h = HeaderView()
        h.banners = [
            banner("push_auth", "action", "star: push refused"),
            banner("ci_watch", "info", "mason: 2 red CI jobs being fixed: #935, #836"),
            banner("landing_frozen", "warning", "Landing is frozen for mason"),
        ]
        var u = Mason_V1_UpdateInfo()
        u.daemonText = "Updating masond: building 4259e0bc…"
        u.daemonLevel = "info"
        h.update = u
        m.header = h
        XCTAssertEqual(m.notificationRows().map(\.text), ["star: push refused", "Landing is frozen for mason"])
        XCTAssertEqual(m.infoSummary, "masond updating · 2 CI jobs being fixed")
        XCTAssertEqual(m.infoNotices.count, 2)
    }

    /// #1259: a stopped tracker is an action row with the full text as detail and an Open button.
    func testAStoppedTrackerBannerIsAnActionRowThatOpensItsPage() {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        var h = HeaderView()
        var b = banner("tracker", "action", "mason: the tracker poll stopped: Auth: token is not set")
        b.detail = "mason: the tracker poll stopped: Auth: token is not set. Edit /c/projects/mason.toml and run `mason project reload --project mason`."
        b.target = "mason://landing"
        h.banners = [b]
        m.header = h
        let rows = m.notificationRows()
        XCTAssertEqual(rows.count, 1)
        XCTAssertEqual(rows[0].button, "Open")
        XCTAssertTrue(rows[0].detail.contains("/c/projects/mason.toml"))
        // Cleared: the header has no banner, so the row is gone.
        h.banners = []
        m.header = h
        XCTAssertTrue(m.notificationRows().isEmpty)
    }

    func testNoLevelStaysARow() {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        var h = HeaderView()
        h.banners = [banner("x", "", "old daemon")]
        m.header = h
        XCTAssertEqual(m.notificationRows().count, 1)
        XCTAssertEqual(m.infoSummary, "")
    }

    /// #1556: each advice state has its words, the (i) text is what the daemon sent, and the
    /// commit count is still found in the daemon's sentence.
    func testTheDaemonUpdateAdviceHasWordsAndTheDaemonsWhy() {
        let words = ["none": "Not needed", "wait": "Can wait for quiet", "soon": "Update soon", "now": "Update now"]
        for (advice, badge) in words {
            let m = MonitorModel(preferences: MemoryPreferences())
            m.connected = true
            var h = HeaderView()
            var u = Mason_V1_UpdateInfo()
            u.daemonText = "masond is 100 commits behind develop (41f57481 → 61d8a179)."
            u.daemonCanUpdate = true
            u.advice = advice
            u.adviceHeadline = "headline"
            u.adviceWhy = "100 commits changed 29 files.\n  #1528 A cancelled run starts no agent"
            h.update = u
            m.header = h
            XCTAssertEqual(m.daemonAdviceBadge, badge)
            XCTAssertEqual(m.daemonAdviceWhy, u.adviceWhy)
            XCTAssertEqual(m.daemonCommitsBehind, 100)
        }
        XCTAssertEqual(MonitorModel.adviceBadge(""), "")
    }
    /// s1800: a banner's command reaches its row (so the "?" dialog shows it with Copy), makes the
    /// row have details, and Copy puts exactly that text on a pasteboard.
    func testACommandReachesTheRowAndCopiesWhole() {
        let cmd = "sudo -u masonnode -H security unlock-keychain /Users/masonnode/Library/Keychains/mason-signing.keychain-db"
        var b = banner("keychain-locked", "action", "node marmot restarted and its signing keychain is locked")
        b.command = cmd
        let plain = banner("node", "action", "node x went away")
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        var h = HeaderView()
        h.banners = [b, plain]
        m.header = h
        let rows = m.notificationRows()
        XCTAssertEqual(rows.first { $0.daemonKind == "keychain-locked" }?.command, cmd)
        XCTAssertTrue(rows.first { $0.daemonKind == "keychain-locked" }?.hasDetails ?? false)
        XCTAssertEqual(rows.first { $0.daemonKind == "node" }?.command, "")
        var copied: String?
        XCTAssertTrue(CommandPasteboard.copy(rows[0].command) { copied = $0; return true })
        XCTAssertEqual(copied, cmd)
        #if canImport(AppKit)
        // A real pasteboard where the session has one (a node with no login session has none).
        let board = NSPasteboard(name: NSPasteboard.Name("mason.test.\(UUID().uuidString)"))
        if CommandPasteboard.write(cmd, to: board) { XCTAssertEqual(board.string(forType: .string), cmd) }
        board.releaseGlobally()
        #endif
    }
}

/// An https remote's credentials banner has no SSH key picker; a GitHub one offers "Use SSH instead…", to owners.
@MainActor
final class GitCredentialsRowsTests: XCTestCase {
    private func model(owner: Bool, label: String) -> MonitorModel {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        m.isOwner = owner
        var b = Mason_V1_Banner()
        b.kind = "git_credentials"
        b.level = "action"
        b.text = "p: the remote is http(s)"
        b.actionLabel = label
        var h = HeaderView()
        h.banners = [b]
        m.header = h
        return m
    }

    func testGithubRemoteOffersUseSSHInsteadToTheOwnerOnly() {
        XCTAssertEqual(model(owner: true, label: "Use SSH instead…").notificationRows().first?.button, "Use SSH instead…")
        XCTAssertNil(model(owner: false, label: "Use SSH instead…").notificationRows().first?.button)
        let texts = model(owner: true, label: "Use SSH instead…").visibleItems().flatMap(\.texts)
        XCTAssertFalse(texts.contains("Choose SSH key…"))
        XCTAssertTrue(texts.contains("Use SSH instead…"))
    }

    func testOtherRemotesHaveNoButton() {
        XCTAssertNil(model(owner: true, label: "").notificationRows().first?.button)
    }
}

/// s1789: an extension notice's banner has its own button.
@MainActor
final class NoticeActionRowsTests: XCTestCase {
    private func model(owner: Bool, _ b: Mason_V1_Banner) -> MonitorModel {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.connected = true
        m.isOwner = owner
        var h = HeaderView()
        h.banners = [b]
        m.header = h
        return m
    }

    private func notice() -> Mason_V1_Banner {
        var b = Mason_V1_Banner()
        b.kind = "extension"
        b.level = "action"
        b.text = "2 horizon submissions to review"
        b.action = "notice:star/horizon-review"
        b.actionLabel = "Review"
        return b
    }

    func testNoticeBannerHasItsButtonAndUiID() {
        let rows = model(owner: true, notice()).notificationRows()
        XCTAssertEqual(rows.count, 1)
        XCTAssertEqual(rows[0].button, "Review")
        XCTAssertEqual(rows[0].uiID, "notice:star/horizon-review")
    }

    func testNoticeButtonFallsBackToOpen() {
        var b = notice()
        b.actionLabel = ""
        XCTAssertEqual(model(owner: true, b).notificationRows()[0].button, "Open")
    }

    func testReadOnlyViewerGetsNoButton() {
        XCTAssertNil(model(owner: false, notice()).notificationRows()[0].button)
    }

    func testTargetOnlyBannerIsUnchanged() {
        var b = Mason_V1_Banner()
        b.kind = "tracker"
        b.level = "action"
        b.text = "stopped"
        b.target = "mason://landing"
        let row = model(owner: true, b).notificationRows()[0]
        XCTAssertEqual(row.button, "Open")
        XCTAssertEqual(row.uiID, "banner:0")
    }

    func testActPath() {
        XCTAssertEqual(MonitorModel.noticeActPath("notice:star/horizon-review"), "/notices/star/horizon-review/act")
        XCTAssertNil(MonitorModel.noticeActPath("notice:star"))
        XCTAssertNil(MonitorModel.noticeActPath(""))
    }
}
