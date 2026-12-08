// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// #2082: the wand's Review tab against a fake daemon (commands recorded, answers fed in).
@MainActor
final class ReviewPopupTests: XCTestCase {
    static let draft = #"{"prompt":"Review MASON.","from_file":false,"default":{"account":"work","model":"opus","effort":"medium"},"open_session":null}"#
    static let choices = #"{"accounts":[{"account":"work","provider":"claude","models":["opus","sonnet"],"effort_levels":["low","medium"],"read_only":true},{"account":"codex","provider":"codex","models":["gpt"],"effort_levels":[],"read_only":true}],"default_access":"read_only"}"#

    private func fake() -> (MonitorModel, () -> [Mason_V1_Command]) {
        let model = MonitorModel()
        var sent: [Mason_V1_Command] = []
        model.sender = { sent.append($0) }
        return (model, { sent })
    }

    private func answer(_ m: MonitorModel, _ id: String, _ json: String, ok: Bool = true, error: String = "") {
        var r = Mason_V1_CommandResult()
        r.id = id
        r.ok = ok
        r.json = json
        r.error = error
        m.handle(result: r)
    }

    private func opened(_ m: MonitorModel, draft: String = ReviewPopupTests.draft) {
        m.beginReview()
        answer(m, "osession-choices", Self.choices)
        answer(m, "review-draft", draft)
    }

    private func posts(_ sent: [Mason_V1_Command]) -> [Mason_V1_Command] {
        sent.filter { $0.raw.method == "POST" && $0.raw.path == "/sessions/review" }
    }

    func testTheDraftFillsTheFieldsAndAsksOnlyForData() {
        let (m, sent) = fake()
        opened(m)
        XCTAssertEqual(m.reviewPopup?.prompt, "Review MASON.")
        XCTAssertEqual(m.reviewPopup?.account, "work")
        XCTAssertEqual(m.reviewPopup?.model, "opus")
        XCTAssertEqual(m.reviewPopup?.effort, "medium")
        XCTAssertTrue(sent().allSatisfy { $0.raw.method == "GET" })
        XCTAssertTrue(sent().contains { $0.raw.path == "/sessions/review/draft" })
    }

    func testStartSendsTheEditedValuesOnceAndOpensTheChat() throws {
        let (m, sent) = fake()
        opened(m)
        m.reviewPopup?.prompt = "Only look at the queue."
        m.reviewPopup?.model = "sonnet"
        m.reviewPopup?.effort = "low"
        m.startReview()
        m.startReview() // a second press while starting sends nothing
        let p = posts(sent())
        XCTAssertEqual(p.count, 1)
        let o = try JSONSerialization.jsonObject(with: Data(p[0].raw.json.utf8)) as? [String: String]
        XCTAssertEqual(o, ["prompt": "Only look at the queue.", "account": "work", "model": "sonnet", "effort": "low"])
        answer(m, "review-start", #"{"session":{"id":9,"kind":"review","created":true}}"#)
        XCTAssertEqual(m.ownerSessionDialog, 9)
        XCTAssertNil(m.reviewPopup)
        XCTAssertEqual(posts(sent()).count, 1)
    }

    func testEffortHidesForAnAdapterWithoutIt() {
        let (m, _) = fake()
        opened(m)
        XCTAssertTrue(m.reviewPopup!.showsEffort(m.chatChoices))
        m.reviewPopup?.choose(account: "codex", in: m.chatChoices)
        XCTAssertFalse(m.reviewPopup!.showsEffort(m.chatChoices))
        XCTAssertEqual(m.reviewPopup?.model, "")
        XCTAssertEqual(m.reviewPopup?.effort, "")
        XCTAssertFalse(m.reviewPopup!.body.contains("effort"))
    }

    func testCancelSendsNothing() {
        let (m, sent) = fake()
        opened(m)
        m.reviewPopup?.prompt = "edited"
        m.cancelReview()
        XCTAssertNil(m.reviewPopup)
        m.startReview()
        XCTAssertTrue(posts(sent()).isEmpty)
        XCTAssertNil(m.ownerSessionDialog)
    }

    func testARefusalIsShownAndKeepsTheEditedText() {
        let (m, _) = fake()
        opened(m)
        m.reviewPopup?.prompt = "my text"
        m.startReview()
        answer(m, "review-start", "{}", ok: false, error: "the codex adapter cannot run a review chat")
        XCTAssertEqual(m.reviewPopup?.error, "the codex adapter cannot run a review chat")
        XCTAssertEqual(m.reviewPopup?.prompt, "my text")
        XCTAssertEqual(m.reviewPopup?.starting, false)
        XCTAssertNil(m.ownerSessionDialog)
    }

    func testAnOpenReviewChatIsOfferedAndStartIsNotSent() {
        let (m, sent) = fake()
        opened(m, draft: #"{"prompt":"p","default":{"account":"work","model":"opus","effort":"medium"},"open_session":4}"#)
        XCTAssertEqual(m.reviewPopup?.openSession, 4)
        m.startReview()
        XCTAssertTrue(posts(sent()).isEmpty)
        m.openReviewChat()
        XCTAssertEqual(m.ownerSessionDialog, 4)
        XCTAssertNil(m.reviewPopup)
    }

    func testTheQuickIdeaStillFilesAsBefore() {
        let (m, sent) = fake()
        m.improve(project: "mason", text: "make it faster")
        let c = sent().last!
        XCTAssertEqual(c.raw.path, "/projects/mason/improve")
        XCTAssertTrue(c.raw.json.contains("make it faster"))
    }

    func testAReviewSessionIsNamedInTheHeaderAndHistory() {
        let t = OwnerSessionTranscript(json: #"{"session":{"id":4,"kind":"review","state":"open","messages":[]}}"#)
        XCTAssertTrue(ChatHeader.line(t).hasPrefix("Pipeline review"))
        let h = SessionHistoryEntry.list(json: #"{"sessions":[{"id":4,"kind":"review","state":"ended"}]}"#)
        XCTAssertEqual(h.first?.label, "Pipeline review")
    }
}
