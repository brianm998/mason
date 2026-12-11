// SPDX-License-Identifier: GPL-3.0-or-later

import AppKit
import MasonProtocol
import MonitorCore
import SwiftUI
import XCTest

@testable import MonitorUI

/// #2316, offscreen (ImageRenderer; no window, no golden files): the phone's chat sheet with a
/// choices card, and the Chats screen with and without active sessions, at 375 pt.
@MainActor
final class PhoneChatsUITests: XCTestCase {
    private static let card = ##"{"id":2,"role":"agent","kind":"choices","text":"Which?","meta":{"question":"Which?","options":[{"label":"A","detail":"first"},{"label":"B"}],"recommended":1,"multi_select":false}}"##

    private func chat(_ rows: String) -> MonitorModel {
        let m = MonitorModel()
        m.ownerSessionDialog = 7
        m.ownerSession = OwnerSessionTranscript(json: #"{"session":{"id":7,"kind":"task","state":"open","working":false,"messages":[\#(rows)]}}"#)
        return m
    }

    private func draw<V: View>(_ view: V, height: CGFloat = 640) -> [UInt8]? {
        let r = ImageRenderer(content: view.environment(\.features, .phone).environment(\.theme, Theme(dark: false, scale: 1))
            .frame(width: 375, height: height, alignment: .topLeading))
        r.scale = 1
        guard let cg = r.cgImage, cg.width > 100, cg.height > 100 else { return nil }
        return NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]).map { [UInt8]($0) }
    }

    func testChatSheetWithAChoicesCardDiffersFromWithout() {
        let plain = chat(#"{"id":1,"role":"agent","kind":"agent","text":"hi"}"#)
        let card = chat(Self.card)
        guard let a = draw(OwnerSessionSheet(model: plain).environment(\.chatLazy, false)),
              let b = draw(OwnerSessionSheet(model: card).environment(\.chatLazy, false))
        else { return XCTFail("the sheet did not render at 375 pt") }
        XCTAssertNotEqual(a, b)
    }

    func testChatsScreenGrowsWithActiveSessions() {
        func screen(_ n: Int) -> [UInt8]? {
            let m = MonitorModel()
            var h = Mason_V1_HeaderView()
            h.activeSessions = (0..<n).map { i in
                var s = Mason_V1_ActiveSession()
                s.id = UInt64(i + 1)
                s.label = "#\(i) A task"
                s.kind = "task"
                return s
            }
            m.header = h
            m.sessionHistory = []
            return draw(NavigationStack { PhoneChatsScreen(model: m) })
        }
        guard let none = screen(0), let two = screen(2) else { return XCTFail("the screen did not render") }
        XCTAssertNotEqual(none, two)
    }
}
