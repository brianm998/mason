// SPDX-License-Identifier: GPL-3.0-or-later
//
// Reads TestFlight crash feedback through the App Store Connect API:
//   GET /v1/apps?filter[bundleId]=<id>                          -> the app's id
//   GET /v1/apps/{id}/betaFeedbackCrashSubmissions?include=build -> the submissions (paged, links.next)
//   GET /v1/betaFeedbackCrashSubmissions/{id}/crashLog          -> betaCrashLogs, attributes.logText
// A transport answers one URL; the live one uses URLSession, the offline one reads a folder.

import Foundation

public protocol Transport {
    func get(_ url: URL) async throws -> (status: Int, body: Data)
}

public struct LiveTransport: Transport {
    public let token: String
    public init(token: String) { self.token = token }
    public func get(_ url: URL) async throws -> (status: Int, body: Data) {
        var req = URLRequest(url: url)
        req.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        let (data, resp) = try await URLSession.shared.data(for: req)
        return ((resp as? HTTPURLResponse)?.statusCode ?? 0, data)
    }
}

/// Reads recorded responses: apps.json, submissions.json (page one), submissions-<cursor>.json
/// for a next link carrying `cursor=<cursor>`, crashlog-<submission id>.json. A missing file is a 404.
public struct FolderTransport: Transport {
    public let dir: URL
    public init(dir: URL) { self.dir = dir }
    public func get(_ url: URL) async throws -> (status: Int, body: Data) {
        let path = url.path
        let query = URLComponents(url: url, resolvingAgainstBaseURL: false)?.queryItems ?? []
        var name: String
        if path.hasSuffix("/apps") {
            name = "apps.json"
        } else if path.hasSuffix("/betaFeedbackCrashSubmissions") {
            if let c = query.first(where: { $0.name == "cursor" })?.value { name = "submissions-\(c).json" }
            else { name = "submissions.json" }
        } else if path.hasSuffix("/crashLog") {
            let parts = path.split(separator: "/")
            name = "crashlog-\(parts[parts.count - 2]).json"
        } else {
            return (404, Data())
        }
        let file = dir.appendingPathComponent(name)
        guard let data = try? Data(contentsOf: file) else { return (404, Data()) }
        // A fixture whose body has an `errors` array is an error answer with its own status.
        if let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
           let errs = obj["errors"] as? [[String: Any]], let st = errs.first?["status"] as? String, let n = Int(st) {
            return (n, data)
        }
        return (200, data)
    }
}

public struct Submission: Equatable {
    public var id: String
    public var created: Date?
    public var comment: String
    public var deviceModel: String
    public var osVersion: String
    public var bundleId: String?
    public var build: String?
    public var appVersion: String?
    public var crashLog: String?
}

public func parseDate(_ s: String) -> Date? {
    let f = ISO8601DateFormatter()
    f.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
    if let d = f.date(from: s) { return d }
    f.formatOptions = [.withInternetDateTime]
    if let d = f.date(from: s) { return d }
    f.formatOptions = [.withFullDate]
    return f.date(from: s)
}

func errorDetail(_ body: Data) -> String {
    if let obj = try? JSONSerialization.jsonObject(with: body) as? [String: Any],
       let errs = obj["errors"] as? [[String: Any]] {
        return errs.map { e in
            [e["code"], e["title"], e["detail"]].compactMap { $0 as? String }.joined(separator: ": ")
        }.joined(separator: "; ")
    }
    return "no error body"
}

public struct CrashClient {
    public let transport: Transport
    public let base: URL
    public init(transport: Transport, base: URL = URL(string: "https://api.appstoreconnect.apple.com")!) {
        self.transport = transport
        self.base = base
    }

    func json(_ url: URL) async throws -> (Int, [String: Any]) {
        let (status, body) = try await transport.get(url)
        if status >= 400 && status != 404 { throw AscError.http(status: status, detail: errorDetail(body)) }
        let obj = (try? JSONSerialization.jsonObject(with: body)) as? [String: Any] ?? [:]
        return (status, obj)
    }

    public func appID(bundleID: String) async throws -> String {
        var c = URLComponents(url: base.appendingPathComponent("v1/apps"), resolvingAgainstBaseURL: false)!
        c.queryItems = [URLQueryItem(name: "filter[bundleId]", value: bundleID), URLQueryItem(name: "limit", value: "2")]
        let (status, obj) = try await json(c.url!)
        guard status == 200, let data = obj["data"] as? [[String: Any]], let id = data.first?["id"] as? String else {
            throw AscError.badResponse("no app with bundle id \(bundleID)")
        }
        return id
    }

    /// All submissions of the app, following `links.next`, newest first, with their crash logs.
    public func submissions(appID: String, bundleID: String, since: Date?, build: String?) async throws -> [Submission] {
        var c = URLComponents(url: base.appendingPathComponent("v1/apps/\(appID)/betaFeedbackCrashSubmissions"),
                              resolvingAgainstBaseURL: false)!
        c.queryItems = [URLQueryItem(name: "include", value: "build"), URLQueryItem(name: "limit", value: "200")]
        var next: URL? = c.url
        var out: [Submission] = []
        var pages = 0
        while let url = next, pages < 50 {
            pages += 1
            let (_, obj) = try await json(url)
            var builds: [String: String] = [:]
            for inc in obj["included"] as? [[String: Any]] ?? [] where inc["type"] as? String == "builds" {
                if let id = inc["id"] as? String, let v = (inc["attributes"] as? [String: Any])?["version"] as? String {
                    builds[id] = v
                }
            }
            for item in obj["data"] as? [[String: Any]] ?? [] {
                guard let id = item["id"] as? String else { continue }
                let a = item["attributes"] as? [String: Any] ?? [:]
                var s = Submission(
                    id: id, created: (a["createdDate"] as? String).flatMap(parseDate),
                    comment: a["comment"] as? String ?? "", deviceModel: a["deviceModel"] as? String ?? "",
                    osVersion: a["osVersion"] as? String ?? "", bundleId: a["buildBundleId"] as? String)
                let rel = ((item["relationships"] as? [String: Any])?["build"] as? [String: Any])?["data"] as? [String: Any]
                if let bid = rel?["id"] as? String { s.build = builds[bid] }
                if let b = s.bundleId, b != bundleID { continue }
                if let since, let d = s.created, d < since { continue }
                out.append(s)
            }
            let links = obj["links"] as? [String: Any]
            next = (links?["next"] as? String).flatMap(URL.init(string:))
        }
        for i in out.indices {
            out[i].crashLog = try await crashLog(id: out[i].id)
            let h = logHeader(out[i].crashLog ?? "")
            if out[i].build == nil { out[i].build = h.build }
            out[i].appVersion = h.version
        }
        if let build { out = out.filter { $0.build == build } }
        out.sort { ($0.created ?? .distantPast) > ($1.created ?? .distantPast) }
        return out
    }

    /// nil when the submission has no crash log (404, or an empty answer).
    public func crashLog(id: String) async throws -> String? {
        let url = base.appendingPathComponent("v1/betaFeedbackCrashSubmissions/\(id)/crashLog")
        let (status, obj) = try await json(url)
        if status == 404 { return nil }
        let text = ((obj["data"] as? [String: Any])?["attributes"] as? [String: Any])?["logText"] as? String
        return (text?.isEmpty ?? true) ? nil : text
    }
}
