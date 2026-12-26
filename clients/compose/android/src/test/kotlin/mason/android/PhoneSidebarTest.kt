// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.PhoneSidebarItem
import mason.android.ui.phoneMotion
import mason.android.ui.phoneSidebarItems
import mason.monitor.MonitorModel
import mason.monitor.Motion
import mason.monitor.SearchState
import mason.monitor.chevronDegrees
import mason.monitor.rowMovedAway
import mason.monitor.sidebarListAnimates
import mason.monitor.sidebarListEpoch
import mason.v1.SidebarSection
import mason.v1.SidebarView
import mason.v1.TaskRow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/** Task #3768: the rules of the phone's first screen as its rows move. */
class PhoneSidebarTest {
    private fun section(state: String, vararg ids: Long) =
        SidebarSection(state = state, title = state, count = ids.size, rows = ids.map { TaskRow(id = it, key = "#$it", state = state) })

    private fun model(vararg sections: SidebarSection) = MonitorModel().also { it.sidebar = SidebarView(sections = sections.toList()) }

    private fun keys(m: MonitorModel) = phoneSidebarItems(m).map { it.key }

    @Test fun keysAreUniqueAndARowKeepsItsKeyInAnotherSection() {
        val before = model(section("queued", 1, 2), section("developing", 3))
        val after = model(section("queued", 2), section("developing", 1, 3))
        for (m in listOf(before, after)) assertEquals(keys(m).size, keys(m).toSet().size)
        assertEquals(keys(before).toSet(), keys(after).toSet())
        assertEquals(listOf("tiles", "home", "h:queued", "r:1", "r:2", "h:developing", "r:3"), keys(before).take(7))
        assertEquals(listOf(1L, 2L, 3L), phoneSidebarItems(before).filterIsInstance<PhoneSidebarItem.Row>().map { it.row.id })
    }

    @Test fun aFoldedSectionHasOnlyItsHeader() {
        val m = model(section("queued", 1))
        m.setExpanded("queued", false)
        assertFalse("r:1" in keys(m))
        assertTrue("h:queued" in keys(m))
    }

    @Test fun motionOffReducedOrASearchSnaps() {
        assertTrue(sidebarListAnimates(phoneMotion(1f), SearchState()))
        assertFalse(sidebarListAnimates(Motion(), SearchState()))
        assertFalse(sidebarListAnimates(phoneMotion(0f), SearchState()))
        assertFalse(sidebarListAnimates(phoneMotion(1f), SearchState(text = "x")))
    }

    @Test fun theChevronPointsDownWhenOpen() {
        assertEquals(90f, chevronDegrees(true))
        assertEquals(0f, chevronDegrees(false))
    }

    @Test fun anotherProjectOrSearchIsAnotherList() {
        val m = model(section("queued", 1))
        val first = m.sidebarListEpoch()
        m.sidebar = SidebarView(sections = listOf(section("queued", 1, 2)))
        assertEquals(first, m.sidebarListEpoch())
        m.search = SearchState(text = "1")
        assertNotEquals(first, m.sidebarListEpoch())
        m.search = SearchState()
        m.project = "star"
        assertNotEquals(first, m.sidebarListEpoch())
    }

    @Test fun onlyTheRowThatLeavesBothNeighboursMovedAway() {
        val before = listOf("h:q", "r:1", "r:2", "r:3")
        // It went to the end.
        assertTrue(rowMovedAway(before, listOf("h:q", "r:2", "r:3", "r:1"), 1))
        // Another row went, or one arrived above it.
        assertFalse(rowMovedAway(before, listOf("h:q", "r:1", "r:3", "r:2"), 1))
        assertFalse(rowMovedAway(before, listOf("h:q", "r:9", "r:1", "r:2", "r:3"), 1))
        // Gone, or not a task row.
        assertFalse(rowMovedAway(before, listOf("h:q", "r:2", "r:3"), 1))
        assertFalse(rowMovedAway(before, listOf("r:1", "h:q"), 0))
    }
}
