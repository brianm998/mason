// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// s432: the health banner's Open session button and the sidebar's Active sessions panel.
@MainActor
final class OwnerSessionTests: XCTestCase {
    private func session(_ id: UInt64, kind: String, label: String, working: Bool = false, waiting: Bool = false) -> Mason_V1_ActiveSession {
        var s = Mason_V1_ActiveSession()
        s.id = id
        s.kind = kind
        s.label = label
        s.working = working
        s.waiting = waiting
        return s
    }

    func testThePanelCountsTaskAndHealthSessionsAndHidesAtZero() {
        XCTAssertNil(ActiveSessions.title([]))
        let both = [session(1, kind: "task", label: "#4 Fix it", working: true), session(2, kind: "health", label: "Pipeline health", waiting: true)]
        XCTAssertEqual(ActiveSessions.title(both), "Active sessions (2)")
        XCTAssertEqual(ActiveSessions.marker(both[0]), "replying")
        XCTAssertEqual(ActiveSessions.marker(both[1]), "waiting for you")
        XCTAssertEqual(ActiveSessions.marker(session(3, kind: "task", label: "x")), "")
    }

    func testOpenSessionOpensTheDialogOnThatSession() {
        let model = MonitorModel()
        var banner = Mason_V1_Banner()
        banner.kind = "health"
        banner.session = 7
        banner.text = "Pipeline health #7: Cancel the slow task?"
        var h = Mason_V1_HeaderView()
        h.banners = [banner]
        model.header = h
        XCTAssertNil(model.ownerSessionDialog)
        model.openOwnerSession(model.header!.banners[0].session)
        XCTAssertEqual(model.ownerSessionDialog, 7)
        model.closeOwnerSession()
        XCTAssertNil(model.ownerSessionDialog)
    }

    func testDoneAndContinueOnAHandedOffSessionSendTheirRequestsInOrder() {
        var row = session(7, kind: "task", label: "#4 Fix it")
        row.handoffApp = "Codex"
        XCTAssertEqual(ActiveSessions.marker(row), "open in Codex")
        let t = OwnerSessionTranscript(json: #"{"session":{"id":7,"state":"handed_off","handoff":{"app":"Claude","at_ms":1}}}"#)
        XCTAssertEqual(t.handoffApp, "Claude")
        XCTAssertFalse(ChatControls.canWrite(t))

        let model = MonitorModel()
        var sent: [Mason_V1_Command] = []
        model.sender = { sent.append($0) }
        func ok(_ id: String) {
            var r = Mason_V1_CommandResult()
            r.id = id; r.ok = true; r.json = "{}"
            model.handle(result: r)
        }
        model.endHandoff(7)
        XCTAssertEqual(sent.map { "\($0.raw.method) \($0.raw.path)" }, ["POST /sessions/7/done"])
        ok(sent[0].id)
        XCTAssertNil(model.ownerSessionDialog)

        sent = []
        model.continueInMason(7)
        XCTAssertNil(model.ownerSessionDialog, "the chat waits for the hand-off to end")
        ok(sent[0].id)
        XCTAssertEqual(model.ownerSessionDialog, 7)
        XCTAssertEqual(sent.prefix(2).map { "\($0.raw.method) \($0.raw.path)" },
                       ["POST /sessions/7/done", "GET /sessions/7"])
    }

    func testATranscriptIsReadFromTheDaemonsAnswer() {
        let t = OwnerSessionTranscript(json: #"{"session":{"id":7,"kind":"health","state":"open","working":false,"messages":[{"id":1,"role":"agent","text":"hello"}]}}"#)
        XCTAssertEqual(t.id, 7)
        XCTAssertEqual(t.kind, "health")
        XCTAssertEqual(t.messages.map(\.text), ["hello"])
    }

    // MARK: a message and a link that is down (#3998)

    /// A model with session 7 open and idle, and the commands it sends.
    @MainActor
    private final class Chat {
        let model = MonitorModel()
        var sent: [Mason_V1_Command] = []
        var texts: [String] {
            sent.filter { $0.raw.path == "/sessions/7/messages" }.map {
                let o = try? JSONSerialization.jsonObject(with: Data($0.raw.json.utf8)) as? [String: Any]
                return o?["text"] as? String ?? ""
            }
        }
        var lastSend: String { sent.last { $0.raw.path == "/sessions/7/messages" }?.id ?? "" }
        var fetches: Int { sent.filter { $0.raw.path == "/sessions/7" }.count }
    }

    private func chat() -> Chat {
        let c = Chat()
        c.model.sender = { [unowned c] in c.sent.append($0) }
        c.model.apply(welcome())
        c.model.ownerSessionDialog = 7
        fetched(c, [(1, "agent", "hello")])
        return c
    }

    private func welcome() -> Mason_V1_ServerMessage {
        var m = Mason_V1_ServerMessage()
        m.welcome = Mason_V1_Welcome()
        return m
    }

    private func result(_ c: Chat, _ id: String, ok: Bool, error: String = "", json: String = "") {
        var r = Mason_V1_CommandResult()
        r.id = id
        r.ok = ok
        r.error = error
        r.json = json
        c.model.handle(result: r)
    }

    /// masond's answer to the fetch of session 7.
    private func fetched(_ c: Chat, _ rows: [(Int, String, String)], working: Bool = false) {
        let list: [[String: Any]] = rows.map { ["id": $0.0, "role": $0.1, "text": $0.2] }
        let o: [String: Any] = ["session": ["id": 7, "state": working ? "working" : "open", "working": working, "messages": list]]
        result(c, "osession:7", ok: true, json: String(decoding: try! JSONSerialization.data(withJSONObject: o), as: UTF8.self))
    }

    private func say(_ c: Chat, _ text: String) {
        c.model.chatComposer.draft = text
        c.model.submitChat()
    }

    func testAMessageSentWhileTheLinkIsDownGoesOutAfterTheReconnect() {
        let c = chat()
        c.model.disconnected()
        say(c, "first")
        say(c, "second")
        XCTAssertEqual(c.texts, [])
        XCTAssertEqual(c.model.chatComposer.queued.map(\.text), ["first", "second"])
        XCTAssertFalse(c.model.ownerSession?.working ?? true)
        let before = c.fetches
        c.model.apply(welcome())
        XCTAssertEqual(c.fetches, before + 1)
        XCTAssertEqual(c.texts, [], "not before the session is fetched again")
        fetched(c, [(1, "agent", "hello")])
        XCTAssertEqual(c.texts, ["first"])
        XCTAssertEqual(c.model.chatComposer.queued.map(\.text), ["second"])
    }

    func testARefusedOrUnsentMessageReturnsToTheDraft() {
        // Refused: back before what was typed since.
        let c = chat()
        say(c, "please")
        XCTAssertEqual(c.model.chatComposer.draft, "")
        c.model.chatComposer.draft = "typed since"
        result(c, c.lastSend, ok: false, error: "the agent is still replying")
        XCTAssertEqual(c.model.chatComposer.draft, "please\n\ntyped since")
        XCTAssertEqual(c.model.ownerSessionError, "the agent is still replying")
        XCTAssertFalse(c.model.ownerSession?.working ?? true)

        // Never handed to a socket: the connection has none.
        let d = chat()
        let connection = MonitorConnection(model: d.model, port: 1)
        say(d, "lost one")
        XCTAssertEqual(d.model.chatComposer.draft, "lost one")
        XCTAssertFalse(d.model.ownerSession?.working ?? true)
        withExtendedLifetime(connection) {}

        // Another session is on screen by the time of the refusal: it does not get the text.
        let e = chat()
        say(e, "for seven")
        let id = e.lastSend
        e.model.openOwnerSession(8)
        result(e, id, ok: false, error: "no")
        XCTAssertEqual(e.model.chatComposer.draft, "")
        XCTAssertNil(e.model.ownerSessionError)
        e.model.openOwnerSession(7)
        XCTAssertEqual(e.model.chatComposer.draft, "for seven")
    }

    private func pushed(_ c: Chat, after: UInt64 = 0, _ rows: [(UInt64, String, String)] = [], working: Bool) {
        var m = Mason_V1_ServerMessage()
        m.sessionUpdate = .with {
            $0.session = 7
            $0.after = after
            $0.working = working
            $0.messages = rows.map { r in .with { $0.id = r.0; $0.role = r.1; $0.kind = r.1; $0.text = r.2 } }
        }
        c.model.apply(m)
    }

    func testAFetchOvertakenByTheEndOfTheTurnDoesNotBringTheTurnBack() {
        let c = chat()
        say(c, "go")
        let before = c.fetches
        // Accepted: the session is fetched. masond reads it with the turn running, but the turn's
        // end is pushed before that answer arrives.
        result(c, c.lastSend, ok: true)
        XCTAssertEqual(c.fetches, before + 1)
        pushed(c, after: 1, [(2, "owner", "go")], working: true)
        pushed(c, after: 2, [(3, "agent", "done")], working: true)
        pushed(c, after: 3, working: false)
        fetched(c, [(1, "agent", "hello"), (2, "owner", "go")], working: true)
        XCTAssertEqual(c.model.ownerSession?.messages.map(\.text), ["hello", "go", "done"])
        XCTAssertFalse(c.model.ownerSession?.working ?? true)
        XCTAssertEqual(c.model.ownerSession?.state, "open")
        // A fetch nothing overtook is taken as it is.
        c.model.refreshOwnerSession()
        fetched(c, [(1, "agent", "hello"), (2, "owner", "go")], working: true)
        XCTAssertEqual(c.model.ownerSession?.messages.count, 2)
        XCTAssertTrue(c.model.ownerSession?.working ?? false)
    }

    func testAnUpdateBeforeTheFirstFetchIsAnsweredIsAskedForAgain() {
        let c = chat()
        c.model.closeOwnerSession()
        c.model.openOwnerSession(7)
        let before = c.fetches
        pushed(c, after: 1, [(2, "agent", "done")], working: false)
        fetched(c, [(1, "agent", "hello")], working: true)
        XCTAssertEqual(c.fetches, before + 1)
        fetched(c, [(1, "agent", "hello"), (2, "agent", "done")])
        XCTAssertEqual(c.model.ownerSession?.messages.count, 2)
        XCTAssertFalse(c.model.ownerSession?.working ?? true)
        XCTAssertEqual(c.fetches, before + 1, "and only once")
    }

    func testAReconnectClearsAStuckWorkingState() {
        let c = chat()
        say(c, "go")
        XCTAssertTrue(c.model.ownerSession?.working ?? false)
        c.model.disconnected()
        let before = c.fetches
        c.model.apply(welcome())
        XCTAssertEqual(c.fetches, before + 1)
        fetched(c, [(1, "agent", "hello")])
        XCTAssertFalse(c.model.ownerSession?.working ?? true)
        XCTAssertEqual(c.model.chatComposer.draft, "go", "it did not arrive")
        XCTAssertEqual(c.texts, ["go"], "and it is not sent again by itself")
    }

    func testAfterAReconnectTheTranscriptSaysWhetherAMessageArrived() {
        // It arrived: nothing comes back, and the queue waits for its turn to end.
        let c = chat()
        say(c, "go")
        say(c, "next")
        c.model.disconnected()
        c.model.apply(welcome())
        fetched(c, [(1, "agent", "hello"), (2, "owner", "go")], working: true)
        XCTAssertEqual(c.model.chatComposer.draft, "")
        XCTAssertEqual(c.model.chatComposer.queued.map(\.text), ["next"])
        fetched(c, [(1, "agent", "hello"), (2, "owner", "go"), (3, "agent", "done")])
        XCTAssertEqual(c.texts, ["go", "next"])

        // The same words again: the earlier row is not this message's. It did not arrive, so it
        // and what was queued behind it go back, in order.
        let d = chat()
        fetched(d, [(1, "owner", "again")])
        say(d, "again")
        say(d, "after it")
        d.model.disconnected()
        d.model.apply(welcome())
        fetched(d, [(1, "owner", "again")])
        XCTAssertEqual(d.model.chatComposer.draft, "again\n\nafter it")
        XCTAssertTrue(d.model.chatComposer.queued.isEmpty)
        XCTAssertEqual(d.texts, ["again"])

        // Two identical messages, one row: the first arrived, the second comes back.
        let e = chat()
        e.model.sendOwnerMessage("twice")
        e.model.sendOwnerMessage("twice")
        e.model.disconnected()
        e.model.apply(welcome())
        fetched(e, [(1, "agent", "hello"), (2, "owner", "twice")])
        XCTAssertEqual(e.model.chatComposer.draft, "twice")
    }

    func testAnotherDaemonGetsNoneOfTheLastOnesText() {
        let c = chat()
        c.model.chatBelongs(toDaemon: "aa")
        c.model.disconnected()
        say(c, "for the first")
        c.model.chatBelongs(toDaemon: "bb")
        XCTAssertNil(c.model.ownerSessionDialog)
        c.model.openOwnerSession(7)
        XCTAssertEqual(c.model.chatComposer.draft, "")
        XCTAssertTrue(c.model.chatComposer.queued.isEmpty)
    }
}
