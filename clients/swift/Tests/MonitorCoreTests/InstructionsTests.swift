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
}
