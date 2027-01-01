// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import Observation

/// Files attached to a task (the daemon's `/tasks/{id}/attachments` routes). The monitor's
/// commands carry JSON only, so the bytes go as plain HTTP on the daemon's loopback listener.

/// The daemon's largest file. The monitor reads at most one byte more, so a huge file is still
/// refused in the daemon's words without being read whole.
public let attachmentReadLimit = 25 * 1024 * 1024 + 1

/// One file the daemon holds for a task.
public struct AttachmentInfo: Identifiable, Equatable, Sendable, Decodable {
    public let name: String
    public let bytes: UInt64
    public var id: String { name }

    public init(name: String, bytes: UInt64) {
        self.name = name
        self.bytes = bytes
    }

    public var isImage: Bool {
        ["png", "jpg", "jpeg", "gif", "heic", "tif", "tiff", "bmp", "webp"]
            .contains((name as NSString).pathExtension.lowercased())
    }
}

/// A file the owner chose, not yet sent: one on disk, or an image from the clipboard or a drag.
public enum AttachmentSource: Equatable, Sendable {
    case file(URL)
    case data(name: String, Data)

    public var name: String {
        switch self {
        case .file(let u): return u.lastPathComponent
        case .data(let n, _): return n
        }
    }

    /// The bytes to send, and the reason when they cannot be read.
    func load() throws -> Data {
        switch self {
        case .data(_, let d): return d
        case .file(let u):
            var folder: ObjCBool = false
            if FileManager.default.fileExists(atPath: u.path, isDirectory: &folder), folder.boolValue {
                throw AttachmentFailure("\(name) is a folder, not a file")
            }
            do {
                let h = try FileHandle(forReadingFrom: u)
                defer { try? h.close() }
                return try h.read(upToCount: attachmentReadLimit) ?? Data()
            } catch {
                throw AttachmentFailure("cannot read \(name): \(error.localizedDescription)")
            }
        }
    }
}

/// What the clipboard holds, as far as a paste is concerned.
public struct PasteContent: Equatable, Sendable {
    public var text: String?
    public var files: [URL]
    public var image: Data?

    public init(text: String? = nil, files: [URL] = [], image: Data? = nil) {
        self.text = text
        self.files = files
        self.image = image
    }

    /// The files this paste attaches; empty when it is a text paste (or nothing), which is left to
    /// the text field. Finder puts the copied files' names on the clipboard as text too: that is
    /// not text the owner copied.
    public var attachments: [AttachmentSource] {
        if let text, !text.isEmpty {
            let lines = text.split(whereSeparator: \.isNewline).map(String.init)
            let names = !files.isEmpty && lines.count == files.count
                && zip(lines, files).allSatisfy { $0 == $1.lastPathComponent || $0 == $1.path }
            if !names { return [] }
        }
        if !files.isEmpty { return files.map { .file($0) } }
        if let image { return [.data(name: "pasted image.png", image)] }
        return []
    }
}

public struct AttachmentRequest: Equatable, Sendable {
    public var method: String
    public var path: String
    public var body: Data?
    public var contentType: String?

    public init(method: String, path: String, body: Data? = nil, contentType: String? = nil) {
        self.method = method
        self.path = path
        self.body = body
        self.contentType = contentType
    }
}

/// HTTP to the daemon: the status and the body.
public protocol AttachmentTransport: Sendable {
    func send(_ r: AttachmentRequest) async throws -> (Int, Data)
}

/// The daemon on this machine, with the owner's secret from its data directory.
public struct LoopbackAttachmentTransport: AttachmentTransport {
    private let info: @Sendable () -> DaemonInfo?
    private let actor: String

    public init(actor: String, info: @escaping @Sendable () -> DaemonInfo?) {
        self.actor = actor
        self.info = info
    }

    public func urlRequest(_ r: AttachmentRequest, info: DaemonInfo) -> URLRequest? {
        guard info.host == nil, let url = URL(string: "http://127.0.0.1:\(info.port)\(r.path)") else { return nil }
        var req = URLRequest(url: url)
        req.httpMethod = r.method
        req.timeoutInterval = 120
        if let s = info.secret { req.setValue(s, forHTTPHeaderField: "x-mason-secret") }
        req.setValue(actor.replacingOccurrences(of: "\n", with: " "), forHTTPHeaderField: "x-mason-as")
        req.setValue("mason-monitor-swiftui", forHTTPHeaderField: "x-mason-client")
        if let t = r.contentType { req.setValue(t, forHTTPHeaderField: "Content-Type") }
        req.httpBody = r.body
        return req
    }

    public func send(_ r: AttachmentRequest) async throws -> (Int, Data) {
        guard let i = info(), let req = urlRequest(r, info: i) else {
            throw AttachmentFailure("masond on this machine is not found")
        }
        let session = URLSession(configuration: .ephemeral)
        defer { session.finishTasksAndInvalidate() }
        let (data, resp) = try await session.data(for: req)
        return ((resp as? HTTPURLResponse)?.statusCode ?? 0, data)
    }
}

/// Why a call failed, in the daemon's words when it gave any.
public struct AttachmentFailure: Error, Equatable, LocalizedError, Sendable {
    public let message: String
    public init(_ message: String) { self.message = message }
    public var errorDescription: String? { message }
}

private func queryValue(_ s: String) -> String {
    var ok = CharacterSet()
    ok.insert(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._~")
    return s.addingPercentEncoding(withAllowedCharacters: ok) ?? ""
}

/// The attachments of the tasks a monitor shows: the lists, the uploads running, what failed,
/// and an answer that waits for an upload.
@MainActor
@Observable
public final class AttachmentStore {
    @ObservationIgnored public var transport: AttachmentTransport?
    public private(set) var files: [UInt64: [AttachmentInfo]] = [:]
    /// The names being sent, per task.
    public private(set) var uploading: [UInt64: [String]] = [:]
    public private(set) var errors: [UInt64: String] = [:]
    /// The names attached from a task's question card since its last answer.
    public private(set) var cardNames: [UInt64: Set<String>] = [:]
    private var queued: [UInt64: @MainActor () -> Void] = [:]
    public private(set) var contents: [String: Data] = [:]

    public init() {}

    private func call(_ r: AttachmentRequest) async throws -> Data {
        guard let transport else { throw AttachmentFailure("this monitor cannot send files") }
        let status: Int
        let data: Data
        do {
            (status, data) = try await transport.send(r)
        } catch let e as AttachmentFailure {
            throw e
        } catch {
            throw AttachmentFailure("cannot reach masond: \(error.localizedDescription)")
        }
        guard (200..<300).contains(status) else {
            let said = ((try? JSONSerialization.jsonObject(with: data)) as? [String: Any])?["error"] as? String
            throw AttachmentFailure(said ?? "masond answered HTTP \(status)")
        }
        return data
    }

    /// Send one file; `release` starts a new task that waits for its files.
    func upload(task: UInt64, _ source: AttachmentSource, release: Bool = false) async throws -> AttachmentInfo {
        let bytes = try await Task.detached { try source.load() }.value
        let data = try await call(AttachmentRequest(
            method: "POST",
            path: "/tasks/\(task)/attachments?name=\(queryValue(source.name))\(release ? "&release=1" : "")",
            body: bytes, contentType: "application/octet-stream"))
        struct Added: Decodable { let attachment: AttachmentInfo }
        guard let a = try? JSONDecoder().decode(Added.self, from: data).attachment else {
            throw AttachmentFailure("masond's answer could not be read")
        }
        return a
    }

    /// File a new task that waits, proposed, for its files; its number.
    func fileHeldTask(project: String, title: String, body: String) async throws -> UInt64 {
        let json: [String: Any] = ["project": project, "title": title, "body": body, "priority": "normal",
                                   "hold_for_attachments": true]
        let data = try await call(AttachmentRequest(
            method: "POST", path: "/tasks", body: try JSONSerialization.data(withJSONObject: json),
            contentType: "application/json"))
        let o = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        guard let n = (o?["task"] as? NSNumber)?.uint64Value else {
            throw AttachmentFailure("masond did not say which task it filed")
        }
        return n
    }

    func approve(task: UInt64) async throws {
        _ = try await call(AttachmentRequest(method: "POST", path: "/tasks/\(task)/approve"))
    }

    /// Upload files as soon as they are chosen. `fromCard` lists them on the task's card.
    @discardableResult
    public func attach(task: UInt64, _ sources: [AttachmentSource], fromCard: Bool = false) -> Task<Void, Never> {
        guard !sources.isEmpty else { return Task {} }
        errors[task] = nil
        // Counted before the first await, so an answer sent right after waits.
        uploading[task, default: []].append(contentsOf: sources.map(\.name))
        return Task {
            for s in sources {
                do {
                    let a = try await upload(task: task, s)
                    files[task] = (files[task] ?? []).filter { $0.name != a.name } + [a]
                    if fromCard { cardNames[task, default: []].insert(a.name) }
                } catch {
                    errors[task] = error.localizedDescription
                    // The waiting answer is not sent without its file; the typed text stays.
                    queued[task] = nil
                }
                if let i = uploading[task]?.firstIndex(of: s.name) { uploading[task]?.remove(at: i) }
            }
            if !isUploading(task) {
                uploading[task] = nil
                let send = queued.removeValue(forKey: task)
                send?()
            }
        }
    }

    public func isUploading(_ task: UInt64) -> Bool { !(uploading[task] ?? []).isEmpty }

    /// Whether an answer is waiting for an upload to end.
    public func isWaiting(_ task: UInt64) -> Bool { queued[task] != nil }

    /// Run `send` now, or when the task's uploads have all succeeded. A later call replaces it.
    public func whenIdle(task: UInt64, _ send: @escaping @MainActor () -> Void) {
        if isUploading(task) { queued[task] = send } else { send() }
    }

    /// The card was answered: the next card starts with an empty list.
    public func cardAnswered(task: UInt64) {
        cardNames[task] = nil
        errors[task] = nil
    }

    public func cardFiles(task: UInt64) -> [AttachmentInfo] {
        let mine = cardNames[task] ?? []
        return (files[task] ?? []).filter { mine.contains($0.name) }
    }

    public func refresh(task: UInt64) async {
        struct List: Decodable { let attachments: [AttachmentInfo] }
        do {
            let data = try await call(AttachmentRequest(method: "GET", path: "/tasks/\(task)/attachments"))
            files[task] = try JSONDecoder().decode(List.self, from: data).attachments
        } catch {
            errors[task] = error.localizedDescription
        }
    }

    public func remove(task: UInt64, name: String) async {
        do {
            _ = try await call(AttachmentRequest(method: "DELETE", path: "/tasks/\(task)/attachments/\(queryValue(name))"))
            files[task]?.removeAll { $0.name == name }
            cardNames[task]?.remove(name)
            contents = contents.filter { !$0.key.hasPrefix("\(task)/\(name)/") }
            errors[task] = nil
        } catch {
            errors[task] = error.localizedDescription
        }
    }

    public static func contentKey(task: UInt64, _ a: AttachmentInfo) -> String { "\(task)/\(a.name)/\(a.bytes)" }

    /// A file's bytes, for a thumbnail or to open it; kept once read.
    public func content(task: UInt64, _ a: AttachmentInfo) async -> Data? {
        let key = Self.contentKey(task: task, a)
        if let d = contents[key] { return d }
        do {
            let d = try await call(AttachmentRequest(method: "GET", path: "/tasks/\(task)/attachments/\(queryValue(a.name))"))
            contents[key] = d
            return d
        } catch {
            errors[task] = error.localizedDescription
            return nil
        }
    }
}

/// The files of a task that is being added. The task is filed held, then each file is sent, the
/// last one releasing it, so it does not start without them. After a failure the same task is
/// carried on with, not filed again.
@MainActor
@Observable
public final class NewTaskFiling {
    public private(set) var pending: [AttachmentSource] = []
    /// The task, once filed.
    public private(set) var filed: UInt64?
    public private(set) var busy = false
    public private(set) var error: String?

    public init() {}

    public func add(_ sources: [AttachmentSource]) {
        guard !busy else { return }
        pending.append(contentsOf: sources)
        error = nil
    }

    public func remove(at i: Int) {
        guard !busy, pending.indices.contains(i) else { return }
        pending.remove(at: i)
        error = nil
    }

    /// True when the task is filed and every file is with it.
    public func file(project: String, title: String, body: String, store: AttachmentStore) async -> Bool {
        guard !busy else { return false }
        busy = true
        error = nil
        defer { busy = false }
        do {
            let task: UInt64
            if let t = filed {
                task = t
            } else {
                task = try await store.fileHeldTask(project: project, title: title, body: body)
                filed = task
            }
            // Every remaining file was removed after a failure: start the task as it is.
            if pending.isEmpty { try await store.approve(task: task) }
            while let next = pending.first {
                _ = try await store.upload(task: task, next, release: pending.count == 1)
                pending.removeFirst()
            }
            return true
        } catch {
            self.error = filed.map { "Task #\($0) is filed and waits as proposed: \(error.localizedDescription)" }
                ?? error.localizedDescription
            return false
        }
    }
}
