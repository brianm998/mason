// SPDX-License-Identifier: GPL-3.0-or-later
//
// asc-crashes: fetch TestFlight crash feedback for an app and write it as folders plus index.md.
// Credentials: ASC_KEY_ID, ASC_ISSUER_ID, ASC_KEY_P8 (key text) or ASC_KEY_P8_PATH. Never printed.

import AscCrashes
import Foundation

func fail(_ msg: String) -> Never {
    FileHandle.standardError.write(Data(("asc-crashes: " + msg + "\n").utf8))
    exit(1)
}

var bundle = "com.brianm998.mason.ios"
var since: Date?
var build: String?
var out = "crash-reports"
var offline: String?
var args = Array(CommandLine.arguments.dropFirst())
while !args.isEmpty {
    let a = args.removeFirst()
    func value() -> String {
        guard !args.isEmpty else { fail("\(a) needs a value") }
        return args.removeFirst()
    }
    switch a {
    case "--bundle-id": bundle = value()
    case "--since":
        let v = value()
        guard let d = parseDate(v) else { fail("--since wants an ISO 8601 date, got \(v)") }
        since = d
    case "--build": build = value()
    case "--out": out = value()
    case "--offline": offline = value()
    case "-h", "--help":
        print("usage: asc-crashes [--bundle-id ID] [--since DATE] [--build N] [--out DIR] [--offline FIXTURE_DIR]")
        exit(0)
    default: fail("unknown argument \(a)")
    }
}

let transport: Transport
if let offline {
    transport = FolderTransport(dir: URL(fileURLWithPath: offline))
} else {
    let env = ProcessInfo.processInfo.environment
    guard let kid = env["ASC_KEY_ID"], !kid.isEmpty else { fail("missing ASC_KEY_ID") }
    guard let iss = env["ASC_ISSUER_ID"], !iss.isEmpty else { fail("missing ASC_ISSUER_ID") }
    var pem = env["ASC_KEY_P8"] ?? ""
    if pem.isEmpty, let p = env["ASC_KEY_P8_PATH"] { pem = (try? String(contentsOfFile: p, encoding: .utf8)) ?? "" }
    if pem.isEmpty { fail("missing ASC_KEY_P8 or ASC_KEY_P8_PATH") }
    do { transport = LiveTransport(token: try makeToken(keyID: kid, issuerID: iss, keyPEM: pem)) }
    catch { fail("\(error)") }
}

do {
    let client = CrashClient(transport: transport)
    let app = try await client.appID(bundleID: bundle)
    let subs = try await client.submissions(appID: app, bundleID: bundle, since: since, build: build)
    try writeReports(subs, bundleID: bundle, to: URL(fileURLWithPath: out))
    print("wrote \(subs.count) report(s) to \(out)/index.md")
} catch {
    fail("\(error)")
}
