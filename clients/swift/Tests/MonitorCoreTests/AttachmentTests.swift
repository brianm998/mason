// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// Answers each request from a script; `held` uploads wait until `finish`.
private actor FakeDaemon: AttachmentTransport {
    var requests: [AttachmentRequest] = []
    private var answers: [(Int, String)] = []
    private var held = false
    private var waiting: [CheckedContinuation<Void, Never>] = []
    private var arrived: [CheckedContinuation<Void, Never>] = []

    init(_ answers: [(Int, String)], held: Bool = false) {
        self.answers = answers
        self.held = held
    }

    func send(_ r: AttachmentRequest) async throws -> (Int, Data) {
        requests.append(r)
        arrived.forEach { $0.resume() }
        arrived = []
        if held { await withCheckedContinuation { waiting.append($0) } }
        let (status, body) = answers.isEmpty ? (500, "") : answers.removeFirst()
        return (status, Data(body.utf8))
    }

    /// Wait for the first request.
    func started() async {
        if requests.isEmpty { await withCheckedContinuation { arrived.append($0) } }
    }

    func finish() {
        held = false
        waiting.forEach { $0.resume() }
        waiting = []
    }
}

private func added(_ name: String) -> (Int, String) {
    (200, #"{"attachment":{"name":"\#(name)","bytes":3,"added_ms":1,"path":"/x"},"released":false}"#)
}

private let tooLarge = (413, #"{"error":"\"big.bin\" is too large: a file is limited to 25 MB"}"#)
private let shot = AttachmentSource.data(name: "a shot&1.png", Data("png".utf8))

@MainActor
final class AttachmentTests: XCTestCase {
    func testUploadRequestAndState() async {
        let daemon = FakeDaemon([added("a shot&1.png")], held: true)
        let store = AttachmentStore()
        store.transport = daemon
        let upload = store.attach(task: 7, [shot], fromCard: true)
        XCTAssertTrue(store.isUploading(7))
        XCTAssertEqual(store.uploading[7], ["a shot&1.png"])
        await daemon.started()
        await daemon.finish()
        await upload.value
        XCTAssertFalse(store.isUploading(7))
        XCTAssertNil(store.errors[7])
        XCTAssertEqual(store.cardFiles(task: 7), [AttachmentInfo(name: "a shot&1.png", bytes: 3)])
        let sent = await daemon.requests
        XCTAssertEqual(sent.map(\.method), ["POST"])
        XCTAssertEqual(sent.first?.path, "/tasks/7/attachments?name=a%20shot%261.png")
        XCTAssertEqual(sent.first?.body, Data("png".utf8))
    }

    func testAnAnswerWaitsForARunningUpload() async {
        let daemon = FakeDaemon([added("a.png")], held: true)
        let store = AttachmentStore()
        store.transport = daemon
        var sent = 0
        let upload = store.attach(task: 7, [shot])
        store.whenIdle(task: 7) { sent += 1 }
        await daemon.started()
        XCTAssertEqual(sent, 0)
        XCTAssertTrue(store.isWaiting(7))
        await daemon.finish()
        await upload.value
        XCTAssertEqual(sent, 1)
        XCTAssertFalse(store.isWaiting(7))
        store.whenIdle(task: 7) { sent += 1 }
        XCTAssertEqual(sent, 2, "with nothing running it goes at once")
    }

    /// The card clears its fields only when the answer is sent, so a dropped answer keeps them.
    func testARefusedUploadDropsTheWaitingAnswerAndSaysWhy() async {
        let daemon = FakeDaemon([tooLarge], held: true)
        let store = AttachmentStore()
        store.transport = daemon
        var typed = "my words"
        let upload = store.attach(task: 7, [shot], fromCard: true)
        store.whenIdle(task: 7) { typed = "" }
        await daemon.started()
        await daemon.finish()
        await upload.value
        XCTAssertEqual(typed, "my words")
        XCTAssertFalse(store.isWaiting(7))
        XCTAssertEqual(store.errors[7], "\"big.bin\" is too large: a file is limited to 25 MB")
        XCTAssertEqual(store.cardFiles(task: 7), [])
    }

    func testListAndRemove() async {
        let daemon = FakeDaemon([(200, #"{"attachments":[{"name":"a.log","bytes":9,"added_ms":1,"path":"/x"}]}"#),
                                 (200, #"{"ok":true}"#)])
        let store = AttachmentStore()
        store.transport = daemon
        await store.refresh(task: 7)
        XCTAssertEqual(store.files[7], [AttachmentInfo(name: "a.log", bytes: 9)])
        await store.remove(task: 7, name: "a.log")
        XCTAssertEqual(store.files[7], [])
        let sent = await daemon.requests
        XCTAssertEqual(sent.map { "\($0.method) \($0.path)" },
                       ["GET /tasks/7/attachments", "DELETE /tasks/7/attachments/a.log"])
    }

    func testAPasteWithTextStaysATextPaste() {
        let png = Data("png".utf8)
        let file = URL(fileURLWithPath: "/tmp/shot.png")
        XCTAssertEqual(PasteContent(text: "words").attachments, [])
        XCTAssertEqual(PasteContent(text: "words", image: png).attachments, [])
        XCTAssertEqual(PasteContent(text: "words", files: [file]).attachments, [])
        XCTAssertEqual(PasteContent().attachments, [])
        XCTAssertEqual(PasteContent(image: png).attachments, [.data(name: "pasted image.png", png)])
        // Finder's copy of a file carries its name as text.
        XCTAssertEqual(PasteContent(text: "shot.png", files: [file], image: png).attachments, [.file(file)])
    }

    func testANewTaskIsFiledHeldAndCarriedOnWithAfterARefusal() async throws {
        let daemon = FakeDaemon([(200, #"{"task":12,"seq":3}"#), added("a.png"), tooLarge, added("c.png")])
        let store = AttachmentStore()
        store.transport = daemon
        let filing = NewTaskFiling()
        filing.add(["a.png", "big.bin"].map { .data(name: $0, Data("x".utf8)) })
        var done = await filing.file(project: "p", title: "t", body: "b", store: store)
        XCTAssertFalse(done)
        XCTAssertEqual(filing.filed, 12)
        XCTAssertEqual(filing.pending.map(\.name), ["big.bin"])
        XCTAssertEqual(filing.error,
                       "Task #12 is filed and waits as proposed: \"big.bin\" is too large: a file is limited to 25 MB")
        filing.remove(at: 0)
        filing.add([.data(name: "c.png", Data("x".utf8))])
        done = await filing.file(project: "p", title: "t", body: "b", store: store)
        XCTAssertTrue(done)
        let sent = await daemon.requests
        XCTAssertEqual(sent.map(\.path), ["/tasks", "/tasks/12/attachments?name=a.png",
                                          "/tasks/12/attachments?name=big.bin&release=1",
                                          "/tasks/12/attachments?name=c.png&release=1"])
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: XCTUnwrap(sent.first?.body)) as? [String: Any])
        XCTAssertEqual(json["hold_for_attachments"] as? Bool, true)
        XCTAssertEqual(json["title"] as? String, "t")
    }

    func testTheLoopbackRequestCarriesTheOwnersSecret() throws {
        let t = LoopbackAttachmentTransport(actor: "owner") { nil }
        let r = AttachmentRequest(method: "GET", path: "/tasks/1/attachments")
        let req = try XCTUnwrap(t.urlRequest(r, info: DaemonInfo(port: 4321, secret: "s")))
        XCTAssertEqual(req.url?.absoluteString, "http://127.0.0.1:4321/tasks/1/attachments")
        XCTAssertEqual(req.value(forHTTPHeaderField: "x-mason-secret"), "s")
        XCTAssertEqual(req.value(forHTTPHeaderField: "x-mason-as"), "owner")
        XCTAssertNil(t.urlRequest(r, info: DaemonInfo(port: 4321, host: "far.local")))
    }
}
