// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The iPhone's tab bar (#2313): four top-level destinations, each with its own navigation stack.
/// Nothing is drawn here; the SwiftUI side reads these rules.
public enum PhoneTab: Int, CaseIterable, Hashable, Sendable {
    case home, tasks, landing, more

    public var title: String {
        switch self {
        case .home: return "Home"
        case .tasks: return "Tasks"
        case .landing: return "Landing"
        case .more: return "More"
        }
    }

    public var icon: String {
        switch self {
        case .home: return "house"
        case .tasks: return "list.bullet"
        case .landing: return "arrow.down.to.line"
        case .more: return "ellipsis"
        }
    }

    /// The tab that owns a page. Exhaustive on purpose: a new `Page` case does not compile until
    /// it is given a tab.
    public static func owning(_ page: Page) -> PhoneTab {
        switch page {
        case .home: return .home
        case .task, .section, .graph, .timeline: return .tasks
        case .landing, .landed, .landingBatch, .landingHistory, .landingQueue, .landingDebts: return .landing
        case .usage, .projects, .hosts, .releases, .release, .downloads, .diagnosis, .health, .settings, .pipeline: return .more
        }
    }

    /// The Home tab's badge: the attention count, none at zero.
    public static func attentionBadge(_ n: UInt32) -> Int? { n == 0 ? nil : Int(n) }
}

/// The tabs' stacks and which tab shows.
public struct PhoneTabNav: Equatable, Sendable {
    public var selected: PhoneTab = .home
    public private(set) var navs: [PhoneTab: PhoneNav] = [:]
    public init() {}

    public func stack(_ tab: PhoneTab) -> [Page] { navs[tab]?.stack ?? [] }
    public var current: PhoneNav { navs[selected] ?? PhoneNav() }

    /// Choosing a page: select the tab that owns it and push it there. Home is a tab, not a push.
    public mutating func show(_ page: Page) {
        let tab = PhoneTab.owning(page)
        selected = tab
        if page == .home { return }
        var n = navs[tab] ?? PhoneNav()
        n.select(page)
        navs[tab] = n
    }

    /// Choosing a page in the landscape split: the tab's stack becomes just that page, so the
    /// right pane shows it and the stack does not grow. Home is a tab, not a page.
    public mutating func selectInSplit(_ page: Page) {
        let tab = PhoneTab.owning(page)
        selected = tab
        if page == .home { return }
        var n = PhoneNav()
        n.select(page)
        navs[tab] = n
    }

    /// The model went to `page` by itself (push tap, `mason://` link, a link inside a page).
    /// Home on an empty stack is the resting state, not a push.
    public mutating func follow(_ page: Page) {
        let tab = PhoneTab.owning(page)
        if page == .home { return }
        selected = tab
        var n = navs[tab] ?? PhoneNav()
        n.follow(page)
        navs[tab] = n
    }

    /// The stack of `tab` as its navigation view reports it after a swipe back.
    public mutating func replace(_ pages: [Page], in tab: PhoneTab) {
        var n = navs[tab] ?? PhoneNav()
        n.replace(pages)
        navs[tab] = n
    }
}

/// The Tasks tab's search: title, task key or id, and project. Not the body.
public enum PhoneSearch {
    public static func matches(_ r: TaskRow, query: String) -> Bool {
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if q.isEmpty { return true }
        return [r.key, String(r.id), r.project, r.title].contains { $0.lowercased().contains(q) }
    }
}
