// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
#if canImport(AppKit)
import AppKit
#elseif canImport(UIKit)
import UIKit
#endif

/// Puts text on the pasteboard whole (the Copy button of a command the owner should run, s1800).
/// `sink` writes the text and says whether it took; the default is the system pasteboard.
public enum CommandPasteboard {
    @discardableResult
    public static func copy(_ s: String, into sink: (String) -> Bool = CommandPasteboard.system) -> Bool {
        sink(s)
    }

    public static func system(_ s: String) -> Bool {
        #if canImport(AppKit)
        return write(s, to: .general)
        #else
        UIPasteboard.general.string = s
        return true
        #endif
    }

    #if canImport(AppKit)
    public static func write(_ s: String, to board: NSPasteboard) -> Bool {
        board.clearContents()
        return board.setString(s, forType: .string)
    }
    #endif
}

/// One row of the notification bar: what it is, not where it sits.
public struct NotificationRow: Equatable, Identifiable {
    public enum Kind: String { case client, push, health, paused, banner, pending, spoken }
    /// Stable across refreshes and reordering; what a dismissal is kept under.
    public let key: String
    public var id: String { key }
    public let kind: Kind
    /// The accessibility id of the row (and of its button).
    public let uiID: String
    public let text: String
    /// The action button's title, if the row has one.
    public let button: String?
    public let icon: String?
    /// The daemon banner's kind, which picks its image.
    public let daemonKind: String?
    /// Index into `header.banners` (daemon banners, and the expanded pause).
    public let bannerIndex: Int?
    /// Collapsed pause banners drawn as icons in this row.
    public let collapsed: [Int]
    /// The pending issue's number.
    public let issue: Int?
    /// Which client row this is (`connection`, `daemon-update`, …).
    public let clientID: String?
    /// The rest of `text` (#951): the reason, the error, what the owner can do. May be empty.
    public var detail: String = ""
    /// A command the owner should run, shown in the "?" dialog in a block with a Copy button (s1800).
    public var command: String = ""
    /// It was spoken or sounded (#2985): the speaker marker shows before the title.
    public var spoken: Bool = false
    /// The `mason://` page a spoken row opens, and what a folded summary stood for.
    public var spokenTarget: String = ""
    public var parts: [SpokenPart] = []
    /// Which banner this is whatever it says (#3775): unlike `key`, a changed text or countdown
    /// keeps it, so only an arrival or a departure moves. Unique among the rows.
    public var motionKey: String = ""

    /// A row with more to say than its one line: the "?" button shows on it.
    public var hasDetails: Bool { !detail.isEmpty || !command.isEmpty || text.count > MonitorModel.notificationTextLimit }

    /// Every task the row names (`#12`), once each, in the order named: "Open task #N" actions.
    public var taskNumbers: [Int] {
        var seen: [Int] = []
        let all = text + "\n" + detail
        var rest = Substring(all)
        while let r = rest.range(of: #"#(\d+)"#, options: .regularExpression) {
            if let n = Int(rest[r].dropFirst()), !seen.contains(n) { seen.append(n) }
            rest = rest[r.upperBound...]
        }
        return seen
    }
}

extension NotificationRow {
    func with(text: String, detail: String) -> NotificationRow {
        var r = NotificationRow(key: key, kind: kind, uiID: uiID, text: text, button: button, icon: icon, daemonKind: daemonKind,
                                bannerIndex: bannerIndex, collapsed: collapsed, issue: issue, clientID: clientID)
        r.detail = detail
        r.command = command
        r.spoken = spoken
        r.spokenTarget = spokenTarget
        r.parts = parts
        return r
    }
}

extension MonitorModel {
    nonisolated public static let visibleNotificationRows = 3
    /// The longest one-line summary a row shows whole, in characters (#951).
    nonisolated public static let notificationTextLimit = 80

    /// A text as one short line and the rest: newlines become spaces and a text over the limit
    /// is cut at a word with an ellipsis; `detail` is the whole text when something was cut.
    public static func oneLine(_ text: String, detail: String = "") -> (text: String, detail: String) {
        let flat = text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        if flat.count <= notificationTextLimit {
            return (flat, detail.isEmpty && flat != text ? text : detail)
        }
        var cut = String(flat.prefix(notificationTextLimit - 1))
        if let i = cut.lastIndex(of: " "), cut.distance(from: cut.startIndex, to: i) > notificationTextLimit / 2 {
            cut = String(cut[..<i])
        }
        while let l = cut.last, " ,;:".contains(l) { cut.removeLast() }
        return (cut + "…", detail.isEmpty ? text : detail)
    }
    /// The share of the window the notification bar may take.
    public static let notificationWindowShare = 0.6

    static func bannerKey(_ b: Mason_V1_Banner) -> String {
        sanitizeKey("banner:\(b.kind):\(b.project):\(b.mode):\(b.session):\(b.text)")
    }

    private static func sanitizeKey(_ s: String) -> String {
        s.replacingOccurrences(of: "\n", with: " ")
    }

    /// An older daemon sends no level: its banners read as warnings, so they stay rows.
    static func isInfo(_ b: Mason_V1_Banner) -> Bool { b.level == "info" }

    /// The masond update is only progressing (fetching, building, testing, restarting).
    public var daemonUpdateIsInfo: Bool { updateInfo?.daemonLevel == "info" }

    /// Everything the bar leaves out, one line each, newest first as the daemon sent them.
    public var infoNotices: [String] {
        var out: [String] = []
        if !daemonUpdateText.isEmpty && daemonUpdateIsInfo { out.append(daemonUpdateText) }
        for b in header?.banners ?? [] where Self.isInfo(b) { out.append(b.text) }
        return out
    }

    /// The top bar's status line: "masond updating · 2 CI jobs being fixed". Empty when there
    /// is nothing quiet to say.
    public var infoSummary: String {
        var parts: [String] = []
        if !daemonUpdateText.isEmpty && daemonUpdateIsInfo { parts.append("masond updating") }
        var jobs = 0
        var other = 0
        for b in header?.banners ?? [] where Self.isInfo(b) {
            if let r = b.text.range(of: #"(\d+) red CI jobs? being fixed"#, options: .regularExpression) {
                jobs += Int(b.text[r].prefix { $0.isNumber }) ?? 0
            } else {
                other += 1
            }
        }
        if jobs > 0 { parts.append("\(jobs) CI job\(jobs == 1 ? "" : "s") being fixed") }
        if other > 0 { parts.append(other == 1 ? "1 notice" : "\(other) notices") }
        return parts.joined(separator: " · ")
    }

    public var monitorUpdateText: String? {
        if pendingRestart != nil { return "The new monitor is ready; restart to use it." }
        if let doing = updating { return doing }
        guard updateAvailable else { return updateError }
        return updateError ?? "A newer monitor is available (\(String(latestMonitor.prefix(8))))."
    }

    /// `/notices/<project>/<name>/act` for an action `notice:<project>/<name>`; nil for any other action.
    public static func noticeActPath(_ action: String) -> String? {
        guard action.hasPrefix("notice:") else { return nil }
        let rest = action.dropFirst("notice:".count)
        let parts = rest.split(separator: "/", omittingEmptySubsequences: false)
        guard parts.count == 2, !parts[0].isEmpty, !parts[1].isEmpty else { return nil }
        return "/notices/\(rest)/act"
    }

    /// Press an extension notice's button: run its action on the daemon.
    public func actOnNotice(_ action: String) {
        guard canAct, let path = Self.noticeActPath(action), !noticeWorking else { return }
        noticeWorking = true
        noticeResult = nil
        raw("POST", path, json: "{}", id: "notice-act")
    }

    /// Every notification now showing or dismissed, in display order.
    public func allNotificationRows() -> [NotificationRow] {
        _ = announcerRevision  // observed: a spoken alert redraws the bar
        var rows: [NotificationRow] = []
        func client(_ id: String, _ text: String, button: String? = nil, icon: String? = nil) {
            let one = Self.oneLine(text)
            var row = NotificationRow(key: id, kind: .client, uiID: id, text: one.text, button: button, icon: icon, daemonKind: nil,
                                      bannerIndex: nil, collapsed: [], issue: nil, clientID: id)
            row.detail = one.detail
            rows.append(row)
        }
        if refusedStatus != nil {
            client("monitor-refused", Self.refusedText, icon: "connection_lost")
        } else if !connected {
            client("connection", restartBannerText(now: clock) ?? linkStatus ?? (reconnecting ? "Daemon restarting, reconnecting…" : "Connection lost. Reconnecting…"), icon: restartBannerText(now: clock) == nil ? "connection_lost" : "update")
        }
        if daemonDown {
            client("daemon-down", restarting.map { "Daemon down: masond \($0.afterWhat)." } ?? "Daemon down: MASON has lost its daemon. Check that masond is running.", icon: "daemon_down")
        }
        if let why = readOnlyReason { client("read-only", "Read-only: \(why)", icon: "read_only") }
        if !daemonUpdateText.isEmpty && !daemonUpdateIsInfo {
            client("daemon-update", daemonUpdateText,
                   button: canUpdateDaemon ? (downloadURL.isEmpty ? daemonUpdateButton : "Download") : nil)
        }
        if let text = monitorUpdateText {
            client("monitor-update", text,
                   button: pendingRestart != nil ? "Restart to update" : canCancelMonitorUpdate ? "Cancel" : (updateAvailable && updating == nil ? "Update monitor" : nil), icon: "update")
        }
        let banners = header?.banners ?? []
        let firstPause = banners.firstIndex { $0.kind == "paused" }
        for (i, b) in banners.enumerated() {
            // Info is progress or already being handled: the top bar's status line, not a row.
            if Self.isInfo(b) { continue }
            let icon: String? = nil
            let key = Self.bannerKey(b)
            switch b.kind {
            case "push_auth":
                rows.append(NotificationRow(key: key, kind: .push, uiID: "push-auth:\(Self.pushAuthProject(b))", text: b.text,
                    button: canAct ? "Choose SSH key…" : nil, icon: icon, daemonKind: b.kind, bannerIndex: i, collapsed: [], issue: nil, clientID: nil))
            case "git_credentials":
                // An https remote with no credentials: no SSH key helps it. A GitHub remote can
                // be switched to SSH (the daemon sets the label only then); owner monitors only.
                rows.append(NotificationRow(key: key, kind: .banner, uiID: "git-credentials:\(Self.pushAuthProject(b))", text: b.text,
                    button: canAct && !b.actionLabel.isEmpty ? b.actionLabel : nil, icon: icon, daemonKind: b.kind, bannerIndex: i, collapsed: [], issue: nil, clientID: nil))
            case "health":
                rows.append(NotificationRow(key: key, kind: .health, uiID: "health-session:\(b.session)", text: b.text,
                    button: "Open session", icon: icon, daemonKind: b.kind, bannerIndex: i, collapsed: [], issue: nil, clientID: nil))
            case PairRequest.kind:
                // A phone asks to pair: Owner / Viewer / Deny, on owner monitors only (the row's
                // buttons are drawn from `pairRequestID`; they send nothing from a viewer).
                guard canAct, PairRequest.id(target: b.target) != nil else { continue }
                rows.append(NotificationRow(key: key, kind: .banner, uiID: "pair-request:\(b.target.dropFirst(PairRequest.targetPrefix.count))", text: b.text,
                    button: nil, icon: icon, daemonKind: b.kind, bannerIndex: i, collapsed: [], issue: nil, clientID: nil))
            case "paused":
                guard i == firstPause else { continue }
                for row in pauseRows() {
                    let k = row.expanded.map { Self.bannerKey(banners[$0]) }
                        ?? Self.sanitizeKey("paused-collapsed:" + row.collapsed.map { Self.bannerKey(banners[$0]) }.joined(separator: ","))
                    let first = row.expanded ?? row.collapsed.first
                    rows.append(NotificationRow(key: k, kind: .paused, uiID: row.expanded == nil ? "paused-collapsed-row" : "paused-row:\(row.expanded!)",
                        text: first.map { banners[$0].text } ?? "", button: nil, icon: nil, daemonKind: nil, bannerIndex: row.expanded,
                        collapsed: row.collapsed, issue: nil, clientID: nil))
                }
            default:
                // A banner that says where it leads (#1259) has an Open button that follows it.
                // An extension notice (s1789): its own button runs the extension's action.
                let notice = Self.noticeActPath(b.action) != nil
                let button: String? = notice
                    ? (canAct ? (b.actionLabel.isEmpty ? "Open" : b.actionLabel) : nil)
                    : (b.target.isEmpty ? nil : "Open")
                var row = NotificationRow(key: key, kind: .banner, uiID: notice ? b.action : "banner:\(i)", text: b.text,
                                          button: button, icon: icon, daemonKind: b.kind,
                                          bannerIndex: i, collapsed: [], issue: nil, clientID: nil)
                // The same alert was spoken: this banner is its row, marked, not a second one.
                row.spoken = announcer.spokenRows.contains { $0.kind == b.kind && !b.target.isEmpty && $0.target == b.target }
                rows.append(row)
            }
        }
        // The daemon's banners arrive as one line; an older daemon's long text is cut here.
        for i in rows.indices where rows[i].bannerIndex.map({ banners.indices.contains($0) }) == true {
            let b = banners[rows[i].bannerIndex!]
            let one = Self.oneLine(rows[i].text, detail: b.detail)
            rows[i] = rows[i].with(text: one.text, detail: one.detail)
            rows[i].command = b.command
        }
        for sr in announcer.spokenRows {
            let covered = banners.contains { !$0.target.isEmpty && $0.kind == sr.kind && $0.target == sr.target }
            if covered { continue }
            let one = Self.oneLine(sr.title)
            var row = NotificationRow(key: sr.key, kind: .spoken, uiID: sr.key, text: one.text, button: "Open", icon: nil, daemonKind: nil,
                                      bannerIndex: nil, collapsed: [], issue: nil, clientID: nil)
            row.detail = one.detail
            row.spoken = true
            row.spokenTarget = sr.target
            row.parts = sr.parts
            rows.append(row)
        }
        for p in header?.pendingIssues ?? [] {
            rows.append(NotificationRow(key: "issue:\(p.number)", kind: .pending, uiID: "pending:\(p.project):\(p.number)",
                text: p.title, button: nil, icon: nil, daemonKind: nil, bannerIndex: nil, collapsed: [], issue: Int(p.number), clientID: nil))
        }
        Self.fillMotionKeys(&rows, banners: banners)
        return rows
    }

    /// A daemon banner is known by what it is about, without its words; other rows by their key.
    private static func fillMotionKeys(_ rows: inout [NotificationRow], banners: [Mason_V1_Banner]) {
        var seen: [String: Int] = [:]
        for i in rows.indices {
            var id = rows[i].key
            if let at = rows[i].bannerIndex, banners.indices.contains(at) {
                let b = banners[at]
                id = "banner:\(b.kind):\(b.project):\(b.mode):\(b.session):\(b.target)"
            } else if !rows[i].collapsed.isEmpty {
                id = "paused-collapsed"
            }
            let n = seen[id, default: 0]
            seen[id] = n + 1
            rows[i].motionKey = n == 0 ? id : "\(id)#\(n)"
        }
    }

    private var dismissedKeys: [String] {
        _ = prefsRevision  // observed: a dismissal redraws the bar
        return (prefs.string(NotificationKeys.dismissed) ?? "").split(separator: "\n").map(String.init)
    }

    /// The rows the bar shows: everything not dismissed. Forgets dismissals whose row is gone.
    public func notificationRows() -> [NotificationRow] {
        let all = allNotificationRows()
        pruneDismissed(present: Set(all.map(\.key)))
        let hidden = Set(dismissedKeys)
        return all.filter { !hidden.contains($0.key) }
    }

    /// What the phone's one compact bar says: nothing without rows, the row's title for one, else
    /// the count. Dismissed rows are not counted.
    public struct PhoneNotificationSummary: Equatable {
        public let count: Int
        /// The single row's one-line title; nil with none or several rows.
        public let title: String?
        public var isEmpty: Bool { count == 0 }
        /// The words the bar shows: the title, or "3 notifications".
        public var label: String { title ?? "\(count) notification\(count == 1 ? "" : "s")" }
    }

    public func phoneNotificationSummary() -> PhoneNotificationSummary {
        let rows = notificationRows()
        guard rows.count == 1, let row = rows.first else {
            return PhoneNotificationSummary(count: rows.count, title: nil)
        }
        let flat = row.text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
        let title = flat.isEmpty ? (row.issue.map { "Issue #\($0)" } ?? "Notification") : flat
        return PhoneNotificationSummary(count: 1, title: title)
    }

    /// Dismissed rows that are present now.
    public func hiddenNotificationCount() -> Int {
        let hidden = Set(dismissedKeys)
        return allNotificationRows().filter { hidden.contains($0.key) }.count
    }

    public func dismissNotification(_ key: String) {
        var keys = dismissedKeys
        if !keys.contains(key) { keys.append(key) }
        prefs.setString(keys.joined(separator: "\n"), for: NotificationKeys.dismissed)
        prefsRevision &+= 1
    }

    /// Shows again every dismissed row that is present now.
    public func showHiddenNotifications() {
        let present = Set(allNotificationRows().map(\.key))
        let kept = dismissedKeys.filter { !present.contains($0) }
        prefs.setString(kept.joined(separator: "\n"), for: NotificationKeys.dismissed)
        prefsRevision &+= 1
    }

    func pruneDismissed(present: Set<String>? = nil) {
        // Before the first header the daemon's rows are unknown, so nothing can be said to be gone.
        guard header != nil else { return }
        let live = present ?? Set(allNotificationRows().map(\.key))
        let keys = dismissedKeys
        let kept = keys.filter { live.contains($0) }
        guard kept.count != keys.count else { return }
        prefs.setString(kept.joined(separator: "\n"), for: NotificationKeys.dismissed)
    }

    /// The chosen height of the scrolling bar (nil: the default, three rows).
    public var notificationHeight: Double? { _ = prefsRevision; return prefs.double(NotificationKeys.height) }

    public func setNotificationHeight(_ h: Double) {
        prefs.setDouble(h, for: NotificationKeys.height)
        prefsRevision &+= 1
    }

    /// At least one row, at most every row, and at most the window's share.
    public static func clampNotificationHeight(_ h: Double, oneRow: Double, total: Double, window: Double) -> Double {
        let upper = max(oneRow, min(total, window * notificationWindowShare))
        return min(max(h, oneRow), upper)
    }
}

enum NotificationKeys {
    static let dismissed = "notifications.dismissed.keys"
    static let height = "notifications.height"
}
