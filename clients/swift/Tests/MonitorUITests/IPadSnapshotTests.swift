// SPDX-License-Identifier: GPL-3.0-or-later

import ImageIO
import AppKit
import MasonProtocol
@testable import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s447: the monitor renders offscreen at every iPad size, landscape and portrait, light and dark, and the top
/// bar fits those widths. No window, no XCUITest, no timing.
@MainActor
final class IPadSnapshotTests: XCTestCase {
    private func model() -> MonitorModel {
        let model = MonitorModel()
        model.connected = true
        var h = HeaderView()
        h.attention = 3
        h.selfProject = "mason"
        h.projects = ["mason", "a-project-with-a-long-name"]
        h.counts = [("needs_attention", true, 3), ("queued", false, 12), ("developing", false, 4), ("landed", false, 120)]
            .map { (s: String, w: Bool, n: UInt32) -> StateCount in
                var c = StateCount()
                c.state = s
                c.label = s
                c.wantsYou = w
                c.count = n
                return c
            }
        model.header = h
        return model
    }

    func testRendersAtBothSizesLightAndDark() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("ipad-s447-\(UUID().uuidString)")
        defer { try? FileManager.default.removeItem(at: dir) }
        let names = try IPadSnapshot.write(model(), page: "home", to: dir)
        XCTAssertEqual(names.count, 8)
        XCTAssertEqual(Set(names).count, 8)
        for size in IPadSnapshot.allSizes {
            for dark in [false, true] {
                let name = IPadSnapshot.fileName("home", size: size, dark: dark)
                XCTAssertTrue(names.contains(name), name)
                XCTAssertTrue(name.contains(IPadSnapshot.sizeName(size)))
                let data = try Data(contentsOf: dir.appendingPathComponent(name))
                let src = CGImageSourceCreateWithData(data as CFData, nil)
                let img = src.flatMap { CGImageSourceCreateImageAtIndex($0, 0, nil) }
                XCTAssertEqual(img?.width, Int(size.width * 2), name)
                XCTAssertEqual(img?.height, Int(size.height * 2), name)
            }
        }
    }

    func testTopBarFitsPortraitAndNarrowerWidthsAtTheirDefaultScale() {
        for width in [1024.0, 820.0] {
            let m = model()
            m.adoptDefaultTextScale(PlatformFeatures.defaultTextScale(iPad: true, width: width))
            let least = IPadSnapshot.topBarLeastWidth(m)
            XCTAssertLessThanOrEqual(least, CGFloat(width), "the top bar needs at least \(least) pt of \(width)")
        }
    }

    // MARK: the Project view (s4838)

    /// A red project with a problem, a green one and a paused one.
    static func projectsModel() -> MonitorModel {
        let m = MonitorModel()
        var w = Mason_V1_ServerMessage()
        w.welcome = .with { $0.protocol = 2; $0.owner = true }
        m.apply(w)
        m.connected = true
        m.header = .with {
            $0.selfProject = "mason"
            $0.projects = ["a-project-with-a-long-name", "green", "paused"]
            $0.projectPlacements = [.with {
                $0.project = "a-project-with-a-long-name"
                $0.placement = .with { $0.mode = "remote"; $0.source = "project"; $0.own = true; $0.settable = true }
            }]
        }
        var red = Mason_V1_ProjectCard()
        red.project = "a-project-with-a-long-name"
        red.active = true
        red.counts = ["stuck", "queued", "developing", "testing", "landing", "exploring", "review", "failed"].map { s in
            .with { $0.state = s; $0.count = 12345; $0.label = s }
        }
        red.health = .with {
            $0.level = "error"; $0.line = "The base is red"; $0.open = "mason://landing"
            $0.problems = [.with {
                $0.kind = "red_base"; $0.key = "k"; $0.open = "mason://landing"; $0.fixState = "ready"; $0.diagnosisID = 5
                $0.line = "The base branch has been red since the last landing batch of twelve tasks"
            }]
        }
        red.ci = .with { $0.state = "none"; $0.setup = .none }
        red.release = .with { $0.known = true; $0.configured = false }
        var green = Mason_V1_ProjectCard()
        green.project = "green"
        green.active = true
        green.health = .with { $0.level = "ok" }
        green.ci = .with {
            $0.state = "rerunning"; $0.sha = "0374173abcdef"; $0.sinceMs = 1
            $0.url = "https://github.com/o/r/actions/runs/7"
            $0.fullState = "red"; $0.fullLine = "Full CI: red a1ad6d7 2 h ago, 200 behind, another running"
            $0.fullURL = "https://github.com/o/r/actions/runs/8"
        }
        green.release = .with { $0.known = true; $0.configured = true; $0.latest = "app 1.2.3 build 45 is ready to download" }
        var paused = green
        paused.project = "paused"
        paused.active = false
        paused.paused = true
        m.projectCards = .with { $0.cards = [red, green, paused] }
        return m
    }

    /// iPadOS 's narrowest window (Slide Over, 1/3 Split View): the phone layout.
    static let narrowestWindow: CGFloat = 320
    /// Short, wide windows just wide enough for the pad layout: the sidebar stays, the page is narrow.
    private static let smallPadWindows = [CGSize(width: RootChoice.padMinimumWidth, height: 500)]
    private static let largestScale = MonitorModel.scaleRange.upperBound

    private func needed<V: View>(_ view: V, width: CGFloat, scale: Double, dark: Bool, features: PlatformFeatures) -> CGFloat {
        let host = NSHostingController(rootView: view
            .environment(\.theme, Theme(dark: dark, scale: scale))
            .environment(\.features, features)
            .environment(\.colorScheme, dark ? .dark : .light))
        return host.sizeThatFits(in: CGSize(width: width, height: 10_000)).width
    }

    /// The named frames of a view laid out in a hosting view that is never put in a window.
    static func frames<V: View>(_ view: V, width: CGFloat, scale: Double, features: PlatformFeatures) -> [String: CGRect] {
        var got: [String: CGRect] = [:]
        let host = NSHostingView(rootView: AnyView(
            view.environment(\.theme, Theme(dark: false, scale: scale)).environment(\.features, features)
                .frame(width: width, height: 6000)
                .onPreferenceChange(LayoutFrames.self) { got = $0 }))
        host.frame = CGRect(x: 0, y: 0, width: width, height: 6000)
        for _ in 0..<8 {
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date().addingTimeInterval(0.03))
        }
        return got
    }

    /// The page at `width`: each card as wide as expected, and nothing in any card past its edges.
    private func checkPage(_ m: MonitorModel, width: CGFloat, scale: Double, compact: Bool, features: PlatformFeatures, _ name: String) {
        let spacing = Theme(dark: false, scale: scale).spacingLarge
        let normal = CGFloat(LandingCards.initialWidth)
        let card = compact || width < normal + 2 * spacing ? width - 2 * spacing : normal
        let page = Self.frames(ProjectsPage(model: m, compact: compact), width: width, scale: scale, features: features)
        let cards = m.projectCards?.cards ?? []
        for (i, content) in m.projectCardContents.enumerated() {
            let what = "\(content.project) \(name)"
            XCTAssertEqual(page["card:\(content.project)"]?.width ?? 0, card, accuracy: 0.5, what)
            let view = ProjectCardView(model: m, content: content, card: cards[i])
            for dark in [false, true] {
                XCTAssertLessThanOrEqual(needed(view, width: card, scale: scale, dark: dark, features: features), card + 0.5, what)
            }
            for (key, f) in Self.frames(view, width: card, scale: scale, features: features) {
                XCTAssertGreaterThanOrEqual(f.minX, -0.5, "\(key) \(what)")
                XCTAssertLessThanOrEqual(f.maxX, card + 0.5, "\(key) \(what)")
            }
        }
    }

    func testProjectsPageFitsEveryIPadSize() {
        let m = Self.projectsModel()
        for size in IPadSnapshot.allSizes + Self.smallPadWindows {
            let width = Double(size.width)
            let usual = PlatformFeatures.defaultTextScale(iPad: true, width: width)
            for scale in [usual, Self.largestScale] {
                // Upright the sidebar lies over the page; turned, the page is what it leaves.
                let column = PadLayout.sidebarShownByDefault(width: width, height: Double(size.height))
                    ? PadLayout.sidebarColumn(desired: m.panelWidth(scale: scale), available: width, scale: scale) : 0
                checkPage(m, width: CGFloat(width - column), scale: scale, compact: false, features: .iPad,
                          "at \(IPadSnapshot.sizeName(size)) x\(scale)")
            }
        }
        let narrow = Self.narrowestWindow
        XCTAssertEqual(RootChoice.choose(idiom: .pad, width: Double(narrow)), .phone)
        for scale in [PlatformFeatures.defaultTextScale(iPad: true, width: Double(narrow)), Self.largestScale] {
            checkPage(m, width: narrow, scale: scale, compact: true, features: .phone, "in the narrowest window x\(scale)")
        }
    }

    func testTheSheetsFitTheNarrowestWindow() {
        let m = Self.projectsModel()
        let project = "a-project-with-a-long-name"
        m.openProblemSheet(project: project, key: "k", diagnosis: 5)
        m.diagnosisView = .with {
            $0.id = "5"
            $0.card = """
                {"ask":"Fix the red base?","why":"A test broke in the last landing batch.","evidence":["a log line"],
                 "links":["https://github.com/o/r/actions/runs/7"],"route_models":{"deep":"model-a, high","strong":"model-b, max"},
                 "options":[{"label":"Make the change","recommended":true,"action":{"action":"fix","route_hint":"deep",
                 "route_why":"a small change in one file","parts":[{"title":"Fix the test","plan":"Change it","files":["a/b.rs"]}]}}]}
                """
        }
        let rows = [ExpressRow(task: 1, key: "#1", title: "A task with a rather long title that must wrap", batch: 3,
                               outcome: "Lands now without the tests still running", canLand: true)]
        var express = ExpressDialog(project: project, rows: rows, runningBatch: 3, batchTasks: [1], pauseActive: true)
        // A button row too wide for the window stacks: macOS would truncate the titles, not widen.
        func chooseRow(_ width: CGFloat) -> [String: CGRect] {
            Self.frames(ExpressDialogView(dialog: .constant(express), pause: {}, end: {}, confirm: {}, cancel: {}),
                        width: width, scale: Self.largestScale, features: .phone)
        }
        let narrowRow = chooseRow(Self.narrowestWindow)
        let wideRow = chooseRow(700)
        XCTAssertGreaterThanOrEqual(narrowRow["express-cancel"]?.minY ?? 0, narrowRow["express-land-now"]?.maxY ?? .infinity)
        XCTAssertEqual(wideRow["express-cancel"]?.midY ?? 0, wideRow["express-land-now"]?.midY ?? .infinity, accuracy: 1)
        var sheets: [(String, AnyView)] = [("make fixes", AnyView(MakeFixesSheet(model: m)))]
        func addExpress(_ name: String) {
            sheets.append((name, AnyView(ExpressDialogView(dialog: .constant(express), pause: {}, end: {}, confirm: {}, cancel: {}))))
        }
        addExpress("express")
        express.screen = .landNow
        addExpress("express list")
        let resume = ResumeTestingDialog(project: project, landed: 31, setSize: 84, scope: "landing")
        sheets.append(("resume testing", AnyView(ResumeTestingDialogView(dialog: resume, confirm: {}, cancel: {}))))
        sheets.append(("testing pause", AnyView(TestingPauseDialogView(
            dialog: .constant(TestingPauseDialog(project: "web")), confirm: {}, cancel: {}))))
        let width = Self.narrowestWindow
        for (name, sheet) in sheets {
            for scale in [PlatformFeatures.defaultTextScale(iPad: true, width: Double(width)), Self.largestScale] {
                for dark in [false, true] {
                    // Text that fills the sheet is rounded up to a whole point, hence 1 and not 0.5.
                    XCTAssertLessThanOrEqual(needed(sheet, width: width, scale: scale, dark: dark, features: .phone), width + 1,
                                             "\(name) x\(scale)")
                }
            }
        }
    }

    func testTopBarFitsEveryIPadWidth() {
        let least = IPadSnapshot.topBarLeastWidth(model())
        for size in IPadSnapshot.sizes {
            XCTAssertLessThanOrEqual(least, size.width, "the top bar needs at least \(least) pt of \(size.width)")
        }
    }
}
