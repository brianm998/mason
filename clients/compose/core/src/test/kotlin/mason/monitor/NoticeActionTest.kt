// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import kotlin.test.*

/** s1789: an extension notice's banner has its own button. */
class NoticeActionTest {
    private fun notice(label: String = "Review") = Banner(
        kind = "extension", level = "action", text = "2 horizon submissions to review",
        action = "notice:star/horizon-review", action_label = label,
    )

    @Test fun noticeHasItsButtonEvenWithoutATarget() {
        val b = NoticeAction.button(notice(), canAct = true)
        assertEquals(NoticeButton("Review", "/notices/star/horizon-review/act"), b)
    }

    @Test fun labelFallsBackToOpen() = assertEquals("Open", NoticeAction.button(notice(""), true)?.title)

    @Test fun readOnlyViewerHasNoButton() = assertNull(NoticeAction.button(notice(), canAct = false))

    @Test fun targetOnlyBannerIsNotANotice() {
        val b = Banner(kind = "tracker", level = "action", text = "stopped", target = "mason://landing")
        assertNull(NoticeAction.button(b, true))
    }

    @Test fun pressingSendsTheRawPostAndTheAnswerIsKept() {
        val m = MonitorModel(MemoryPreferences())
        m.isOwner = true
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        m.actOnNotice("notice:star/horizon-review")
        assertEquals("POST", sent.single().raw!!.method)
        assertEquals("/notices/star/horizon-review/act", sent.single().raw!!.path)
        assertTrue(m.noticeWorking)
        assertEquals("Opened 2", NoticeAction.message("""{"ok":true,"message":"Opened 2"}"""))
    }
}
