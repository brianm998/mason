// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation

/// The "Test groups" section of the project settings (docs/test-groups.md): the groups the daemon
/// reports, the draft the owner edits, the rules it must meet and the one change that saves it.
/// Pure, so it is tested without a screen.
public struct TestGroups: Equatable, Sendable {
    public struct Group: Equatable, Sendable {
        public var name: String
        /// The border in milliseconds; nil for the group of everything longer.
        public var upToMs: Int?
        public var develop: Bool
        public var testing: Bool
        public var landing: Bool
        public var nightly: Bool
        /// A failing test only warns; false stops work.
        public var warnOnly: Bool

        public init(name: String, upToMs: Int?, develop: Bool, testing: Bool, landing: Bool = false, nightly: Bool = true,
                    warnOnly: Bool = false) {
            self.name = name; self.upToMs = upToMs; self.develop = develop
            self.testing = testing; self.landing = landing; self.nightly = nightly; self.warnOnly = warnOnly
        }
    }

    public struct SuiteTime: Equatable, Sendable {
        public var suite: String
        public var tests: Int
        public var wallMs: UInt64
    }

    /// Shortest border first, the one without a border last. Empty: the project has no groups.
    public var groups: [Group] = []
    public var suites: [String: [SuiteTime]] = [:]
    public var unmeasured = 0
    /// Keys the project file holds (`test_groups.<name>.<key>`): what removing a group unsets.
    public var written: [String] = []
    /// False for a client that is not the owner.
    public var owner = true
    /// A paired device: what a failure does cannot be changed from it.
    public var paired = false

    public init(groups: [Group] = []) { self.groups = groups }

    /// From the settings answer; nil when the daemon does not report test groups at all.
    public init?(answer v: [String: Any]) {
        guard let raw = v["test_groups"] else { return nil }
        if let t = raw as? [String: Any] {
            groups = (t["groups"] as? [[String: Any]] ?? []).map { g in
                let steps = g["steps"] as? [String] ?? []
                let up = (g["up_to_s"] as? NSNumber).map { Int(($0.doubleValue * 1000).rounded()) }
                return Group(name: g["name"] as? String ?? "?", upToMs: up, develop: steps.contains("develop"),
                             testing: steps.contains("testing"), landing: steps.contains("landing"),
                             nightly: steps.contains("nightly"),
                             warnOnly: g["on_red"] as? String == "warn")
            }
            let summary = t["summary"] as? [String: Any] ?? [:]
            unmeasured = (summary["unmeasured"] as? NSNumber)?.intValue ?? 0
            for s in summary["times"] as? [[String: Any]] ?? [] {
                suites[s["group"] as? String ?? "?", default: []].append(SuiteTime(
                    suite: s["suite"] as? String ?? "?", tests: (s["tests"] as? NSNumber)?.intValue ?? 0,
                    wallMs: (s["wall_ms"] as? NSNumber)?.uint64Value ?? 0))
            }
        }
        let catalogue = v["catalogue"] as? [String: Any] ?? [:]
        let caller = catalogue["caller"] as? [String: Any] ?? [:]
        owner = caller["owner"] as? Bool ?? true
        paired = caller["paired"] as? Bool ?? false
        for s in catalogue["sections"] as? [[String: Any]] ?? [] {
            for e in s["entries"] as? [[String: Any]] ?? [] {
                if let k = e["key"] as? String, k.hasPrefix("test_groups."), let w = e["written"], !(w is NSNull) {
                    written.append(k)
                }
            }
        }
    }

    public func tests(_ name: String) -> Int { (suites[name] ?? []).reduce(0) { $0 + $1.tests } }
    public func wallMs(_ name: String) -> UInt64 { (suites[name] ?? []).reduce(0) { $0 + $1.wallMs } }

    public func summaryText(_ name: String) -> String {
        let n = tests(name)
        if n == 0 { return "No tests" }
        return "\(n) test\(n == 1 ? "" : "s"), about \(Format.duration(ms: wallMs(name))) to run"
    }

    public static func suiteText(_ s: SuiteTime) -> String {
        "\(s.suite): \(s.tests) test\(s.tests == 1 ? "" : "s"), about \(Format.duration(ms: s.wallMs))"
    }

    public var unmeasuredText: String {
        "\(unmeasured) test\(unmeasured == 1 ? "" : "s") with no time yet. They run in Testing, Landing and Nightly."
    }

    public static let noGroupsText = "No groups: all tests run in every step."
    public static let nightlyReason = "Nightly runs every group, so every test runs at least once a night."
    public static let noLandingText = "No group has Landing ticked, so landing runs tests of every group that a batch's changes select."
    public static let changedAtLandingText = "Landing also runs tests a batch adds or edits, whatever their group. It skips tests that already passed and that no other change can affect."
    public static let ownerOnlyText = "Only the owner can change test groups."
    public static let localOnlyText = "What a failure does can only be changed from a monitor on the daemon's own Mac."
    public static let offDraftText = "Groups will be turned off when you save: all tests run in every step."
    public static let countsText = "The test counts are for the saved groups."

    /// A border in seconds as written: "1", "0.5".
    public static func seconds(_ ms: Int) -> String {
        if ms % 1000 == 0 { return String(ms / 1000) }
        var s = String(format: "%.3f", Double(ms) / 1000)
        while s.hasSuffix("0") { s.removeLast() }
        return s
    }

    /// "under 1 s", "1 to 20 s", "over 20 s".
    public static func range(lower: Int?, upper: Int?) -> String {
        switch (lower, upper) {
        case (nil, nil): return "all tests"
        case (nil, let u?): return "under \(seconds(u)) s"
        case (let l?, nil): return "over \(seconds(l)) s"
        case (let l?, let u?): return "\(seconds(l)) to \(seconds(u)) s"
        }
    }
}

public struct TestGroupsDraft: Equatable, Sendable {
    public struct Row: Equatable, Sendable, Identifiable {
        public var id: Int
        public var name: String
        /// Seconds as typed; not used on the last row, which takes everything longer.
        public var upTo: String
        public var develop: Bool
        public var testing: Bool
        public var landing: Bool
        public var warnOnly: Bool
    }

    public enum Field: String, Sendable { case name, border }

    public var rows: [Row] = []

    public init() {}

    public init(_ t: TestGroups) {
        rows = t.groups.enumerated().map { i, g in
            Row(id: i, name: g.name, upTo: g.upToMs.map(TestGroups.seconds) ?? "",
                develop: g.develop, testing: g.testing, landing: g.landing, warnOnly: g.warnOnly)
        }
    }

    /// The document's three groups. `warnSlow` false on a device that cannot set what a failure does.
    public static func preset(warnSlow: Bool = true) -> TestGroupsDraft {
        var d = TestGroupsDraft()
        d.rows = [
            Row(id: 0, name: "fast", upTo: "1", develop: true, testing: true, landing: true, warnOnly: false),
            Row(id: 1, name: "medium", upTo: "20", develop: false, testing: true, landing: true, warnOnly: false),
            Row(id: 2, name: "slow", upTo: "", develop: false, testing: false, landing: false, warnOnly: warnSlow),
        ]
        return d
    }

    public static func ms(_ text: String) -> Int? {
        guard let v = Double(text.trimmingCharacters(in: .whitespaces).replacingOccurrences(of: ",", with: ".")),
              v.isFinite, v >= 0, v < 1_000_000_000 else { return nil }
        return Int((v * 1000).rounded())
    }

    /// The line under the cards on what landing runs: the groups filter it only when one names it.
    public var landingText: String {
        rows.contains(where: \.landing) ? TestGroups.changedAtLandingText : TestGroups.noLandingText
    }

    public func isLast(_ id: Int) -> Bool { rows.last?.id == id }

    /// A row's border in ms; nil on the last row or when it does not read.
    private func border(_ i: Int) -> Int? { i == rows.count - 1 ? nil : Self.ms(rows[i].upTo) }

    public func rangeText(_ id: Int) -> String {
        guard let i = rows.firstIndex(where: { $0.id == id }) else { return "" }
        let lower = i == 0 ? nil : border(i - 1)
        let upper = border(i)
        let backwards = lower.flatMap { l in upper.map { $0 <= l } } ?? false
        if (i > 0 && lower == nil) || (i < rows.count - 1 && upper == nil) || backwards { return "range not set" }
        return TestGroups.range(lower: lower, upper: upper)
    }

    /// Why a field breaks a rule of the settings, or nil.
    public func error(_ id: Int, _ field: Field) -> String? {
        guard let i = rows.firstIndex(where: { $0.id == id }) else { return nil }
        let r = rows[i]
        switch field {
        case .name:
            if r.name.isEmpty { return "Give the group a name." }
            if !r.name.unicodeScalars.allSatisfy({ ("a"..."z").contains($0) || ("0"..."9").contains($0) || $0 == "-" || $0 == "_" }) {
                return "Use lowercase letters, digits, - and _."
            }
            if rows.contains(where: { $0.id != id && $0.name == r.name }) { return "Another group has this name." }
        case .border:
            if i == rows.count - 1 { return nil }
            guard let v = Self.ms(r.upTo) else { return "Enter a number of seconds." }
            if v <= 0 { return "Must be above 0." }
            if i > 0, let before = border(i - 1), v <= before {
                return "Must be more than \(TestGroups.seconds(before)) s, where the group before ends."
            }
        }
        return nil
    }

    public var isValid: Bool { rows.allSatisfy { error($0.id, .name) == nil && error($0.id, .border) == nil } }

    private var nextID: Int { (rows.map(\.id).max() ?? -1) + 1 }

    private func freeName(_ base: String) -> String {
        if !rows.contains(where: { $0.name == base }) { return base }
        var n = 2
        while rows.contains(where: { $0.name == "\(base)-\(n)" }) { n += 1 }
        return "\(base)-\(n)"
    }

    /// A new group just below the longest one; with none, one group of all tests.
    public mutating func add() {
        if rows.isEmpty {
            rows = [Row(id: 0, name: "tests", upTo: "", develop: true, testing: true, landing: false, warnOnly: false)]
            return
        }
        let before = rows.count > 1 ? (Self.ms(rows[rows.count - 2].upTo) ?? 0) : 0
        let upTo = before > 0 ? before * 2 : 1000
        let row = Row(id: nextID, name: freeName("group"), upTo: TestGroups.seconds(upTo),
                      develop: false, testing: true, landing: rows.contains(where: \.landing), warnOnly: false)
        rows.insert(row, at: rows.count - 1)
    }

    /// Remove a group: its range goes to a neighbour.
    public mutating func remove(_ id: Int) {
        rows.removeAll { $0.id == id }
        if !rows.isEmpty { rows[rows.count - 1].upTo = "" }
    }

    private func groups() -> [TestGroups.Group] {
        rows.enumerated().map { i, r in
            TestGroups.Group(name: r.name, upToMs: border(i), develop: r.develop, testing: r.testing,
                             landing: r.landing, warnOnly: r.warnOnly)
        }
    }

    /// The keys of one atomic `set` that make the saved groups those of the draft (`NSNull` unsets).
    public func changes(from saved: TestGroups) -> [String: Any] {
        var set: [String: Any] = [:]
        let mine = groups()
        func seconds(_ ms: Int) -> Any { ms % 1000 == 0 ? ms / 1000 as Any : Double(ms) / 1000 as Any }
        func steps(_ g: TestGroups.Group) -> [String] {
            (g.develop ? ["develop"] : []) + (g.testing ? ["testing"] : []) + (g.landing ? ["landing"] : []) + ["nightly"]
        }
        for old in saved.groups where !mine.contains(where: { $0.name == old.name }) {
            let prefix = "test_groups.\(old.name)."
            var keys = saved.written.filter { $0.hasPrefix(prefix) }
            if keys.isEmpty {
                keys = [prefix + "steps"] + (old.upToMs == nil ? [] : [prefix + "up_to_s"]) + (old.warnOnly ? [prefix + "on_red"] : [])
            }
            for k in keys { set[k] = NSNull() }
        }
        for g in mine {
            let prefix = "test_groups.\(g.name)."
            let old = saved.groups.first { $0.name == g.name }
            if let up = g.upToMs {
                if old?.upToMs != up { set[prefix + "up_to_s"] = seconds(up) }
            } else if old?.upToMs != nil {
                set[prefix + "up_to_s"] = NSNull()
            }
            if old.map(steps) != steps(g) { set[prefix + "steps"] = steps(g) }
            if (old?.warnOnly ?? false) != g.warnOnly { set[prefix + "on_red"] = g.warnOnly ? "warn" : "red" }
        }
        return set
    }

    public func isDirty(from saved: TestGroups) -> Bool { !changes(from: saved).isEmpty }

    /// True when the draft lets a range of run times only warn that did not before.
    public func warnsMore(than saved: TestGroups) -> Bool {
        func ranges(_ gs: [TestGroups.Group]) -> [(Int, Int)] {
            var lower = 0
            var out: [(Int, Int)] = []
            for g in gs {
                let upper = g.upToMs ?? Int.max
                if g.warnOnly && upper > lower { out.append((lower, upper)) }
                lower = upper
            }
            return out
        }
        // Adjacent ranges joined, so a range split in two is not "more".
        var covered: [(Int, Int)] = []
        for r in ranges(saved.groups) {
            if let last = covered.last, r.0 <= last.1 { covered[covered.count - 1].1 = max(last.1, r.1) }
            else { covered.append(r) }
        }
        return ranges(groups()).contains { r in !covered.contains { $0.0 <= r.0 && r.1 <= $0.1 } }
    }

    /// What saving means, when it must be confirmed; nil when it need not be.
    public func confirmation(from saved: TestGroups) -> String? {
        if warnsMore(than: saved) { return Self.warnMoreText }
        return changes(from: saved).keys.contains { $0.hasSuffix(".on_red") } ? Self.onRedText : nil
    }

    public static let warnMoreText = "More tests will only warn. A failing test in those groups no longer stops work: no task is sent back, no landing is held and no urgent fix is filed. It only shows as a yellow warning. A build error or a crash still stops work."
    public static let onRedText = "This changes what a failing test does in one or more groups: whether it stops work or only warns."

    public func payload(from saved: TestGroups, confirm: Bool) -> String {
        var o: [String: Any] = ["set": changes(from: saved)]
        if confirm { o["confirm"] = true }
        guard let d = try? JSONSerialization.data(withJSONObject: o, options: [.sortedKeys]),
              let s = String(data: d, encoding: .utf8) else { return "{}" }
        return s
    }
}
