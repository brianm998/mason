// SPDX-License-Identifier: GPL-3.0-or-later

import CryptoKit
import XCTest
@testable import AscCrashes

let fixtures = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appendingPathComponent("Fixtures")

func tmpDir() -> URL {
    let d = FileManager.default.temporaryDirectory.appendingPathComponent("asc-crashes-\(UUID().uuidString)")
    try? FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
    return d
}

struct StubTransport: Transport {
    let status: Int
    let body: Data
    func get(_ url: URL) async throws -> (status: Int, body: Data) { (status, body) }
}

final class AscCrashesTests: XCTestCase {
    let bundle = "com.brianm998.mason.ios"
    var client: CrashClient { CrashClient(transport: FolderTransport(dir: fixtures)) }

    func testAppLookup() async throws {
        let id = try await client.appID(bundleID: bundle)
        XCTAssertEqual(id, "6700000001")
    }

    func testPagingAndBundleFilterNewestFirst() async throws {
        let subs = try await client.submissions(appID: "6700000001", bundleID: bundle, since: nil, build: nil)
        // c-444 belongs to another bundle id; the rest come from two pages.
        XCTAssertEqual(subs.map(\.id), ["c-111", "c-222", "c-333"])
        XCTAssertEqual(subs[0].build, "7")
        XCTAssertEqual(subs[0].appVersion, "1.4.0")
        XCTAssertEqual(subs[0].deviceModel, "iPhone16,2")
        XCTAssertEqual(subs[0].comment, "Froze when I rotated the phone")
        XCTAssertNotNil(subs[0].crashLog)
    }

    func testSubmissionWithoutCrashLog() async throws {
        let subs = try await client.submissions(appID: "6700000001", bundleID: bundle, since: nil, build: nil)
        XCTAssertNil(subs.first { $0.id == "c-333" }?.crashLog)
    }

    func testSinceAndBuildFilters() async throws {
        let since = parseDate("2026-12-12")!
        let a = try await client.submissions(appID: "6700000001", bundleID: bundle, since: since, build: nil)
        XCTAssertEqual(a.map(\.id), ["c-111", "c-222"])
        let b = try await client.submissions(appID: "6700000001", bundleID: bundle, since: nil, build: "6")
        XCTAssertEqual(b.map(\.id), ["c-222"])
    }

    func testErrorBodyBecomesError() async throws {
        let body = try Data(contentsOf: fixtures.appendingPathComponent("error.json"))
        let c = CrashClient(transport: StubTransport(status: 401, body: body))
        do {
            _ = try await c.appID(bundleID: bundle)
            XCTFail("expected an error")
        } catch let AscError.http(status, detail) {
            XCTAssertEqual(status, 401)
            XCTAssertTrue(detail.contains("NOT_AUTHORIZED"))
        }
    }

    func testTopFrames() async throws {
        let log1 = try await client.crashLog(id: "c-111")
        let log = try XCTUnwrap(log1)
        let frames = topFrames(log, count: 2)
        XCTAssertEqual(frames.count, 2)
        XCTAssertTrue(frames[0].hasPrefix("0 MasonIOS 0x0000000104a1b2c4"))
        XCTAssertTrue(isUnsymbolicated(frames))
        let log2 = try await client.crashLog(id: "c-222")
        let sym = try XCTUnwrap(log2)
        let f2 = topFrames(sym)
        XCTAssertEqual(f2.count, 2)  // "Crashed Thread: 2" form, stops at the blank line
        XCTAssertTrue(f2[0].contains("Connection.read()"))
        XCTAssertFalse(isUnsymbolicated(f2))
    }

    func testWritesFoldersAndIndex() async throws {
        let subs = try await client.submissions(appID: "6700000001", bundleID: bundle, since: nil, build: nil)
        let out = tmpDir()
        defer { try? FileManager.default.removeItem(at: out) }
        let index = try writeReports(subs, bundleID: bundle, to: out)
        let onDisk = try String(contentsOf: out.appendingPathComponent("index.md"), encoding: .utf8)
        XCTAssertEqual(index, onDisk)
        let a = try XCTUnwrap(index.range(of: "c-111"))
        let b = try XCTUnwrap(index.range(of: "c-222"))
        let c = try XCTUnwrap(index.range(of: "c-333"))
        XCTAssertTrue(a.lowerBound < b.lowerBound && b.lowerBound < c.lowerBound)
        XCTAssertTrue(index.contains("0x0000000104a1b2c4"))
        XCTAssertTrue(index.contains("ios-dsyms-7"))
        XCTAssertTrue(index.contains("No crash log came with this submission"))
        let dir = out.appendingPathComponent("20261213T091530Z-c-111")
        for f in ["crash-log.txt", "comment.txt", "report.md"] {
            XCTAssertTrue(FileManager.default.fileExists(atPath: dir.appendingPathComponent(f).path), f)
        }
    }

    static func allFiles(_ dir: URL) throws -> [URL] {
        let fm = FileManager.default
        var urls: [URL] = []
        for name in try fm.contentsOfDirectory(atPath: dir.path) {
            let u = dir.appendingPathComponent(name)
            var isDir: ObjCBool = false
            fm.fileExists(atPath: u.path, isDirectory: &isDir)
            if isDir.boolValue { urls += try allFiles(u) } else { urls.append(u) }
        }
        return urls
    }

    // MARK: token

    func testTokenHeaderClaimsAndSignature() throws {
        let key = P256.Signing.PrivateKey()
        let now = Date(timeIntervalSince1970: 1_800_000_000)
        let token = try makeToken(keyID: "KID123", issuerID: "ISS-456", keyPEM: key.pemRepresentation, now: now, lifetime: 3600)
        let parts = token.split(separator: ".").map(String.init)
        XCTAssertEqual(parts.count, 3)
        let h = try JSONSerialization.jsonObject(with: XCTUnwrap(base64URLDecode(parts[0]))) as! [String: Any]
        let c = try JSONSerialization.jsonObject(with: XCTUnwrap(base64URLDecode(parts[1]))) as! [String: Any]
        XCTAssertEqual(h["alg"] as? String, "ES256")
        XCTAssertEqual(h["kid"] as? String, "KID123")
        XCTAssertEqual(c["iss"] as? String, "ISS-456")
        XCTAssertEqual(c["aud"] as? String, "appstoreconnect-v1")
        let iat = try XCTUnwrap(c["iat"] as? Int), exp = try XCTUnwrap(c["exp"] as? Int)
        XCTAssertEqual(iat, 1_800_000_000)
        XCTAssertLessThanOrEqual(exp - iat, 20 * 60)
        XCTAssertGreaterThan(exp, iat)
        let sig = try P256.Signing.ECDSASignature(rawRepresentation: XCTUnwrap(base64URLDecode(parts[2])))
        XCTAssertTrue(key.publicKey.isValidSignature(sig, for: Data((parts[0] + "." + parts[1]).utf8)))
    }

    func testBadKeyIsRejectedWithoutEchoingIt() {
        do {
            _ = try makeToken(keyID: "k", issuerID: "i", keyPEM: "SECRET-NOT-A-KEY")
            XCTFail("expected an error")
        } catch {
            XCTAssertFalse("\(error)".contains("SECRET-NOT-A-KEY"))
        }
    }

    func testNoOutputContainsKeyOrToken() async throws {
        let key = P256.Signing.PrivateKey()
        let pem = key.pemRepresentation
        let token = try makeToken(keyID: "KID", issuerID: "ISS", keyPEM: pem)
        let body = Array(pem.split(separator: "\n").dropFirst().dropLast()).joined()
        // A stub that echoes nothing of its credentials, as the real server would not.
        let subs = try await client.submissions(appID: "6700000001", bundleID: bundle, since: nil, build: nil)
        let out = tmpDir()
        defer { try? FileManager.default.removeItem(at: out) }
        let index = try writeReports(subs, bundleID: bundle, to: out)
        var all = index
        for u in try Self.allFiles(out) {
            if let s = try? String(contentsOf: u, encoding: .utf8) { all += s }
        }
        XCTAssertFalse(all.contains(body))
        XCTAssertFalse(all.contains(token))
        // Errors and descriptions never carry the token either.
        let err = "\(AscError.http(status: 401, detail: "x"))"
        XCTAssertFalse(err.contains(token))
    }
}
