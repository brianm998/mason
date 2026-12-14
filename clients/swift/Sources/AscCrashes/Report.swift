// SPDX-License-Identifier: GPL-3.0-or-later
//
// Crash log reading and the folder an agent reads: one folder per report plus index.md.

import Foundation

/// "Version: 1.2.3 (45)" in the report header.
public func logHeader(_ log: String) -> (version: String?, build: String?) {
    for line in log.split(separator: "\n", omittingEmptySubsequences: true) {
        let t = line.trimmingCharacters(in: .whitespaces)
        if t.hasPrefix("Version:") {
            let rest = t.dropFirst("Version:".count).trimmingCharacters(in: .whitespaces)
            if let open = rest.firstIndex(of: "("), let close = rest.firstIndex(of: ")"), open < close {
                let v = rest[..<open].trimmingCharacters(in: .whitespaces)
                return (v.isEmpty ? nil : v, String(rest[rest.index(after: open)..<close]))
            }
            return (rest.isEmpty ? nil : rest, nil)
        }
        if t.hasPrefix("Thread ") { break }
    }
    return (nil, nil)
}

/// The first `count` frame lines of the crashed thread ("Triggered by Thread: N" or "Thread N Crashed").
public func topFrames(_ log: String, count: Int = 6) -> [String] {
    let lines = log.components(separatedBy: "\n")
    var crashed: String?
    for l in lines {
        for key in ["Triggered by Thread:", "Crashed Thread:"] where l.hasPrefix(key) {
            crashed = l.dropFirst(key.count).trimmingCharacters(in: .whitespaces).split(separator: " ").first.map(String.init)
        }
    }
    var start: Int?
    for (i, l) in lines.enumerated() where l.hasPrefix("Thread ") && l.contains("Crashed") && l.hasSuffix(":") {
        start = i
        break
    }
    if start == nil, let n = crashed {
        start = lines.firstIndex { $0.hasPrefix("Thread \(n)") && $0.hasSuffix(":") }
    }
    guard let s = start else { return [] }
    var frames: [String] = []
    for l in lines[(s + 1)...] {
        let t = l.trimmingCharacters(in: .whitespaces)
        if t.isEmpty { break }
        frames.append(t.split(whereSeparator: { $0 == " " || $0 == "\t" }).joined(separator: " "))
        if frames.count == count { break }
    }
    return frames
}

/// True when a frame of the crashed thread has no symbol: "0x... 0x... + 12345" after the image name.
public func isUnsymbolicated(_ frames: [String]) -> Bool {
    frames.contains { f in
        f.range(of: #"0x[0-9a-fA-F]+ 0x[0-9a-fA-F]+ \+ \d+$"#, options: .regularExpression) != nil
            || f.range(of: #"0x[0-9a-fA-F]+ \+ \d+$"#, options: .regularExpression) != nil
    }
}

public func symbolicationNote(build: String?) -> String {
    let art = "ios-dsyms-\(build ?? "<build>")"
    return "Unsymbolicated. Fetch the dSYMs artifact `\(art)` from the iOS TestFlight workflow run for that build "
        + "(`gh run download <run> -n \(art)`), find the app image's load address in the log's Binary Images, "
        + "then `atos -arch arm64 -o <dSYMs>/MasonIOS.app.dSYM/Contents/Resources/DWARF/MasonIOS -l <load address> <frame address>`."
}

func stamp(_ d: Date?) -> String {
    guard let d else { return "unknown-date" }
    let f = DateFormatter()
    f.locale = Locale(identifier: "en_US_POSIX")
    f.timeZone = TimeZone(identifier: "UTC")
    f.dateFormat = "yyyyMMdd'T'HHmmss'Z'"
    return f.string(from: d)
}

func isoString(_ d: Date?) -> String {
    guard let d else { return "unknown" }
    return ISO8601DateFormatter().string(from: d)
}

/// Writes the folders and index.md under `out`; returns the index text.
@discardableResult
public func writeReports(_ subs: [Submission], bundleID: String, to out: URL) throws -> String {
    let fm = FileManager.default
    try fm.createDirectory(at: out, withIntermediateDirectories: true)
    var index = "# TestFlight crash reports for \(bundleID)\n\n\(subs.count) report(s), newest first.\n\n"
    for s in subs {
        let name = "\(stamp(s.created))-\(s.id)"
        let dir = out.appendingPathComponent(name)
        try fm.createDirectory(at: dir, withIntermediateDirectories: true)
        let frames = s.crashLog.map { topFrames($0) } ?? []
        let meta = """
        # Report \(s.id)

        - Submitted: \(isoString(s.created))
        - Device: \(s.deviceModel)
        - OS: \(s.osVersion)
        - App version: \(s.appVersion ?? "unknown")
        - Build: \(s.build ?? "unknown")
        - Crash log: \(s.crashLog == nil ? "none" : "crash-log.txt")

        ## Tester comment

        \(s.comment.isEmpty ? "(none)" : s.comment)

        """
        try meta.write(to: dir.appendingPathComponent("report.md"), atomically: true, encoding: .utf8)
        try s.comment.write(to: dir.appendingPathComponent("comment.txt"), atomically: true, encoding: .utf8)
        if let log = s.crashLog { try log.write(to: dir.appendingPathComponent("crash-log.txt"), atomically: true, encoding: .utf8) }
        index += "## \(name)\n\n"
        index += "- \(isoString(s.created)), \(s.deviceModel), iOS \(s.osVersion), version \(s.appVersion ?? "?"), build \(s.build ?? "?")\n"
        index += "- Comment: \(s.comment.isEmpty ? "(none)" : s.comment.replacingOccurrences(of: "\n", with: " "))\n"
        if s.crashLog == nil {
            index += "- No crash log came with this submission.\n"
        } else {
            index += "- Crashed thread, top frames:\n"
            if frames.isEmpty { index += "  - (no crashed thread found; read \(name)/crash-log.txt)\n" }
            for f in frames { index += "  - `\(f)`\n" }
            if isUnsymbolicated(frames) { index += "- \(symbolicationNote(build: s.build))\n" }
        }
        index += "- Folder: \(name)/\n\n"
    }
    try index.write(to: out.appendingPathComponent("index.md"), atomically: true, encoding: .utf8)
    return index
}
