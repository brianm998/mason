// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.PhoneNavDirection
import mason.android.ui.PhoneShown
import mason.android.ui.phoneNavDirection
import mason.android.ui.phoneNavDropped
import mason.android.ui.phoneNavKey
import mason.android.ui.phoneNavOffset
import mason.android.ui.phoneNavTakesTaps
import mason.monitor.Motion
import mason.monitor.Page
import mason.monitor.PhoneNav
import mason.monitor.PhoneScreen
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotEquals
import kotlin.test.assertTrue

/** The rules of the phone's page transitions; nothing is composed or drawn. */
class PhoneNavMotionTest {
    private val on = Motion(enabled = true)
    private val queued = Page.Section("queued")
    private val task = Page.Task(7)
    private val start = PhoneShown(project = "a")

    private fun PhoneShown.open(p: Page) = to(nav.select(p), "a", on)
    private fun PhoneShown.back() = to(nav.back(), "a", on)

    @Test fun pushAndBackGoOppositeWaysByDepth() {
        val pushed = start.open(queued)
        assertEquals(PhoneNavDirection.Push, pushed.direction)
        assertEquals(PhoneNavDirection.Push, pushed.open(task).direction)
        assertEquals(PhoneNavDirection.Pop, pushed.back().direction)
        assertEquals(PhoneNavDirection.Fade, phoneNavDirection(PhoneNav(listOf(task)), PhoneNav(listOf(Page.Task(8)))))
        assertEquals(start.generation, pushed.back().generation)
    }

    @Test fun theEndEdgeIsMirroredRightToLeft() {
        assertEquals(400, phoneNavOffset(400, rtl = false))
        assertEquals(-400, phoneNavOffset(400, rtl = true))
    }

    @Test fun twoQuickBacksEndOnTheFirstScreen() {
        val deep = start.open(queued).open(task)
        val end = deep.back().back()
        assertEquals(PhoneScreen.Sidebar, end.nav.screen)
        assertEquals(PhoneNavDirection.Pop, end.direction)
        assertTrue(end.moves > deep.moves, "the entering page is drawn above the leaving ones")
        // A third Back has nothing to pop and changes nothing.
        assertEquals(end, end.back())
    }

    @Test fun onlyTheEnteringPageTakesTaps() {
        val pushed = start.open(queued)
        assertTrue(phoneNavTakesTaps(pushed.nav, pushed.nav))
        assertFalse(phoneNavTakesTaps(start.nav, pushed.nav))
    }

    @Test fun motionOffOrReducedSwapsAtOnce() {
        for (motion in listOf(Motion(), Motion(enabled = true, reduced = true))) {
            val next = start.to(PhoneNav(listOf(task)), "a", motion)
            assertNotEquals(start.generation, next.generation)
            assertEquals(PhoneNav(listOf(task)), next.nav)
        }
    }

    @Test fun aLinkAndAProjectChangeSwapAtOnce() {
        val link = start.to(PhoneNav().select(task), "a", on, link = true)
        assertNotEquals(start.generation, link.generation)
        assertEquals(PhoneScreen.Detail(task), link.nav.screen)
        assertNotEquals(start.generation, start.to(PhoneNav(listOf(Page.Home)), "b", on).generation)
    }

    @Test fun eachStackKeepsItsOwnStateUntilItIsPopped() {
        // Two pages of one kind are two keys, and so is one page reached two ways.
        assertNotEquals(phoneNavKey(listOf(Page.Task(7))), phoneNavKey(listOf(Page.Task(8))))
        assertNotEquals(phoneNavKey(listOf(task)), phoneNavKey(listOf(queued, task)))
        val list = start.open(queued)
        val deep = list.open(task)
        assertEquals(emptyList(), phoneNavDropped(list, deep))
        assertEquals(listOf(phoneNavKey(deep.nav.stack)), phoneNavDropped(deep, deep.back()))
        // On another project nothing is kept, the first screen's place included.
        val projects = start.open(Page.Projects)
        val other = projects.to(projects.nav.select(Page.Home), "b", on)
        assertEquals(listOf(phoneNavKey(emptyList()), phoneNavKey(projects.nav.stack)), phoneNavDropped(projects, other))
    }
}
