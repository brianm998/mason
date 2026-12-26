// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// s1685: which options open the Instructions dialog, the per-step state machine, ticks across a
/// revision, the `steps_run` sent and the one-line copy. No window, no timing.
@MainActor
final class InstructionsTests: XCTestCase {
    private func step(_ host: String, _ run: String, dir: String = "") -> Mason_V1_OwnerStep {
        .with { $0.host = host; $0.run = run; $0.dir = dir; $0.why = "why"; $0.expect = "ok" }
    }

    private func card(version: UInt32 = 0, steps: [Mason_V1_OwnerStep]? = nil) -> Mason_V1_DecisionCard {
        .with {
            $0.ask = "Fix the relay?"
            $0.hash = "h1"
            $0.options = [
                .with {
                    $0.label = "Restart it"
                    $0.stepsVersion = version
                    $0.steps = steps ?? [step("marmot", "unlock"), step("coordinator", "mason node doctor marmot"), step("marmot", "kick")]
                },
                .with { $0.label = "Leave it" },
            ]
        }
    }

    func testOnlyAnOptionWithStepsOpensTheDialog() {
        let c = card()
        XCTAssertTrue(OwnerStepsRules.opensDialog(c.options[0]))
        XCTAssertFalse(OwnerStepsRules.opensDialog(c.options[1]))
        XCTAssertNotNil(InstructionsState(task: 3, card: c, option: 0))
        XCTAssertNil(InstructionsState(task: 3, card: c, option: 1))
        XCTAssertNil(InstructionsState(task: 3, card: c, option: 5))
        let m = MonitorModel()
        XCTAssertFalse(m.openInstructions(task: 3, card: c, option: 1))
        XCTAssertNil(m.instructions)
        XCTAssertTrue(m.openInstructions(task: 3, card: c, option: 0))
        XCTAssertEqual(m.instructions?.steps.count, 3)
    }

    func testTheStepsChatOpensOnTheCardsOneBasedOption() {
        var c = card()
        c.options[1].steps = [step("marmot", "kick")]
        c.options[1].stepsVersion = 1
        for (index, path) in [(0, "/cards/3/1/steps-session"), (1, "/cards/3/2/steps-session")] {
            let m = MonitorModel()
            var paths: [String] = []
            m.sender = { paths.append($0.raw.path) }
            XCTAssertTrue(m.openInstructions(task: 3, card: c, option: index))
            m.writeToStepsChat("this step is wrong")
            XCTAssertEqual(paths, [path])
        }
    }

    func testTheMarkerNamesTheHostsOnce() {
        let c = card()
        XCTAssertEqual(OwnerStepsRules.hosts(c.options[0]), ["marmot", "coordinator"])
        XCTAssertEqual(OwnerStepsRules.marker(c.options[0]), "needs you on marmot and the coordinator")
        XCTAssertEqual(OwnerStepsRules.marker(card(steps: [step("marmot", "x")]).options[0]), "needs you on marmot")
        XCTAssertEqual(OwnerStepsRules.marker(card(steps: [step("any", "x")]).options[0]), "needs you on any machine")
        XCTAssertNil(OwnerStepsRules.marker(c.options[1]))
        XCTAssertEqual(OwnerStepsRules.hint(c.options[0]), "Open instructions: 3 steps on marmot and the coordinator ›")
        XCTAssertEqual(OwnerStepsRules.hint(card(steps: [step("marmot", "x")]).options[0]), "Open instructions: 1 step on marmot ›")
        XCTAssertNil(OwnerStepsRules.hint(c.options[1]))
        XCTAssertNil(OwnerStepsRules.preview(c.options[1]))
        XCTAssertEqual(OwnerStepsRules.preview(card(steps: [step("marmot", "echo hi")]).options[0]), "echo hi")
        let long = String(repeating: "a", count: 100)
        XCTAssertEqual(OwnerStepsRules.preview(card(steps: [step("marmot", long)]).options[0], max: 10), String(repeating: "a", count: 9) + "…")
    }

    func testDoneIsEnabledOnceEveryStepIsTickedSkippedOrChanged() {
        var s = InstructionsState(task: 3, card: card(), option: 0)!
        XCTAssertFalse(s.canSend)
        s.set(0, .done)
        s.set(1, .skipped)
        XCTAssertFalse(s.canSend)
        XCTAssertEqual(s.remaining, 1)
        s.set(2, .changed)
        XCTAssertTrue(s.canSend)
        // Ticking the same state again clears it.
        s.set(2, .changed)
        XCTAssertFalse(s.canSend)
        s.set(2, .done)
        XCTAssertTrue(s.canSend)
        // Another state replaces the one there was.
        s.set(0, .skipped)
        XCTAssertEqual(s.progress[0].status, .skipped)
    }

    func testSendIsEnabledByTextOrBySettledSteps() {
        var s = InstructionsState(task: 3, card: card(), option: 0)!
        XCTAssertFalse(s.canSend)
        s.draft = "  \n "
        XCTAssertFalse(s.canSend)
        s.draft = "du said 12"
        XCTAssertTrue(s.canSend)
        XCTAssertEqual(s.remaining, 3)
    }

    func testTheAnswerCarriesTheBoxTextAndPendingSteps() throws {
        var s = InstructionsState(task: 3, card: card(version: 2), option: 0)!
        s.set(0, .done)
        let paste = (1...20).map { "line \($0)" }.joined(separator: "\n")
        s.draft = paste
        let a = s.answer()
        XCTAssertEqual(a.context, paste)
        XCTAssertEqual(a.context.split(separator: "\n").count, 20)
        let run = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(a.stepsRun.utf8)) as? [String: Any])
        let steps = try XCTUnwrap(run["steps"] as? [[String: Any]])
        XCTAssertEqual(steps.map { $0["status"] as? String }, ["done", "pending", "pending"])
    }

    func testTheDraftIsKeptWithTheTicksWhenTheDialogCloses() {
        let m = MonitorModel()
        let c = card()
        m.openInstructions(task: 3, card: c, option: 0)
        m.mutateInstructions { $0.draft = "half a paste" }
        m.closeInstructions()
        m.openInstructions(task: 3, card: c, option: 0)
        XCTAssertEqual(m.instructions?.draft, "half a paste")
    }

    func testTheAnswerBoxHeightIsCappedAndThenScrolls() {
        XCTAssertEqual(AnswerBoxLayout.height(lines: 1), AnswerBoxLayout.minHeight)
        XCTAssertEqual(AnswerBoxLayout.height(lines: 4), AnswerBoxLayout.minHeight)
        XCTAssertGreaterThan(AnswerBoxLayout.height(lines: 8), AnswerBoxLayout.minHeight)
        XCTAssertEqual(AnswerBoxLayout.height(lines: 200), AnswerBoxLayout.maxHeight)
        XCTAssertFalse(AnswerBoxLayout.scrolls(lines: AnswerBoxLayout.maxLines))
        XCTAssertTrue(AnswerBoxLayout.scrolls(lines: 20))
    }

    func testARevisionReplacesTheListAndTicksStayForUnchangedCommands() {
        var s = InstructionsState(task: 3, card: card(), option: 0)!
        s.set(0, .done)
        s.set(1, .skipped)
        s.setNote(1, "was up")
        XCTAssertFalse(s.revised)
        let revised = [step("marmot", "unlock -db"), step("coordinator", "mason node doctor marmot"), step("marmot", "kick")]
        XCTAssertTrue(s.update(version: 1, steps: revised))
        XCTAssertTrue(s.revised)
        XCTAssertEqual(s.previous?.version, 0)
        XCTAssertEqual(s.previous?.steps.count, 3)
        XCTAssertEqual(s.progress.map(\.status), [.pending, .skipped, .pending])
        XCTAssertEqual(s.progress[1].note, "was up")
        // The same or an older version changes nothing.
        XCTAssertFalse(s.update(version: 1, steps: [step("any", "other")]))
        XCTAssertEqual(s.steps.count, 3)
        // A revision that moves a step keeps its tick with it.
        XCTAssertTrue(s.update(version: 2, steps: [revised[2], revised[1], revised[0]]))
        XCTAssertEqual(s.progress.map(\.status), [.pending, .skipped, .pending])
    }

    func testTheOpenDialogFollowsTheCardAndCloseKeepsTheTicks() {
        let m = MonitorModel()
        XCTAssertTrue(m.openInstructions(task: 3, card: card(), option: 0))
        m.mutateInstructions { $0.set(0, .done) }
        m.followInstructions(card: card(version: 1, steps: [step("marmot", "unlock"), step("any", "new")]))
        XCTAssertEqual(m.instructions?.version, 1)
        XCTAssertEqual(m.instructions?.progress.map(\.status), [.done, .pending])
        m.closeInstructions()
        XCTAssertNil(m.instructions)
        // Opened again on the same card hash: the ticks and the revision are still there.
        XCTAssertTrue(m.openInstructions(task: 3, card: card(version: 1, steps: [step("marmot", "unlock"), step("any", "new")]), option: 0))
        XCTAssertEqual(m.instructions?.progress.map(\.status), [.done, .pending])
        // Another card hash starts again.
        var other = card()
        other.hash = "h2"
        m.closeInstructions()
        XCTAssertTrue(m.openInstructions(task: 3, card: other, option: 0))
        XCTAssertEqual(m.instructions?.progress.map(\.status), [.pending, .pending, .pending])
    }

    func testTheStepsRunSentCarriesTheVersionAndEachStep() throws {
        var s = InstructionsState(task: 3, card: card(version: 2), option: 0)!
        s.set(0, .done)
        s.set(1, .changed)
        s.setNote(1, "  used sudo ")
        s.set(2, .skipped)
        s.session = 41
        let a = s.answer(context: " ctx ")
        XCTAssertEqual(a.task, 3)
        XCTAssertEqual(a.answer, "1")
        XCTAssertEqual(a.cardHash, "h1")
        XCTAssertEqual(a.context, "ctx")
        let run = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(a.stepsRun.utf8)) as? [String: Any])
        XCTAssertEqual(run["version"] as? Int, 2)
        XCTAssertEqual(run["session"] as? Int, 41)
        let steps = try XCTUnwrap(run["steps"] as? [[String: Any]])
        XCTAssertEqual(steps.map { $0["status"] as? String }, ["done", "changed", "skipped"])
        XCTAssertNil(steps[0]["note"])
        XCTAssertEqual(steps[1]["note"] as? String, "used sudo")
        // Without the steps it is the plain option answer.
        XCTAssertEqual(s.answer(withSteps: false).stepsRun, "")
        // No session: the key is left out.
        s.session = nil
        XCTAssertFalse(s.stepsRunJSON().contains("session"))
    }

    func testCopyAsOneLineQuotesTheDirectory() {
        XCTAssertEqual(OwnerStepsRules.oneLine(step("marmot", "make test")), "make test")
        XCTAssertEqual(OwnerStepsRules.oneLine(step("marmot", "make test", dir: "/srv/mason")), "cd /srv/mason && make test")
        XCTAssertEqual(OwnerStepsRules.oneLine(step("marmot", "ls", dir: "/Users/me/my dir's")), "cd '/Users/me/my dir'\\''s' && ls")
    }

    func testAStepByHandIsTextItsPreviewIsWhyAndItsChatIsProminent() {
        var hand = step("any", "")
        hand.why = "Install a JDK 21"
        let c = card(steps: [hand])
        XCTAssertTrue(OwnerStepsRules.byHand(hand))
        XCTAssertFalse(OwnerStepsRules.byHand(step("any", "ls")))
        XCTAssertEqual(OwnerStepsRules.preview(c.options[0]), "Install a JDK 21")
        XCTAssertEqual(OwnerStepsRules.oneLine(hand), "Install a JDK 21")
        XCTAssertTrue(OwnerStepsRules.chatIsProminent(c.options[0].steps))
        XCTAssertFalse(OwnerStepsRules.chatIsProminent(card().options[0].steps))
        XCTAssertEqual(OwnerStepsRules.chatMessage(0, hand), "Help me with step 1: Install a JDK 21")
        XCTAssertTrue(OwnerStepsRules.chatAboutStep.contains("agent about this step"))
        // Another step by hand does not take the first one's tick.
        var s = InstructionsState(task: 3, card: c, option: 0)!
        s.set(0, .done)
        XCTAssertTrue(s.canSend)
        var other = hand
        other.why = "Install the signing key"
        XCTAssertTrue(s.update(version: 1, steps: [other, hand]))
        XCTAssertEqual(s.progress.map(\.status), [.pending, .done])
    }

    // MARK: owner work badge (#2512)

    private func ownerCard() -> Mason_V1_DecisionCard {
        .with {
            $0.ask = "Who does the labelling?"
            $0.hash = "h2"
            $0.options = [
                .with { $0.label = "Open an owner session"; $0.who = "owner" },
                .with { $0.label = "Retry"; $0.who = "mason" },
                .with { $0.label = "Fix it, then go on"; $0.who = "both" },
            ]
        }
    }

    func testAnOwnerOptionWithoutStepsOpensTheDialogAndAMasonOptionDoesNot() {
        let c = ownerCard()
        XCTAssertTrue(OwnerStepsRules.opensDialog(c.options[0]))
        XCTAssertFalse(OwnerStepsRules.opensDialog(c.options[1]))
        XCTAssertTrue(OwnerStepsRules.opensDialog(c.options[2]))
        // An older daemon sends no `who`: not owner work.
        XCTAssertFalse(OwnerStepsRules.opensDialog(.with { $0.label = "x" }))
    }

    func testBadgePrefaceAndContinuesComeOutOfPureHelpers() {
        let c = ownerCard()
        XCTAssertEqual(OwnerStepsRules.youDoThisBadge(c.options[0]), "YOU DO THIS")
        XCTAssertNil(OwnerStepsRules.youDoThisBadge(c.options[1]))
        XCTAssertEqual(OwnerStepsRules.youDoThisBadge(c.options[2]), "YOU DO THIS")
        XCTAssertEqual(OwnerStepsRules.cardPreface(c),
            "Options marked YOU DO THIS are work you do yourself. Picking one opens instructions and a chat for help; MASON waits until you press Done.")
        XCTAssertNil(OwnerStepsRules.cardPreface(card()))
        XCTAssertNil(OwnerStepsRules.continuesLine(c.options[2], action: nil))
        XCTAssertNil(OwnerStepsRules.continuesLine(c.options[0], action: "retries"))
        XCTAssertEqual(OwnerStepsRules.continuesLine(c.options[2], action: "retries from explore"),
                       "then MASON continues: retries from explore")
        XCTAssertEqual(OwnerStepsRules.waitingLine("Fix it"), "waiting on you: Fix it")
    }

    func testOpeningAnOwnerOptionSendsNothingAndDoneSendsThePlainAnswer() {
        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        let c = ownerCard()
        XCTAssertTrue(m.openInstructions(task: 4, card: c, option: 0))
        XCTAssertTrue(sent.isEmpty)
        XCTAssertEqual(m.instructions?.canSend, true)
        m.sendInstructionsAnswer()
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(sent[0].answer.answer, "1")
        XCTAssertEqual(sent[0].answer.stepsRun, "")
    }

    func testWaitingOnOwnerFollowsTheOpenedDialogAndTheCardHash() {
        let m = MonitorModel()
        m.sender = { _ in }
        let c = ownerCard()
        m.home = .with { $0.attention = [.with { $0.task.id = 4; $0.card = c }] }
        XCTAssertNil(m.waitingOnOwner(task: 4))
        m.openInstructions(task: 4, card: c, option: 0)
        XCTAssertEqual(m.waitingOnOwner(task: 4), "Open an owner session")
        m.closeInstructions()
        XCTAssertEqual(m.waitingOnOwner(task: 4), "Open an owner session")
        XCTAssertNil(m.waitingOnOwner(task: 5))
        // The card changed: the old wait is over.
        var next = c
        next.hash = "h3"
        m.home = .with { $0.attention = [.with { $0.task.id = 4; $0.card = next }] }
        XCTAssertNil(m.waitingOnOwner(task: 4))
        // A successful answer clears it.
        m.home = .with { $0.attention = [.with { $0.task.id = 4; $0.card = c }] }
        m.openInstructions(task: 4, card: c, option: 0)
        m.handleInstructions(result: .with { $0.id = "answer-steps:4"; $0.ok = true })
        XCTAssertNil(m.waitingOnOwner(task: 4))
    }
}
