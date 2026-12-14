// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

public struct TimelineSpanChoice: Equatable, Sendable {
    public let label: String
    public let ms: UInt64
}

/// Task #2621: the Timeline page's span and state filter, kept in the preferences.
extension MonitorModel {
    public enum TimelineKeys {
        public static let span = "timeline.spanMs"
        /// The hidden states, comma separated (kept, not the shown ones, so a new state shows).
        public static let hidden = "timeline.hidden"
    }

    /// The spans the picker offers: 6 h, 24 h, 3 days, 7 days.
    public static let timelineSpans: [TimelineSpanChoice] = [
        TimelineSpanChoice(label: "6 h", ms: 6 * 3_600_000), TimelineSpanChoice(label: "24 h", ms: 24 * 3_600_000),
        TimelineSpanChoice(label: "3 days", ms: 72 * 3_600_000), TimelineSpanChoice(label: "7 days", ms: 168 * 3_600_000)]

    /// The chosen span in ms (24 h by default or when the kept value is not one of the offered).
    public var timelineSpanMs: UInt64 {
        _ = prefsRevision
        let v = prefs.double(TimelineKeys.span).map { UInt64(max(0, $0)) } ?? 0
        return Self.timelineSpans.contains { $0.ms == v } ? v : 24 * 3_600_000
    }

    public func setTimelineSpan(_ ms: UInt64) {
        prefs.setDouble(Double(ms), for: TimelineKeys.span)
        prefsRevision &+= 1
        subscribe?()
    }

    /// The states the owner hid (Proposed and Deferred until a choice is kept).
    public var timelineHidden: Set<String> {
        _ = prefsRevision
        guard let s = prefs.string(TimelineKeys.hidden) else { return TimelineGeometry.defaultHidden }
        return Set(s.split(separator: ",").map(String.init))
    }

    /// The states drawn.
    public var timelineVisible: Set<String> { Set(TimelineGeometry.barStates).subtracting(timelineHidden) }

    public func toggleTimelineState(_ state: String) {
        var h = timelineHidden
        if h.contains(state) { h.remove(state) } else { h.insert(state) }
        prefs.setString(h.sorted().joined(separator: ","), for: TimelineKeys.hidden)
        prefsRevision &+= 1
    }

    /// "Show all": every state visible.
    public func showAllTimelineStates() {
        prefs.setString("", for: TimelineKeys.hidden)
        prefsRevision &+= 1
    }
}
