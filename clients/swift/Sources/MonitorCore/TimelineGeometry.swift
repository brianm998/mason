// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol

/// The pure layout of the Timeline page (#2621): which row each task takes and where its bars sit.
/// No SwiftUI. The Compose copy (#2622) follows the same rules and is tested against the same
/// `schemas/golden/timeline/*.expected.json`.
///
/// Rules, in order:
/// 1. Spans: `landed` and `canceled` are never bars. A span whose state is not in `visible` is
///    dropped; a task with no visible bar is left out. An `endMs` of 0 means "until now".
/// 2. A task occupies its row from the start of its first visible bar to
///    - its last span is `landed`: the end of its last `landing` span (the start of `landed` when
///      there is none) plus the badge width;
///    - its last span is `canceled`: the start of that span (the tick);
///    - otherwise `now` (in flight; Failed and Needs attention hold the row).
///    Hidden stretches inside are blank; they never move the task to another row.
/// 3. Tasks that do not touch the window `[from, now]` are left out.
/// 4. Rows: tasks sorted by (occupied start, id); each takes the lowest row whose last occupant
///    ended (badge included) plus the gap at or before this start.
/// 5. Positions are fractions 0...1 of the window; bars are clipped, hover times are real.
public enum TimelineGeometry {
    /// The states drawn as bars, in legend order.
    public static let barStates = ["queued", "exploring", "developing", "testing", "review", "landing",
                                   "needs_attention", "failed", "proposed", "deferred"]
    /// Hidden at first: they last days and are not pipeline work.
    public static let defaultHidden: Set<String> = ["proposed", "deferred"]
    /// The badge's width as a fraction of the window, and the smallest gap between two tasks of a row.
    public static let badgeFraction = 1.0 / 60.0
    public static let gapFraction = 1.0 / 400.0

    public struct Segment: Equatable, Sendable {
        public var taskId: UInt64
        public var key: String
        public var title: String
        public var state: String
        /// 0...1 of the window, clipped to it.
        public var x0: Double
        public var x1: Double
        /// The real span, unclipped; `realEnd` is `now` for a running span.
        public var realStart: UInt64
        public var realEnd: UInt64
        public var running: Bool
        /// The task's first drawn bar: the key is written on it.
        public var first: Bool

        public init(taskId: UInt64, key: String, title: String, state: String, x0: Double, x1: Double,
                    realStart: UInt64, realEnd: UInt64, running: Bool, first: Bool) {
            self.taskId = taskId; self.key = key; self.title = title; self.state = state; self.x0 = x0; self.x1 = x1
            self.realStart = realStart; self.realEnd = realEnd; self.running = running; self.first = first
        }
    }

    /// A mark at one time in a task's row: the landed badge or the canceled tick.
    public struct Mark: Equatable, Sendable {
        public var taskId: UInt64
        public var key: String
        public var x: Double
        public var ms: UInt64

        public init(taskId: UInt64, key: String, x: Double, ms: UInt64) {
            self.taskId = taskId; self.key = key; self.x = x; self.ms = ms
        }
    }

    public struct Row: Equatable, Sendable {
        public var taskIds: [UInt64] = []
        public var segments: [Segment] = []
        public var badges: [Mark] = []
        public var ticks: [Mark] = []
    }

    public struct AxisTick: Equatable, Sendable {
        public var ms: UInt64
        public var x: Double
        /// A day boundary (the label shows the date).
        public var day: Bool
    }

    public struct Layout: Equatable, Sendable {
        public var rows: [Row] = []
        public var ticks: [AxisTick] = []
        public var fromMs: UInt64 = 0
        public var nowMs: UInt64 = 0
        public var isEmpty: Bool { rows.isEmpty }
    }

    /// `visible` holds the bar states to draw. `tzOffsetMs` aligns the axis ticks to local time.
    public static func layout(_ view: Mason_V1_TimelineView, visible: Set<String>, fromMs: UInt64, nowMs: UInt64,
                              tzOffsetMs: Int64 = 0) -> Layout {
        var out = Layout(rows: [], ticks: [], fromMs: fromMs, nowMs: nowMs)
        guard nowMs > fromMs else { return out }
        let window = Double(nowMs - fromMs)
        let badgeMs = UInt64(window * badgeFraction)
        let gapMs = UInt64(window * gapFraction)
        out.ticks = axisTicks(fromMs: fromMs, nowMs: nowMs, tzOffsetMs: tzOffsetMs)

        struct Entry {
            var task: Mason_V1_TimelineTask
            var bars: [(state: String, start: UInt64, end: UInt64, running: Bool)]
            var start: UInt64
            var end: UInt64
            var badgeAt: UInt64?
            var tickAt: UInt64?
        }
        var entries: [Entry] = []
        for t in view.tasks {
            let bars = t.spans.compactMap { s -> (String, UInt64, UInt64, Bool)? in
                guard s.state != "landed", s.state != "canceled", visible.contains(s.state) else { return nil }
                let running = s.endMs == 0
                return (s.state, s.startMs, running ? nowMs : s.endMs, running)
            }
            guard let firstBar = bars.first else { continue }
            var e = Entry(task: t, bars: bars, start: firstBar.1, end: nowMs, badgeAt: nil, tickAt: nil)
            if let last = t.spans.last, last.state == "landed" {
                let landing = t.spans.last(where: { $0.state == "landing" })
                let at: UInt64 = (landing.map { $0.endMs > 0 ? $0.endMs : last.startMs }) ?? last.startMs
                e.badgeAt = at
                e.end = at + badgeMs
            } else if let last = t.spans.last, last.state == "canceled" {
                e.tickAt = last.startMs
                e.end = last.startMs
            }
            e.end = max(e.end, e.start)
            guard e.end >= fromMs, e.start <= nowMs else { continue }
            entries.append(e)
        }
        entries.sort { ($0.start, $0.task.id) < ($1.start, $1.task.id) }

        var rowEnds: [UInt64] = []
        func x(_ ms: UInt64) -> Double {
            if ms <= fromMs { return 0 }
            if ms >= nowMs { return 1 }
            return Double(ms - fromMs) / window
        }
        for e in entries {
            var r = rowEnds.firstIndex { $0 + gapMs <= e.start } ?? -1
            if r < 0 { r = rowEnds.count; rowEnds.append(0); out.rows.append(Row()) }
            rowEnds[r] = e.end
            out.rows[r].taskIds.append(e.task.id)
            var first = true
            for b in e.bars {
                let x0 = x(b.start), x1 = x(b.end)
                guard b.end > fromMs, b.start < nowMs, x1 > x0 else { continue }
                out.rows[r].segments.append(Segment(
                    taskId: e.task.id, key: e.task.key, title: e.task.title, state: b.state, x0: x0, x1: x1,
                    realStart: b.start, realEnd: b.end, running: b.running, first: first))
                first = false
            }
            if let at = e.badgeAt, at >= fromMs, at <= nowMs {
                out.rows[r].badges.append(Mark(taskId: e.task.id, key: e.task.key, x: x(at), ms: at))
            }
            if let at = e.tickAt, at >= fromMs, at <= nowMs {
                out.rows[r].ticks.append(Mark(taskId: e.task.id, key: e.task.key, x: x(at), ms: at))
            }
        }
        return out
    }

    /// Axis ticks on whole hours of local time: 1 h up to 8 h of window, 3 h up to 36 h, 12 h up to
    /// 4 days, then one day. A tick at local midnight is a `day` tick.
    public static func axisTicks(fromMs: UInt64, nowMs: UInt64, tzOffsetMs: Int64 = 0) -> [AxisTick] {
        guard nowMs > fromMs else { return [] }
        let hour: Int64 = 3_600_000
        let span = Int64(nowMs - fromMs)
        let step: Int64 = span <= 8 * hour ? hour : span <= 36 * hour ? 3 * hour : span <= 96 * hour ? 12 * hour : 24 * hour
        var t = ((Int64(fromMs) + tzOffsetMs) / step) * step
        if t < Int64(fromMs) + tzOffsetMs { t += step }
        var out: [AxisTick] = []
        while t - tzOffsetMs <= Int64(nowMs) {
            let ms = UInt64(t - tzOffsetMs)
            out.append(AxisTick(ms: ms, x: Double(ms - fromMs) / Double(nowMs - fromMs), day: t % (24 * hour) == 0))
            t += step
        }
        return out
    }

    // MARK: Hover text

    /// "1 h 12 min", "23 min", "45 s": the length of a stretch.
    public static func duration(_ ms: UInt64) -> String {
        let s = ms / 1000
        if s < 60 { return "\(s) s" }
        let m = s / 60
        if m < 60 { return "\(m) min" }
        let h = m / 60, rest = m % 60
        if h < 24 { return rest == 0 ? "\(h) h" : "\(h) h \(rest) min" }
        let d = h / 24, hh = h % 24
        return hh == 0 ? "\(d) d" : "\(d) d \(hh) h"
    }

    /// "Needs attention" for `needs_attention`.
    public static func stateName(_ state: String) -> String {
        let t = state.replacingOccurrences(of: "_", with: " ")
        return t.prefix(1).uppercased() + t.dropFirst()
    }

    /// "#123 Title — Testing — 1 h 12 min (10:04–11:16)"; a running stretch:
    /// "#123 Title — Testing — 23 min so far (since 11:16)". `clock` formats a time of day.
    public static func hover(_ s: Segment, clock: (UInt64) -> String) -> String {
        let head = s.title.isEmpty ? s.key : "\(s.key) \(s.title)"
        let len = duration(s.realEnd > s.realStart ? s.realEnd - s.realStart : 0)
        if s.running { return "\(head) — \(stateName(s.state)) — \(len) so far (since \(clock(s.realStart)))" }
        return "\(head) — \(stateName(s.state)) — \(len) (\(clock(s.realStart))–\(clock(s.realEnd)))"
    }

    public static func hover(badge m: Mark, title: String, clock: (UInt64) -> String) -> String {
        "\(m.key) \(title) — Landed (\(clock(m.ms)))"
    }
}
