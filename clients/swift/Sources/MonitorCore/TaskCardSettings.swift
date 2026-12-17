// SPDX-License-Identifier: GPL-3.0-or-later

import CoreGraphics
import Foundation

/// Task #2216: the size of the shared task card, kept in the preferences under a key per view.
extension MonitorModel {
    static func taskCardKey(_ view: String) -> String { "taskCard.size.\(view)" }

    /// The view's card size: S when none was kept; `legacyScaleKey` names an older scale preference
    /// that stands in until the new key is written.
    public func taskCardSize(view: String, legacyScaleKey: String? = nil, fallback: TaskCardSize = .s) -> TaskCardSize {
        _ = prefsRevision
        if let n = prefs.string(Self.taskCardKey(view)), let s = TaskCardSize(name: n) { return s }
        if let k = legacyScaleKey, let d = prefs.double(k) { return TaskCardSize(legacyScale: d) }
        return fallback
    }

    /// Task #2990: whether the view's card size is Auto (stored as "auto"). A kept fixed size or an
    /// older scale preference means fixed; with nothing kept it is `autoDefault`.
    public func taskCardIsAuto(view: String, legacyScaleKey: String? = nil, autoDefault: Bool = false) -> Bool {
        _ = prefsRevision
        if let n = prefs.string(Self.taskCardKey(view)) {
            if n == TaskCardGrid.autoName { return true }
            if TaskCardSize(name: n) != nil { return false }
        }
        if let k = legacyScaleKey, prefs.double(k) != nil { return false }
        return autoDefault
    }

    /// The size a card list shows: the fixed size, or for Auto the size its grid last chose (`fallback` before it chose).
    public func taskCardShownSize(view: String, legacyScaleKey: String? = nil, fallback: TaskCardSize = .s, autoDefault: Bool = false) -> TaskCardSize {
        if taskCardIsAuto(view: view, legacyScaleKey: legacyScaleKey, autoDefault: autoDefault) { return taskCardAutoShown[view] ?? fallback }
        return taskCardSize(view: view, legacyScaleKey: legacyScaleKey, fallback: fallback)
    }

    /// The grid tells the model which size Auto shows now.
    public func reportTaskCardAutoSize(view: String, size: TaskCardSize) { taskCardAutoShown[view] = size }

    /// Returns the view to Auto.
    public func setTaskCardAuto(view: String) {
        prefs.setString(TaskCardGrid.autoName, for: Self.taskCardKey(view))
        prefsRevision &+= 1
    }

    /// Whether "+" (`up`) or "-" has a next size in this view.
    public func canStepTaskCardSize(view: String, up: Bool, legacyScaleKey: String? = nil, fallback: TaskCardSize = .s, autoDefault: Bool = false) -> Bool {
        let s = taskCardShownSize(view: view, legacyScaleKey: legacyScaleKey, fallback: fallback, autoDefault: autoDefault)
        return s.stepped(by: up ? 1 : -1) != s
    }

    /// Steps the view's card size up or down one size (from the size Auto shows, which makes it fixed); nothing happens at an end.
    public func stepTaskCardSize(view: String, up: Bool, legacyScaleKey: String? = nil, fallback: TaskCardSize = .s, autoDefault: Bool = false) {
        let s = taskCardShownSize(view: view, legacyScaleKey: legacyScaleKey, fallback: fallback, autoDefault: autoDefault)
        prefs.setString(s.stepped(by: up ? 1 : -1).name, for: Self.taskCardKey(view))
        prefsRevision &+= 1
    }
}

/// Task #2219: the card grid of the stage pages and the Landed page.
public enum TaskCardGrid {
    /// The gap between cards, both ways.
    public static let gap: CGFloat = 12
    /// The preference view key of a stage page ("cards.section.queued").
    public static func sectionView(_ name: String) -> String { "cards.section.\(name)" }
    public static let landedView = "cards.landed"
    /// The preference view key of one of Home's stage lists ("cards.home.developing").
    public static func homeView(_ state: String) -> String { "cards.home.\(state)" }
    public static let homeDefault: TaskCardSize = .s
    public static let sectionDefault: TaskCardSize = .m
    public static let landedDefault: TaskCardSize = .s

    /// What Home keeps for its fixed sections (status, graph, landing, machine) when it shares its height
    /// among the stage lists; an estimate, since those sections are measured nowhere.
    public static let homeFixedReserve: CGFloat = 320

    /// The stored value of an Auto view.
    public static let autoName = "auto"

    /// How many rows of `size` fit `height` points with the gap between them (at least 1).
    public static func rows(height: CGFloat, size: TaskCardSize, zoom: Double = 1) -> Int {
        guard height.isFinite, height > 0 else { return 1 }
        return max(1, Int(((height + gap) / (size.box(zoom: zoom).height + gap)).rounded(.down)))
    }

    /// Task #2990: the largest size whose columns (for `width`) times rows (for `height`) hold `count` cards;
    /// XS when even that does not fit (the list then scrolls). `minRows` is the least rows the list is given
    /// (Home's stage lists never get less than two rows of the chosen size).
    public static func autoSize(count: Int, width: CGFloat, height: CGFloat, minRows: Int = 1, zoom: Double = 1) -> TaskCardSize {
        for size in TaskCardSize.allCases.reversed() {
            let rows = max(minRows, Self.rows(height: height, size: size, zoom: zoom))
            if columns(width: width, size: size, zoom: zoom) * rows >= count { return size }
        }
        return .xs
    }

    /// How many cards of `size` fit a row of `width` points with the gap between them (at least 1).
    public static func columns(width: CGFloat, size: TaskCardSize, zoom: Double = 1) -> Int {
        guard width.isFinite, width > 0 else { return 1 }
        return max(1, Int(((width + gap) / (size.box(zoom: zoom).width + gap)).rounded(.down)))
    }
}

/// Task #2990: keeps an Auto list from flickering. A new choice is taken when the count changed, or when
/// it came up on two passes in a row; it compares inputs, no timers.
public struct TaskCardAutoHold: Equatable, Sendable {
    public private(set) var shown: TaskCardSize?
    private var pending: TaskCardSize?
    private var count: Int?
    public init() {}

    /// The size to show for this pass's `choice` over `count` cards.
    public mutating func update(choice: TaskCardSize, count n: Int) -> TaskCardSize {
        defer { count = n }
        guard let cur = shown, count == n else { shown = choice; pending = nil; return choice }
        if choice == cur { pending = nil; return cur }
        if pending == choice { shown = choice; pending = nil; return choice }
        pending = choice
        return cur
    }
}
