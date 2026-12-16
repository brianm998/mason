// SPDX-License-Identifier: GPL-3.0-or-later

#if os(macOS) && !MASON_APP_STORE
import Foundation

enum StallSampler {
    private static let queue = DispatchQueue(label: "mason.watchdog.sample", qos: .background)

    static func start(stuckMs: Double, completed: @escaping @Sendable (URL) -> Void) {
        queue.async {
            let files = FileManager.default
            let directory = files.homeDirectoryForCurrentUser.appendingPathComponent("Library/Logs/MASON")
            let formatter = DateFormatter()
            formatter.locale = Locale(identifier: "en_US_POSIX")
            formatter.timeZone = TimeZone(secondsFromGMT: 0)
            formatter.dateFormat = "yyyyMMdd-HHmmss"
            let url = directory.appendingPathComponent("monitor-stall-\(formatter.string(from: Date())).txt")
            do {
                try files.createDirectory(at: directory, withIntermediateDirectories: true)
                let process = Process()
                process.executableURL = URL(fileURLWithPath: "/usr/bin/sample")
                process.arguments = [String(getpid()), "2", "-file", url.path]
                process.standardOutput = FileHandle.nullDevice
                process.standardError = FileHandle.nullDevice
                try process.run()
                MainThreadWatchdog.writeLog("sampling main thread (stuck \(Int(stuckMs)) ms) to \(url.path)")
                process.waitUntilExit()
                guard process.terminationStatus == 0, files.fileExists(atPath: url.path) else {
                    MainThreadWatchdog.writeLog("sample failed (status \(process.terminationStatus))")
                    return
                }
                completed(url)
                try prune(in: directory)
            } catch {
                MainThreadWatchdog.writeLog("stall report error: \(error)")
            }
        }
    }

    // UTC timestamps sort in capture order, including across daylight saving changes.
    static func prune(in directory: URL) throws {
        let files = FileManager.default
        let entries = try files.contentsOfDirectory(at: directory, includingPropertiesForKeys: [.isRegularFileKey])
        let reports = entries.filter {
            $0.lastPathComponent.hasPrefix("monitor-stall-") && $0.lastPathComponent.hasSuffix(".txt")
                && (try? $0.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile) == true
        }.sorted { $0.lastPathComponent > $1.lastPathComponent }
        for old in reports.dropFirst(10) { try files.removeItem(at: old) }
    }
}
#endif
