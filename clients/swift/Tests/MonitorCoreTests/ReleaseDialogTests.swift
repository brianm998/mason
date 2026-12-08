// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import XCTest

@testable import MonitorCore

/// #1701: the Release now dialog and the release-plan picker, as pure rules and through the model.
@MainActor
final class ReleaseDialogTests: XCTestCase {
    private var sent: [Mason_V1_Command] = []

    private func model(sinceBuild: UInt32 = 2, owner: Bool = true) -> MonitorModel {
        let m = MonitorModel()
        m.isOwner = owner
        m.project = "app"
        m.sender = { [unowned self] c in self.sent.append(c) }
        return m
    }

    private func train(sinceBuild: UInt32 = 2) -> Mason_V1_TrainReleases {
        .with {
            $0.name = "app"
            $0.setup = .setupConfigured
            $0.next = .with { $0.defaultVersion = "3.0.4"; $0.build = 9 }
            $0.counts = .with { $0.sinceBuild = sinceBuild; $0.sincePublic = 3; $0.inFlight = 2; $0.waiting = 1 }
        }
    }

    private func result(_ id: String, ok: Bool = true, json: String = "", error: String = "") -> Mason_V1_CommandResult {
        .with { $0.id = id; $0.ok = ok; $0.json = json; $0.error = error }
    }

    func testFieldStartsAtDefaultAndBuildIsShown() {
        let m = model()
        m.openReleaseDialog(train: train())
        XCTAssertEqual(m.releaseDialog?.version, "3.0.4")
        XCTAssertEqual(m.releaseDialog?.build, 9)
    }

    func testRefusalIsTheDaemonsMessageAndStaleAnswersAreDropped() {
        let m = model()
        m.openReleaseDialog(train: train())
        m.setReleaseVersion("3.0.2")
        let refused = #"{"check":{"version":"3.0.2","ok":false,"rule":"above-last-public","message":"3.0.2 is not above 3.0.3."}}"#
        m.handle(result: result("release-check:3.0.1", json: refused))
        XCTAssertNil(ReleaseDialog.refusalLine(m.releaseDialog!))
        m.handle(result: result("release-check:3.0.2", json: refused))
        XCTAssertEqual(ReleaseDialog.refusalLine(m.releaseDialog!), "3.0.2 is not above 3.0.3.")
        XCTAssertFalse(ReleaseDialog.canBuild(m.releaseDialog!, canAct: true))
        m.setReleaseVersion("3.0.5")
        XCTAssertNil(ReleaseDialog.refusalLine(m.releaseDialog!))
    }

    func testBuildSendsTheTypedVersionAndAnEmptyBuildAsksFirst() {
        let m = model()
        m.openReleaseDialog(train: train(sinceBuild: 0))
        m.setReleaseVersion("3.1.0")
        sent.removeAll()
        m.buildRelease()
        XCTAssertTrue(sent.isEmpty)
        XCTAssertEqual(m.releaseDialog?.confirmEmpty, true)
        m.buildRelease()
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(sent[0].release.action, "start")
        XCTAssertEqual(sent[0].release.version, "3.1.0")
        XCTAssertTrue(sent[0].release.allowEmpty)
        XCTAssertFalse(sent[0].release.dryRun)
    }

    func testBuildWithLandedWorkSendsAtOnce() {
        let m = model()
        m.openReleaseDialog(train: train())
        sent.removeAll()
        m.buildRelease()
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(sent[0].release.version, "3.0.4")
        XCTAssertFalse(sent[0].release.allowEmpty)
    }

    func testDryRunSendsTheFlagAndShowsTheReport() {
        let m = model()
        m.openReleaseDialog(train: train())
        sent.removeAll()
        m.dryRunRelease()
        XCTAssertEqual(sent.count, 1)
        XCTAssertTrue(sent[0].release.dryRun)
        let json = #"{"dry_run":true,"train":"app","version":"3.0.4","build":9,"tag":"v3.0.4-b9","gates":[{"gate":"ci","ok":true}],"missing":["profile"],"note":"Nothing was started."}"#
        m.handle(result: result(ReleaseDialog.dryRunId, json: json))
        let r = m.releaseDialog?.report ?? ""
        XCTAssertTrue(r.contains("v3.0.4-b9") && r.contains("build 9") && r.contains("missing: profile") && r.contains("Dry run"), r)
        XCTAssertNotNil(m.releaseDialog)
    }

    func testViewerCannotSend() {
        let m = model(owner: false)
        m.openReleaseDialog(train: train())
        sent.removeAll()
        m.buildRelease()
        m.dryRunRelease()
        XCTAssertTrue(sent.isEmpty)
        XCTAssertNotNil(ReleaseDialog.disabledReason(canAct: false))
    }

    func testLinesAndSentence() {
        let m = model()
        m.openReleaseDialog(train: train())
        XCTAssertEqual(ReleaseDialog.missLine(m.releaseDialog!), "2 in-flight tasks will miss this build; 1 waiting on a person")
        XCTAssertEqual(ReleaseDialog.sentence(destinations: ["TestFlight"]),
                       "This makes a private build: TestFlight and a draft on GitHub. Making it public stays with you, on GitHub.")
    }

    func testPlanFromThreeTasks() {
        let m = model()
        m.openReleasePlan(train: "app")
        for t: UInt64 in [4, 5, 6] { m.toggleReleasePlanTask(t) }
        m.setReleasePlanAction("ask")
        sent.removeAll()
        m.createReleasePlan()
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(sent[0].release.action, "plan-create")
        XCTAssertEqual(sent[0].release.tasks, [4, 5, 6])
        XCTAssertEqual(sent[0].release.planAction, "ask")
        XCTAssertEqual(ReleasePlans.completionSentence("ask"), "When these land, you are asked whether to build.")
        XCTAssertEqual(ReleasePlans.completionSentence("start"), "When these land, a private build starts by itself.")
    }
}
