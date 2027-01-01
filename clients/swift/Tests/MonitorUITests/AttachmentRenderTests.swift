// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

private struct OneFile: AttachmentTransport {
    func send(_ r: AttachmentRequest) async throws -> (Int, Data) {
        let file = #"{"name":"screenshot.png","bytes":2048,"added_ms":1,"path":"/x"}"#
        return (200, Data((r.method == "POST" ? #"{"attachment":\#(file)}"# : #"{"attachments":[\#(file)]}"#).utf8))
    }
}

/// The question card and the task page list an attached file, drawn offscreen (ImageRenderer).
@MainActor
final class AttachmentRenderTests: XCTestCase {
    private func model() -> MonitorModel {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.isOwner = true
        m.attachments.transport = OneFile()
        return m
    }

    private func draw(_ view: some View) throws -> (height: Int, png: Data) {
        let r = ImageRenderer(content: view.frame(width: 600).fixedSize(horizontal: false, vertical: true)
            .environment(\.theme, Theme(dark: false, scale: 1)))
        r.scale = 1
        let image = try XCTUnwrap(r.cgImage)
        let png = try XCTUnwrap(NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:]))
        return (image.height, png)
    }

    func testTheCardListsAnAttachedFile() async throws {
        let m = model()
        var card = Mason_V1_DecisionCard()
        card.ask = "Send a screenshot?"
        var option = Mason_V1_CardOption()
        option.label = "Yes"
        card.options = [option]
        let view = DecisionCardView(model: m, task: 5, card: card)
        let before = try draw(view)
        await m.attachments.attach(task: 5, [.data(name: "screenshot.png", Data("x".utf8))], fromCard: true).value
        XCTAssertEqual(m.attachments.cardFiles(task: 5).map(\.name), ["screenshot.png"])
        XCTAssertGreaterThan(try draw(view).height, before.height)
    }

    func testTheTaskPageListsAnAttachedFile() async throws {
        let m = model()
        var d = TaskDetailView()
        d.row.id = 5; d.row.key = "#5"; d.row.title = "T"; d.row.project = "mason"; d.row.state = "landed"
        let page = TaskDetailPage(model: m, id: 5)
        let before = try draw(page.content(d))
        await m.attachments.refresh(task: 5)
        XCTAssertGreaterThan(try draw(page.content(d)).height, before.height)
    }

    func testTheSectionShowsWhileOpenOrWithFiles() {
        XCTAssertTrue(TaskAttachmentsSection.shows(state: "queued", files: 0))
        XCTAssertTrue(TaskAttachmentsSection.shows(state: "landed", files: 1))
        XCTAssertFalse(TaskAttachmentsSection.shows(state: "canceled", files: 0))
    }
}
