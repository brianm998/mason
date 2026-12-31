// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
@testable import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s2082: the Releases page and sidebar block drawn offscreen (ImageRenderer; nothing is put on
/// screen). The pure rules are in MonitorCoreTests/ReleasesTests; this checks the views draw.
@MainActor
final class ReleasesPageTests: XCTestCase {
    private func releases(_ name: String, dir: String = "releases") throws -> Mason_V1_ReleasesView {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../../schemas/golden/\(dir)/\(name).json").standardized
        let all = try JSONSerialization.jsonObject(with: Data(contentsOf: root)) as! [String: Any]
        let inner = (all["releases"] as! [String: Any])["releases"]!
        return try Mason_V1_ReleasesView(jsonUTF8Data: JSONSerialization.data(withJSONObject: inner))
    }

    private func model(_ name: String, dir: String = "releases") throws -> MonitorModel {
        let m = MonitorModel()
        m.project = "app"
        m.releases = try releases(name, dir: dir)
        return m
    }

    private func draws<V: View>(_ v: V) -> Bool {
        let r = ImageRenderer(content: v.environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 600, height: 700))
        r.scale = 1
        return r.cgImage != nil
    }

    func testPageAndCardDraw() throws {
        XCTAssertTrue(draws(ReleasesPage(model: try model("idle-train"))))
        XCTAssertTrue(draws(ReleasesPage(model: try model("running"), readOnly: true)))
        XCTAssertTrue(draws(ReleasesPage(model: try model("unconfigured"))))
    }

    func testAllProjectsPageDrawsWithTheNotSetUpCard() throws {
        let m = MonitorModel()
        m.releases = .with {
            $0.projects = [try! releases("idle-train"), try! releases("unconfigured")]
        }
        XCTAssertTrue(draws(ReleasesPage(model: m)))
        XCTAssertTrue(draws(ReleasesPage(model: m, readOnly: true)))
    }

    func testSidebarRowIdAndEntries() throws {
        let m = try model("idle-train")
        let ids = m.sidebarEntries.compactMap { e -> String? in
            if case .releasesRow(let p, _, _) = e { return Releases.sidebarId(p) } else { return nil }
        }
        XCTAssertEqual(ids, ["sidebar:releases:app"])
        XCTAssertTrue(draws(SidebarPane(model: m, width: 300)))
    }

    func testPageIdsAreStable() throws {
        let t = try releases("idle-train").trains[0]
        XCTAssertEqual(Releases.gearId("app"), "releases-gear:app")
        XCTAssertEqual(Releases.countsId("in-flight", "app"), "releases:counts:in-flight:app")
        XCTAssertEqual(Releases.sidebarId("app"), "sidebar:releases:app")
        XCTAssertEqual(t.drafts.count, 2)
    }

    /// #3758, the shape of djukebox build 16. `MASON_SHOT_DIR` keeps the offscreen pictures.
    func testFailedBuildIsNamedWithWhatShippedAndOpens() throws {
        var t = try releases("idle-train").trains[0]
        t.drafts = .init()
        t.failure = .with {
            $0.build = .with { $0.id = 7; $0.version = "0.1.0"; $0.build = 16 }
            $0.outcome = "failed-after-upload"
            $0.line = "djukebox 0.1.0 build 16 failed after upload: iOS app never got a runner"
            $0.uploaded = ["Mac App Store"]
            $0.notUploaded = ["iOS app", ".dmg", "Server"]
        }
        XCTAssertEqual(Releases.shippedText(t.failure), "Uploaded: Mac App Store. Not uploaded: iOS app, .dmg, Server.")
        XCTAssertNil(Releases.draftsText(t))
        XCTAssertEqual(Releases.statusDot(t), .failed)
        t.phase = "running"
        XCTAssertEqual(Releases.statusDot(t), .failed)
        t.failure.outcome = "unconfirmed"
        XCTAssertEqual(Releases.statusDot(t), .unconfirmed)
        t.failure.uploaded = []
        t.failure.notUploaded = []
        XCTAssertEqual(Releases.shippedText(t.failure), "What was uploaded is not known.")
        t.failure.outcome = "failed-before-upload"
        XCTAssertEqual(Releases.shippedText(t.failure), "Nothing was uploaded.")

        let m = try model("failed-after-upload")
        for (name, readOnly) in [("mac", false), ("phone", true)] {
            let page = ReleasesCard(model: m, project: "app", train: m.releases!.trains[0], readOnly: readOnly)
            let r = ImageRenderer(content: page.padding().background(Color.white)
                .environment(\.theme, Theme(dark: false, scale: 1)).frame(width: 420))
            r.scale = 2
            let image = try XCTUnwrap(r.cgImage)
            if let dir = ProcessInfo.processInfo.environment["MASON_SHOT_DIR"] {
                let png = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:])
                try png?.write(to: URL(fileURLWithPath: dir).appendingPathComponent("releases-\(name).png"))
            }
        }
    }

    /// D5: the build-assets golden has tracked history (3 days: "tracking since" shows); idle-train has
    /// no downloads, so no line is drawn. Offscreen draws only: ids are checked by the rules.
    func testDownloadsLineAndSparklineDraw() throws {
        let t = try releases("build-assets", dir: "downloads").trains[0]
        XCTAssertEqual(ReleaseDownloads.line(t), "151 downloads · 11 last 7 days · 11 last 30 days")
        XCTAssertEqual(ReleaseDownloads.trackingLine(t.downloads, timeZone: TimeZone(identifier: "UTC")!),
                       "tracking since 2026-11-30")
        XCTAssertEqual(ReleaseDownloads.lineId("app"), "releases:downloads:app")
        XCTAssertEqual(ReleaseDownloads.sparkId("app"), "releases:downloads-spark:app")
        XCTAssertEqual(ReleaseDownloads.trackingId("app"), "releases:downloads-tracking:app")
        XCTAssertTrue(draws(ReleasesPage(model: try model("build-assets", dir: "downloads"))))
        XCTAssertTrue(draws(ReleasesPage(model: try model("build-assets", dir: "downloads"), readOnly: true)))
        XCTAssertNil(ReleaseDownloads.line(try releases("idle-train").trains[0]))
        XCTAssertTrue(draws(ReleasesPage(model: try model("idle-train"))))
    }

    /// Task 4299: the Tonight card's rows, the owner-only buttons and a long reason at a narrow width.
    func testTonightCardListsTheNightAndOnlyTheOwnerAsks() throws {
        let reason = String(repeating: "It waits for a ticket about to land, until 04:00 at the latest. ", count: 6)
        let night = Mason_V1_ReleaseNight.with {
            $0.mode = "watch"
            $0.heading = "Plan for the coming night: the window opens at 23:00"
            $0.note = "The scheduler only watches: nothing is really started."
            $0.rows = [
                .with { $0.position = 1; $0.project = "star"; $0.train = "app"; $0.name = "star"; $0.tickets = 3
                    $0.state = "waiting"; $0.reason = reason; $0.controls = true },
                .with { $0.position = 2; $0.project = "mason"; $0.train = "mac"; $0.name = "mason"; $0.tickets = 1
                    $0.state = "skipped"; $0.reason = "The owner asked to skip it tonight."; $0.request = "skip"
                    $0.controls = true },
            ]
            $0.lastNight = ["star/app: build 4 ready"]
        }
        XCTAssertEqual(night.rows.map(Releases.nightRowText), ["1. star · 3 tickets · waiting", "2. mason · 1 ticket · skipped"])
        XCTAssertEqual(Releases.nightRowId(night.rows[0]), "releases-tonight:row:star/app")

        let m = MonitorModel()
        var sent: [Mason_V1_Command] = []
        m.sender = { sent.append($0) }
        m.isOwner = false
        m.askTonight("first", project: "star")
        XCTAssertTrue(sent.isEmpty, "a viewer asks nothing")
        m.isOwner = true
        m.askTonight("first", project: "star")
        XCTAssertEqual(sent.map(\.release.action), ["night-first"])
        XCTAssertEqual(sent.first?.release.projects, ["star"])
        m.handle(result: .with { $0.id = Releases.nightCommandId; $0.ok = false; $0.error = "only the owner can" })
        XCTAssertEqual(m.releaseNightAnswer, "only the owner can")
        XCTAssertEqual(Releases.nightAnswer(ok: true, json: #"{"notes":["a","b"]}"#, error: ""), "a\nb")

        // The largest text size at a narrow width: the card keeps its width, so nothing leaves it.
        for owner in [true, false] {
            m.isOwner = owner
            let card = TonightCard(model: m, night: night).background(Color.white)
                .environment(\.theme, Theme(dark: false, scale: MonitorModel.scaleRange.upperBound))
            // Offered 360 points and not forced to them: a child that will not wrap draws wider.
            let r = ImageRenderer(content: card)
            r.proposedSize = ProposedViewSize(width: 360, height: nil)
            r.scale = 1
            let image = try XCTUnwrap(r.cgImage)
            XCTAssertLessThanOrEqual(image.width, 360)
            if let dir = ProcessInfo.processInfo.environment["MASON_SHOT_DIR"] {
                let png = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:])
                try png?.write(to: URL(fileURLWithPath: dir).appendingPathComponent("releases-tonight-\(owner).png"))
            }
        }
        m.releases = .with { $0.night = night }
        XCTAssertTrue(draws(ReleasesPage(model: m)))
        XCTAssertTrue(draws(ReleasesPage(model: m, readOnly: true)))
    }
}
