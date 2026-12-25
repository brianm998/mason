// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import MasonProtocol
import XCTest

@testable import MonitorCore

/// s2105: the release build page's rules, against the golden views in schemas/golden/releases.
@MainActor
final class ReleaseBuildTests: XCTestCase {
    static func view(_ name: String) throws -> Mason_V1_ReleaseView {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../schemas/golden/releases/\(name).json").standardized
        let all = try JSONSerialization.jsonObject(with: Data(contentsOf: root)) as! [String: Any]
        let v = try Mason_V1_View(jsonUTF8Data: JSONSerialization.data(withJSONObject: all["release"]!))
        guard case .release(let r)? = v.body else { throw NSError(domain: "golden", code: 1) }
        return r
    }

    func testPageUrlRoundTrip() {
        XCTAssertEqual(Page.release(7).url.absoluteString, "mason://release/7")
        XCTAssertEqual(Page.from(url: Page.release(7).url), .release(7))
        XCTAssertNil(Page.from(url: URL(string: "mason://release/x")!))
        XCTAssertNil(Page.from(url: URL(string: "mason://release")!))
    }

    func testButtonsDependOnlyOnOutcomeAndVisibility() throws {
        XCTAssertEqual(ReleaseBuild.buttons(try Self.view("running")), [])
        XCTAssertEqual(ReleaseBuild.buttons(try Self.view("ready-draft")), [])
        XCTAssertEqual(ReleaseBuild.buttons(try Self.view("public-superseded")), [])
        XCTAssertEqual(ReleaseBuild.buttons(try Self.view("failed-before-upload")), [.retry])
        XCTAssertEqual(ReleaseBuild.buttons(try Self.view("failed-after-upload")), [.rerunFailedJobs, .watch, .clearFailed])
        XCTAssertEqual(ReleaseBuild.buttons(outcome: "failed-after-upload", visibility: "discarded"), [.watch])
        XCTAssertEqual(ReleaseBuild.buttons(outcome: "unconfirmed", visibility: "draft"), [.watch])
        XCTAssertEqual(ReleaseBuild.buttons(outcome: "cancelled", visibility: "failed"), [])
        XCTAssertFalse(ReleaseBuild.Action.allCases.contains { $0.label.contains("Publish") })
    }

    func testFailureBoxCarriesTheDaemonsNextAction() throws {
        let v = try Self.view("failed-after-upload")
        let f = try XCTUnwrap(ReleaseBuild.failure(v))
        XCTAssertEqual(f.step, "build")
        XCTAssertEqual(f.nextAction, v.errors.nextAction)
        XCTAssertNil(ReleaseBuild.failure(try Self.view("running")))
        var long = v
        long.logTail = (0..<100).map { "line \($0)" }
        XCTAssertEqual(ReleaseBuild.lastLines(long).count, 40)
        XCTAssertEqual(ReleaseBuild.lastLines(long).last, "line 99")
    }

    func testStepLineSaysTypicalOnlyWhenKnown() throws {
        var s = Mason_V1_ReleaseStepView()
        s.name = "build"; s.state = "started"; s.elapsedMs = 5000
        XCTAssertEqual(ReleaseBuild.stepLine(s), "build: started, 5.0s")
        s.typicalMs = 9000
        XCTAssertEqual(ReleaseBuild.stepLine(s), "build: started, 5.0s of typical 9.0s")
        XCTAssertEqual(ReleaseBuild.duration(ms: 185_000), "3m 05s")
    }

    func testDraftLinkOnlyWhenSet() throws {
        XCTAssertNil(ReleaseBuild.draftLink(try Self.view("running")))
        XCTAssertNotNil(ReleaseBuild.draftLink(try Self.view("ready-draft")))
        XCTAssertEqual(ReleaseBuild.draftLabel, "Open on GitHub to publish")
    }

    func testHistoryMarksThePublicBuild() throws {
        let g = ReleaseBuild.history(try Self.view("public-superseded"))
        XCTAssertEqual(g.map(\.version), ["1.1.0", "1.0.0"])
        XCTAssertEqual(g[0].builds.map(\.text), ["b4 (public)", "b3", "b2"])
        XCTAssertEqual(g[0].builds.map(\.isPublic), [true, false, false])
    }

    func testCommandsAndCleanupBodies() throws {
        let v = try Self.view("failed-after-upload")
        let c = ReleaseBuild.command(.rerunFailedJobs, v)
        guard case .release(let r)? = c.body else { return XCTFail("not a release command") }
        XCTAssertEqual(r.action, "retry"); XCTAssertEqual(r.id, "2")
        let refused = Mason_V1_CommandResult.with { $0.id = "act:release_retry:release/app/scratch/retry/2:7"; $0.error = "GitHub refused the rerun: rate limited" }
        XCTAssertEqual(ReleaseBuild.retryReply(refused)?.build, 2)
        XCTAssertEqual(ReleaseBuild.retryReply(refused)?.text, "GitHub refused the rerun: rate limited")
        let done = Mason_V1_CommandResult.with { $0.id = refused.id; $0.ok = true; $0.json = #"{"note":"a new build, build 3"}"# }
        XCTAssertEqual(ReleaseBuild.retryReply(done)?.text, "a new build, build 3")
        XCTAssertNil(ReleaseBuild.retryReply(.with { $0.id = "release-start" }))
        XCTAssertEqual(ReleaseBuild.command(.clearFailed, v).release.action, "clear-failed")
        XCTAssertEqual(ReleaseBuild.notesEdit(v, text: "hi").release.answer, "hi")
        XCTAssertEqual(ReleaseBuild.notesRegenerate(v, force: true).release.planAction, "force")
        XCTAssertEqual(ReleaseBuild.notesRegenerate(v, force: false).release.planAction, "")
        XCTAssertEqual(ReleaseBuild.cleanupBody(project: "app", train: "scratch", confirm: false), #"{"project":"app","train":"scratch"}"#)
        XCTAssertEqual(ReleaseBuild.cleanupBody(project: "app", train: "scratch", confirm: true), #"{"confirm":true,"project":"app","train":"scratch"}"#)
        let list = ReleaseBuild.cleanupDrafts(json: #"{"would_delete":[{"train":"scratch","build":3,"tag":"v1.1.0-3"}]}"#)
        XCTAssertEqual(list, ["b3 v1.1.0-3"])
    }

    func testViewForAnotherBuildIsDropped() throws {
        let m = MonitorModel()
        m.go(.release(2))
        var other = try Self.view("failed-after-upload"); other.id = 9
        var v = Mason_V1_View(); v.release = other
        m.apply(v)
        XCTAssertNil(m.releaseBuild)
        v.release = try Self.view("failed-after-upload")
        m.apply(v)
        XCTAssertEqual(m.releaseBuild?.id, 2)
    }

    // MARK: downloads (D7), against schemas/golden/downloads/build-assets.json

    static func downloadsView() throws -> Mason_V1_ReleaseView {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../schemas/golden/downloads/build-assets.json").standardized
        let all = try JSONSerialization.jsonObject(with: Data(contentsOf: root)) as! [String: Any]
        let v = try Mason_V1_View(jsonUTF8Data: JSONSerialization.data(withJSONObject: all["release"]!))
        guard case .release(let r)? = v.body else { throw NSError(domain: "golden", code: 1) }
        return r
    }

    func testBuildDownloadsReadFromTheGolden() throws {
        var v = try Self.downloadsView()
        XCTAssertEqual(ReleaseBuild.downloadsState(v), .notPublic)
        XCTAssertEqual(ReleaseBuild.downloadsLine(v.downloads), "146 downloads")
        XCTAssertEqual(v.downloads.assets.map(ReleaseBuild.assetLine), ["app.exe · windows · 40", "app.pkg · macos · 106"])
        XCTAssertEqual(ReleaseBuild.downloadBars(v.downloads).map(\.start), ["Day", "Week", "Month"])
        XCTAssertEqual(ReleaseBuild.downloadBars(v.downloads).map(\.total), [0, 1, 1])
        XCTAssertEqual(ReleaseBuild.downloadBars(v.downloads)[1].tip, "Week: 6 downloads")
        v.visibility = "public"
        XCTAssertEqual(ReleaseBuild.downloadsState(v), .shown(greyed: false))
        v.visibility = "superseded"
        XCTAssertEqual(ReleaseBuild.downloadsState(v), .shown(greyed: true))
        v.visibility = "discarded"
        XCTAssertEqual(ReleaseBuild.downloadsState(v), .shown(greyed: true))
    }

    func testDownloadsStateHidesWhatHasNoCounts() {
        XCTAssertEqual(ReleaseBuild.downloadsState(visibility: "failed", hasDownloads: true), .hidden)
        XCTAssertEqual(ReleaseBuild.downloadsState(visibility: "public", hasDownloads: false), .hidden)
        XCTAssertEqual(ReleaseBuild.downloadsState(visibility: "draft", hasDownloads: false), .hidden)
        var d = Mason_V1_BuildDownloads()
        XCTAssertEqual(ReleaseBuild.downloadsLine(d), "no downloads yet")
        d.total = 1
        XCTAssertEqual(ReleaseBuild.downloadsLine(d), "1 download")
        XCTAssertEqual(ReleaseBuild.downloadBars(d).map(\.total), [0, 0, 0])
    }
}
