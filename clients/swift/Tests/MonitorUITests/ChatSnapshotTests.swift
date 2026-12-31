// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
@testable import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// s1661, offscreen (ImageRenderer; nothing is put on screen): the session sheet with each kind
/// of row. No golden files: renders are compared with each other.
@MainActor
final class ChatSnapshotTests: XCTestCase {
    static let choices = #"{"accounts":[{"account":"work","provider":"claude","models":["opus","sonnet"],"effort_levels":["low"],"read_only":true}],"access":["read_only","write"]}"#
    static let everyKind = ##"""
    {"session":{"id":7,"task":12,"kind":"task","state":"open","working":false,"account":"work","provider":"claude","model":"sonnet","access":"write",
     "messages":[
      {"id":1,"role":"owner","kind":"owner","text":"fix it"},
      {"id":2,"role":"tool","kind":"status","text":"x","meta":{"model":"claude-sonnet-x","context":{"used":42000,"window":200000}}},
      {"id":3,"role":"tool","kind":"tool","text":"Bash","meta":{"name":"Bash","input":"cargo test"}},
      {"id":4,"role":"tool","kind":"edit","text":"e","meta":{"path":"a.rs","tool":"Edit","old":"a","new":"b"}},
      {"id":5,"role":"tool","kind":"plan","text":"p","meta":{"items":[{"text":"one","status":"done"},{"text":"two","status":"doing"}]}},
      {"id":6,"role":"tool","kind":"notice","text":"stopped by the owner","meta":{"what":"stopped"}},
      {"id":7,"role":"agent","kind":"agent","text":"# Done\n- a\n\n```sh\nls\n```"}]}}
    """##

    private func model(_ json: String) -> MonitorModel {
        let m = MonitorModel()
        m.ownerSessionDialog = 7
        m.ownerSession = OwnerSessionTranscript(json: json)
        m.chatChoices = ChatChoices(json: Self.choices)
        return m
    }

    /// The sheet as a whole.
    private func render(_ m: MonitorModel) -> [UInt8]? {
        draw(OwnerSessionSheet(model: m).environment(\.chatLazy, false).frame(width: 640, height: 760))
    }

    /// The transcript alone (no scroll view, which `ImageRenderer` may leave empty).
    private func renderTranscript(_ m: MonitorModel) -> [UInt8]? {
        draw(VStack(alignment: .leading) { ChatTranscriptContent(model: m, session: m.ownerSession!) }.frame(width: 600, height: 700, alignment: .topLeading))
    }

    private func draw<V: View>(_ view: V) -> [UInt8]? {
        let r = ImageRenderer(content: view.environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 100, cg.height > 100 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    func testTwoTranscriptRendersParseEachMessageOnce() {
        let m = model(Self.everyKind)
        var session = OwnerSessionTranscript()
        session.messages = (1...200).map {
            ChatMessage(id: UInt64($0), role: "agent", text: "**Reply** \($0)")
        }
        let cache = ChatMarkdownCache()
        for _ in 0..<2 {
            let content = ChatTranscriptContent(model: m, session: session, cache: cache)
            let renderer = ImageRenderer(content: VStack { content }.frame(width: 320))
            renderer.scale = 0.25
            XCTAssertNotNil(renderer.cgImage)
            XCTAssertEqual(cache.parseCount, 200)
        }
        _ = cache.blocks(id: 1, text: "edited")
        XCTAssertEqual(cache.parseCount, 201)
    }

    func testBurstSamplesOnlyTheLatestPartialOnTick() {
        let cache = ChatMarkdownCache()
        let partial = ChatPartial("start")
        for i in 1...100 {
            partial.offer("reply \(i)")
            _ = cache.blocks(id: nil, text: partial.displayed)
        }
        XCTAssertEqual(cache.parseCount, 1)
        partial.tick()
        XCTAssertEqual(partial.displayed, "reply 100")
        _ = cache.blocks(id: nil, text: partial.displayed)
        partial.tick()
        _ = cache.blocks(id: nil, text: partial.displayed)
        XCTAssertEqual(cache.parseCount, 2)
    }

    func testFollowNeedsOnePointOfGrowthAndASettledScroll() {
        var gate = ChatScrollGate()
        func metrics(_ height: CGFloat, offset: CGFloat = 0) -> ChatScrollMetrics {
            ChatScrollMetrics(offset: offset, content: height)
        }
        XCTAssertFalse(gate.shouldScroll(from: metrics(100), to: metrics(100.75)))
        XCTAssertTrue(gate.shouldScroll(from: metrics(100.75), to: metrics(101)))
        XCTAssertFalse(gate.shouldScroll(from: metrics(101), to: metrics(120)))
        gate.settled()
        XCTAssertFalse(gate.shouldScroll(from: metrics(120), to: metrics(140, offset: 20)))
        XCTAssertFalse(gate.shouldScroll(from: metrics(140, offset: 20), to: metrics(140.5, offset: 20)))
        XCTAssertTrue(gate.shouldScroll(from: metrics(140.5, offset: 20), to: metrics(142, offset: 20)))
    }

    func testTheSheetRendersWithEveryRowKind() {
        let all = model(Self.everyKind)
        guard let full = render(all) else { return XCTFail("the sheet did not render") }
        let bare = model(#"{"session":{"id":7,"task":12,"kind":"task","state":"open","messages":[]}}"#)
        guard let empty = render(bare) else { return XCTFail("the empty sheet did not render") }
        XCTAssertNotEqual(full, empty)
    }

    func testEachKindDrawsADifferentTranscript() {
        func with(_ message: String) -> [UInt8]? {
            renderTranscript(model(#"{"session":{"id":7,"task":12,"kind":"task","state":"open","messages":[\#(message)]}}"#))
        }
        let kinds = [
            #"{"id":1,"role":"owner","kind":"owner","text":"fix it"}"#,
            ##"{"id":1,"role":"agent","kind":"agent","text":"# Plan\n- one\n- two\n\n```rust\nfn main() {}\n```\nSee `x` and https://example.com"}"##,
            #"{"id":1,"role":"tool","kind":"tool","text":"Bash","meta":{"name":"Bash","input":"cargo test"}}"#,
            #"{"id":1,"role":"tool","kind":"edit","text":"e","meta":{"path":"a.rs","tool":"Edit","old":"a","new":"b"}}"#,
            #"{"id":1,"role":"tool","kind":"plan","text":"p","meta":{"items":[{"text":"one","status":"done"},{"text":"two","status":"pending"}]}}"#,
            #"{"id":1,"role":"tool","kind":"notice","text":"stopped by the owner","meta":{"what":"stopped"}}"#,
        ]
        var seen: [[UInt8]] = []
        for k in kinds {
            guard let img = with(k) else { return XCTFail("\(k) did not render") }
            XCTAssertFalse(seen.contains(img), "\(k) looks like an earlier row")
            seen.append(img)
        }
    }

    func testLiveTextAndTheWorkingIndicatorShow() {
        let live = model(#"{"session":{"id":7,"state":"working","working":true,"partial":"Reading the parser","caps":{"text_deltas":true},"messages":[]}}"#)
        let quiet = model(#"{"session":{"id":7,"state":"working","working":true,"caps":{"text_deltas":false},"messages":[]}}"#)
        let idle = model(#"{"session":{"id":7,"state":"open","working":false,"messages":[]}}"#)
        guard let a = renderTranscript(live), let b = renderTranscript(quiet), let c = renderTranscript(idle) else { return XCTFail("did not render") }
        XCTAssertNotEqual(a, b)
        XCTAssertNotEqual(b, c)
        XCTAssertNotEqual(a, c)
    }

    /// s2294: scrolled up with new content below, the transcript shows Jump to latest over its
    /// bottom; pinned, it does not.
    func testJumpToLatestShowsOnlyWhenScrolledUp() {
        let m = model(Self.everyKind)
        var up = ChatFollow()
        up.scrolled(offset: 1500, content: 2000, viewport: 500)
        up.scrolled(offset: 600, content: 2000, viewport: 500)
        XCTAssertEqual(up.contentChanged().showJump, true)
        XCTAssertTrue(up.showsJump)
        func transcript(_ f: ChatFollow) -> [UInt8]? {
            draw(ChatTranscriptView(model: m, session: m.ownerSession!, follow: .constant(f)).environment(\.chatLazy, false).frame(width: 600, height: 400))
        }
        guard let jump = transcript(up), let pinned = transcript(ChatFollow()) else { return XCTFail("did not render") }
        XCTAssertNotEqual(jump, pinned)
    }

    // MARK: the sheet's layout (task 4809)

    private static let longTitle = String(repeating: "Set up CI for keylapse with every runner it needs ", count: 4)

    private func longSession() -> MonitorModel {
        let rows = (1...60).map { #"{"id":\#($0),"role":"agent","kind":"agent","text":"line \#($0)"}"# }
        return model(#"{"session":{"id":7,"kind":"task","state":"open","working":false,"account":"work","provider":"claude","model":"sonnet","access":"write","messages":[\#(rows.joined(separator: ","))]}}"#)
    }

    /// A first owner message long enough to make the header two lines.
    private func twoLineHeader() -> MonitorModel {
        let m = longSession()
        m.ownerSession?.model = Self.longTitle
        return m
    }

    private final class Frames { var all: [ChatSheetPart: CGRect] = [:] }

    /// The Mac sheet in an offscreen host. A nil height takes the height the sheet asks for, its
    /// ideal one (`fittingSize` is only its minimum).
    private func layout(_ m: MonitorModel, scale: Double = 1, height: CGFloat?) -> (CGFloat, [ChatSheetPart: CGRect]) {
        let seen = Frames()
        let host = NSHostingView(rootView: OwnerSessionSheet(model: m)
            .environment(\.features, .mac)
            .environment(\.theme, Theme(dark: false, scale: scale))
            .environment(\.chatLazy, false)
            .onPreferenceChange(ChatSheetFramesKey.self) { value in MainActor.assumeIsolated { seen.all = value } })
        let h = height ?? host.intrinsicContentSize.height
        host.frame = CGRect(x: 0, y: 0, width: 600, height: h)
        for _ in 0..<3 {
            host.layoutSubtreeIfNeeded()
            RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.02))
        }
        return (h, seen.all)
    }

    private func assertInside(
        _ parts: [ChatSheetPart], _ frames: [ChatSheetPart: CGRect], height: CGFloat, _ name: String,
        line: UInt = #line
    ) {
        let bounds = CGRect(x: 0, y: 0, width: 600, height: height).insetBy(dx: -0.5, dy: -0.5)
        for part in parts {
            guard let f = frames[part] else { XCTFail("\(name): no \(part)", line: line); continue }
            XCTAssertGreaterThan(f.height, 0, "\(name): \(part)", line: line)
            XCTAssertTrue(bounds.contains(f), "\(name): \(part) at \(f) is outside \(bounds)", line: line)
        }
    }

    func testCloseStaysInsideTheSheetAtItsMinimumSize() {
        let draft = longSession()
        draft.chatComposer.draft = String(repeating: "a line\n", count: 20)
        draft.chatComposer.queue("one more thing", answers: nil)
        draft.chatComposer.queue("and another", answers: nil)
        draft.ownerSessionError = "The message was not sent."
        let cases: [(String, MonitorModel, Double)] = [
            ("long transcript", longSession(), 1),
            ("two-line header", twoLineHeader(), 1),
            ("larger text", twoLineHeader(), 1.6),
            ("draft, queue and error", draft, 1.3),
            ("choices card", withRows(Self.card), 2),
        ]
        for (name, m, scale) in cases {
            let (h, frames) = layout(m, scale: scale, height: 520)
            assertInside([.header, .close, .buttons], frames, height: h, name)
        }
    }

    func testTheSheetAsksForRoomForAllItsContent() {
        func check(_ name: String, _ m: MonitorModel, scale: Double = 1) -> CGFloat {
            let (h, frames) = layout(m, scale: scale, height: nil)
            let order: [ChatSheetPart] = [.header, .transcript, .composer, .buttons]
            assertInside(order + [.close], frames, height: h, name)
            XCTAssertGreaterThanOrEqual(frames[.transcript]?.height ?? 0, ChatTranscriptView.normalHeight - 0.5, name)
            for (above, below) in zip(order, order.dropFirst()) {
                XCTAssertLessThanOrEqual(frames[above]?.maxY ?? 0, (frames[below]?.minY ?? 0) + 0.5, "\(name): \(above) over \(below)")
            }
            return h
        }
        let plain = check("plain", longSession(), scale: 1.3)
        XCTAssertGreaterThan(check("two-line header", twoLineHeader(), scale: 1.3), plain)
        let queued = longSession()
        for i in 1...3 { queued.chatComposer.queue("queued \(i)", answers: nil) }
        XCTAssertGreaterThan(check("queued", queued, scale: 1.3), plain)
        XCTAssertGreaterThan(check("larger text", longSession(), scale: 1.6), plain)
    }

    // MARK: choices card and suggestion (task 2266)

    private static let card = ##"{"id":2,"role":"agent","kind":"choices","text":"Which?","meta":{"question":"Which?","options":[{"label":"A","detail":"first"},{"label":"B"}],"recommended":1,"multi_select":false}}"##

    private func withRows(_ rows: String, working: Bool = false) -> MonitorModel {
        model(#"{"session":{"id":7,"kind":"task","state":"open","working":\#(working),"messages":[\#(rows)]}}"#)
    }

    func testAnUnansweredCardAnAnsweredCardAndAPlainTranscriptLookDifferent() {
        let open = withRows(Self.card)
        let done = withRows(Self.card + #",{"id":3,"role":"owner","kind":"owner","text":"B"}"#)
        let multi = withRows(Self.card.replacingOccurrences(of: "false}}", with: "true}}"))
        guard let a = renderTranscript(open), let b = renderTranscript(done), let c = renderTranscript(multi) else { return XCTFail("did not render") }
        XCTAssertNotEqual(a, b)
        XCTAssertNotEqual(a, c)
    }

    func testTheComposerShowsTheSuggestionInItsPlaceholder() {
        let with = withRows(Self.card)
        let without = withRows(#"{"id":1,"role":"agent","kind":"agent","text":"hi"}"#)
        func composer(_ m: MonitorModel) -> [UInt8]? {
            draw(ChatComposerView(model: m, session: m.ownerSession!).frame(width: 600, height: 160))
        }
        guard let a = composer(with), let b = composer(without) else { return XCTFail("did not render") }
        XCTAssertNotEqual(a, b)
    }
}
