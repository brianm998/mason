// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Banner
import mason.v1.HeaderView
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** #2985: whatever the announcer speaks or sounds also shows in the notification bar, with the page it is about. */
class SpokenAlertRowsTest {
    private fun claim(announcements: String, live: String = "null") =
        """{"speaker":true,"live_alerts":$live,"announcements":[$announcements]}"""

    private fun failed(n: Int) =
        """{"key":"alert:failed:$n:1:initial:01","kind":"failed","sentence":"Task $n failed.","title":"Task $n failed.","target":"mason://task/$n","alert":"failed:$n","speech":true,"sound":false}"""

    private fun model() = MonitorModel().also { it.connected = true; it.header = HeaderView() }

    @Test fun spokenAnnouncementAddsARowWithTarget() {
        val m = model()
        m.announcer.handleClaim(claim(failed(7)))
        val rows = m.spokenNotificationRows()
        assertEquals(1, rows.size)
        assertEquals("spoken:alert:failed:7:1:initial:01", rows[0].key)
        assertEquals("Task 7 failed.", rows[0].title)
        assertEquals("mason://task/7", rows[0].target)
    }

    @Test fun soundOnlyAnnouncementAlsoGetsARow() {
        val m = model()
        m.announcer.handleClaim(claim("""{"key":"k","kind":"failed","sentence":"Beep.","speech":false,"sound":true}"""))
        assertEquals("mason://health", m.spokenNotificationRows().single().target)
        assertTrue(m.spokenNotificationRows().single().soundOnly)
    }

    @Test fun summaryRowListsItsParts() {
        val m = model()
        m.announcer.handleClaim(
            claim("""{"key":"summary:m:1","kind":"failed","sentence":"Two things failed.","title":"Two things failed.","target":"mason://health","parts":[{"title":"Task 3 failed.","target":"mason://task/3"},{"title":"Task 4 failed.","target":"mason://task/4"}],"speech":true,"sound":false}"""),
        )
        val row = m.spokenNotificationRows().single()
        assertEquals(listOf("mason://task/3", "mason://task/4"), row.parts.map { it.target })
        assertEquals(listOf("Task 3 failed.", "Task 4 failed."), row.parts.map { it.title })
    }

    @Test fun bannerForSameAlertIsMarkedNotDuplicated() {
        val m = model()
        val b = Banner(kind = "failed", text = "Task 7 failed badly", target = "mason://task/7")
        m.header = HeaderView(banners = listOf(b))
        m.announcer.handleClaim(claim(failed(7)))
        assertTrue(m.spokenNotificationRows().isEmpty())
        assertTrue(m.bannerSpoken(b))
    }

    @Test fun clearedAlertRemovesItsSpokenRow() {
        val m = model()
        m.announcer.handleClaim(claim(failed(7) + "," + failed(8)))
        assertEquals(2, m.spokenNotificationRows().size)
        m.announcer.handleClaim(claim("", live = """["failed:8"]"""))
        assertEquals(listOf("mason://task/8"), m.spokenNotificationRows().map { it.target })
    }
}
