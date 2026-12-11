// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2329, offscreen (a hosting view in a window that is never shown, and ImageRenderer): the owner-action
/// cards and their copy icons.
@MainActor
final class OwnerActionCardTests: XCTestCase {
    let theme = Theme(dark: false, scale: 1)

    func block(_ kind: String, text: String = "", run: String = "", file: String = "", action: String = "",
               label: String = "") -> Mason_V1_OwnerActionBlock {
        var b = Mason_V1_OwnerActionBlock()
        b.kind = kind; b.text = text; b.run = run; b.file = file; b.action = action; b.label = label
        return b
    }

    func detail() -> TaskDetailView {
        var open = Mason_V1_OwnerActionItem()
        open.name = "KEY"; open.scope = "repo"; open.status = "missing"; open.verify = "Run `mason ok` and see it pass"
        open.blocks = [
            block("text", text: "Add the `KEY` secret"),
            block("command", run: "gh secret set KEY"),
            block("edit", text: "a = 1", file: "/etc/mason.toml", action: "add"),
            block("content", text: "-----BEGIN-----", label: "the key"),
        ]
        var done = Mason_V1_OwnerActionItem()
        done.name = "TEAM"; done.scope = "var"; done.status = "ticked"; done.ticked = true; done.canUntick = true
        done.blocks = [block("command", run: "never shown")]
        var d = TaskDetailView()
        d.ownerAction = [open, done]
        return d
    }

    func identifiers(_ d: TaskDetailView, model: MonitorModel) -> Set<String> {
        let page = ScrollView { OwnerActionChecklist(model: model, task: 5, detail: d) }
            .frame(width: 600, height: 900, alignment: .topLeading)
            .environment(\.theme, theme)
        let host = NSHostingView(rootView: page)
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 600, height: 900),
                              styleMask: [.titled], backing: .buffered, defer: true)
        window.contentView = host
        host.frame = NSRect(x: 0, y: 0, width: 600, height: 900)
        host.layoutSubtreeIfNeeded()
        var ids: Set<String> = []
        func walk(_ e: Any, _ depth: Int) {
            guard depth < 60, let p = e as? NSAccessibilityProtocol else { return }
            if let id = p.accessibilityIdentifier(), !id.isEmpty { ids.insert(id) }
            for c in p.accessibilityChildren() ?? [] { walk(c, depth + 1) }
        }
        walk(host, 0)
        return ids
    }

    func testCardsDrawTextCommandEditAndContentBlocks() throws {
        let m = MonitorModel(preferences: MemoryPreferences())
        m.isOwner = true
        let ids = identifiers(detail(), model: m)
        // A window that is never shown can have an empty accessibility tree (see the graph render
        // test); the identifiers are asserted whenever the tree has any of ours, else the drawing is.
        if ids.contains(where: { $0.hasPrefix("owner-action:") }) {
            for want in ["owner-action:card:KEY", "owner-action:card:TEAM", "owner-action:copy:KEY:1",
                         "owner-action:copy:KEY:2", "owner-action:copy:KEY:3", "owner-action:undo:TEAM",
                         "owner-action:done:KEY"] {
                XCTAssertTrue(ids.contains(want), "\(want) missing from \(ids.sorted())")
            }
            // The done card is collapsed: its command box is not there.
            XCTAssertFalse(ids.contains("owner-action:copy:TEAM:0"))
        }
        func draw(_ d: TaskDetailView) -> Data? {
            let r = ImageRenderer(content: OwnerActionChecklist(model: m, task: 5, detail: d)
                .frame(width: 600, alignment: .topLeading).environment(\.theme, theme))
            r.scale = 1
            for _ in 0..<5 { _ = RunLoop.main.run(mode: .default, before: Date()) }
            return r.cgImage.flatMap { NSBitmapImageRep(cgImage: $0).representation(using: .png, properties: [:]) }
        }
        let full = try XCTUnwrap(draw(detail()))
        var onlyDone = detail(); onlyDone.ownerAction.removeFirst()
        let collapsed = try XCTUnwrap(draw(onlyDone))
        XCTAssertNotEqual(full, collapsed, "the open card with its blocks draws more than a collapsed one")
    }

    func testCopyGoesThroughTheModelCopier() {
        let m = MonitorModel(preferences: MemoryPreferences())
        var copied: [String] = []
        m.copier = { copied.append($0) }
        copyText(m, "gh secret set KEY")
        XCTAssertEqual(copied, ["gh secret set KEY"])
    }
}
