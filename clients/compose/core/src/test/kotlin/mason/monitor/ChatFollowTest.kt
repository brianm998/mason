// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** s2314: the transcript's follow rules, the same cases as the Swift ChatTests (s2294). */
class ChatFollowTest {
    @Test
    fun scrollsOnAChangeWhilePinned() {
        val f = ChatFollow().scrolled(0.0, 800.0, 500.0).scrolled(300.0, 800.0, 500.0)
        val r = f.contentChanged()
        assertTrue(r.scroll)
        assertFalse(r.showJump)
        assertTrue(r.follow.pinned)
    }

    @Test
    fun aContentJumpTallerThanTheViewportWhilePinnedStillScrollsToTheEnd() {
        var f = ChatFollow().scrolled(300.0, 800.0, 500.0)
        // A long message arrives: the bottom is now far below, but the owner did not scroll.
        f = f.scrolled(300.0, 3000.0, 500.0)
        assertTrue(f.pinned)
        val r = f.contentChanged()
        assertTrue(r.scroll)
        // The scroll to the bottom lands; still pinned.
        f = r.follow.scrolled(2500.0, 3000.0, 500.0)
        assertTrue(f.pinned)
        assertFalse(f.showsJump)
    }

    @Test
    fun unpinsWhenTheOwnerScrollsUpAndRepinsNearTheBottom() {
        var f = ChatFollow().scrolled(1500.0, 2000.0, 500.0).scrolled(900.0, 2000.0, 500.0)
        assertFalse(f.pinned)
        val r = f.contentChanged()
        assertFalse(r.scroll)
        assertTrue(r.showJump)
        f = r.follow
        assertTrue(f.showsJump)
        // A content size change never re-decides.
        f = f.scrolled(900.0, 2600.0, 500.0)
        assertFalse(f.pinned)
        // Back within the threshold of the bottom: pinned, no button.
        f = f.scrolled(2100 - ChatFollow.THRESHOLD + 4, 2600.0, 500.0)
        assertTrue(f.pinned)
        assertFalse(f.showsJump)
        // Just outside it, moving up: not pinned.
        f = f.scrolled(2100 - ChatFollow.THRESHOLD - 10, 2600.0, 500.0)
        assertFalse(f.pinned)
    }

    @Test
    fun aScrollDownOutsideTheThresholdKeepsTheState() {
        var f = ChatFollow().scrolled(1500.0, 2000.0, 500.0).scrolled(100.0, 2000.0, 500.0)
        assertFalse(f.pinned)
        f = f.scrolled(600.0, 2000.0, 500.0)
        assertFalse(f.pinned)
    }

    @Test
    fun sentAndJumpedPinAndHideTheButton() {
        var f = ChatFollow().scrolled(1500.0, 2000.0, 500.0).scrolled(100.0, 2000.0, 500.0)
        f = f.contentChanged().follow
        assertTrue(f.showsJump)
        f = f.sent()
        assertTrue(f.pinned)
        assertFalse(f.showsJump)
        f = f.scrolled(50.0, 2000.0, 500.0).contentChanged().follow
        assertFalse(f.pinned)
        assertTrue(f.showsJump)
        f = f.jumped()
        assertTrue(f.pinned)
        assertFalse(f.showsJump)
    }
}
