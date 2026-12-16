// SPDX-License-Identifier: GPL-3.0-or-later

import MasonProtocol
import SwiftUI
import XCTest

@testable import MonitorCore
@testable import MonitorUI

@MainActor
final class SidebarSearchTests: XCTestCase {
    private func fixture() -> SidebarView {
        var a = TaskRow()
        a.id = 1
        a.title = "ÉCOLE"
        a.project = "Åland"
        a.key = "APP-42"
        a.body = "Über 東京"
        var b = TaskRow()
        b.id = 2
        b.title = "Über"
        b.body = "École"
        var first = SidebarSection()
        first.state = "developing"
        first.title = "Developing"
        first.count = 1
        first.rows = [a]
        var second = SidebarSection()
        second.state = "landed"
        second.title = "Landed"
        second.count = 100
        second.rows = [b]
        var sidebar = SidebarView()
        sidebar.sections = [first, second]
        return sidebar
    }

    func testRepeatedRendersShareSearchWork() {
        let model = MonitorModel()
        model.sidebar = fixture()
        model.search.inBody = true
        model.search.text = "東京"
        func render() {
            let view = SidebarPane(model: model, width: 360)
                .environment(\.theme, Theme(dark: false, scale: 1))
                .frame(width: 360, height: 800)
            XCTAssertNotNil(ImageRenderer(content: view).cgImage)
        }
        render()
        render()
        XCTAssertFalse(model.searchMatchesNothing)
        XCTAssertEqual(model.countText(model.sidebar!.sections[1]), "0 in newest 1")
        XCTAssertEqual(model.haystackBuilds, 1)
        XCTAssertEqual(model.sectionFilterPasses, 2)
        model.search.text = "missing"
        render()
        XCTAssertTrue(model.searchMatchesNothing)
        XCTAssertEqual(model.haystackBuilds, 1)
        XCTAssertEqual(model.sectionFilterPasses, 4)
        model.sidebar?.sections[1].rows[0].body = "MISSING"
        render()
        XCTAssertFalse(model.searchMatchesNothing)
        XCTAssertEqual(model.countText(model.sidebar!.sections[1]), "1 in newest 1")
        XCTAssertEqual(model.haystackBuilds, 2)
        XCTAssertEqual(model.sectionFilterPasses, 6)
    }

    func testMatchesReferenceAcrossFieldChanges() {
        let model = MonitorModel()
        let sidebar = fixture()
        model.sidebar = sidebar
        model.search.text = "école"
        XCTAssertEqual(model.filteredRows(sidebar.sections[0]).count, 1)
        XCTAssertEqual(model.sidebarBodyBuilds, 0)
        for text in [" école ", "ÜBER", "東京", "ÅLAND", "app-42", "leüber", "  "] {
            model.search.text = text
            for flags in 0..<8 {
                model.search.inTitle = flags & 1 != 0
                model.search.inBody = flags & 2 != 0
                model.search.inName = flags & 4 != 0
                for section in sidebar.sections {
                    XCTAssertEqual(model.filteredRows(section), section.rows.filter { model.search.matches($0) })
                }
            }
        }
        XCTAssertEqual(model.haystackBuilds, 1)
        XCTAssertEqual(model.sidebarBodyBuilds, 1)
    }
}
