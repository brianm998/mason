// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.phoneNeedsYouLine
import mason.monitor.Hosts
import mason.v1.AttentionItem
import mason.v1.HomeView
import mason.v1.HostRun
import mason.v1.HostView
import mason.v1.TaskRow
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** Task #2750: the phone Home's order, Needs you line, Landing preview and Hosts cards. */
class PhoneHomeTest {
    private val src = File("src/main/kotlin/mason/android/ui/PhoneScreens.kt").readText()
    private val home = src.substringAfter("private fun HomePage").substringBefore("private fun SessionTotalLine")

    @Test fun needsYouLineCountsQuestions() {
        assertNull(phoneNeedsYouLine(HomeView()))
        assertEquals("1 question needs you", phoneNeedsYouLine(HomeView(attention = listOf(AttentionItem()))))
        assertEquals("2 questions need you", phoneNeedsYouLine(HomeView(attention = listOf(AttentionItem(), AttentionItem()))))
    }

    @Test fun homeHasButtonsAndNoAttentionRowsOrActiveModels() {
        assertTrue("home:needs-you" in home && "home:open-landing" in home && "hosts:card:" in home)
        assertFalse("Active models" in src)
        assertFalse("home.attention" in home)
        assertFalse("SessionTotalLine(" in home)
        assertTrue("SessionTotalLine(" in src.substringAfter("private fun UsagePage"))
        assertTrue("providers:sessions:decrease:" in src && "providers:sessions:increase:" in src)
    }

    @Test fun stagesComeBeforeTheMiniGraph() {
        assertTrue(home.indexOf("Heading(\"Stages\")") < home.indexOf("MiniTaskGraph(model, open)\n    home.queue_hold"))
    }

    /** #3985: Android unit tests draw nothing, so this reads which button the task page composes. */
    @Test fun theTaskPageAsksBeforeLandNow() {
        val actions = src.substringAfter("private fun TaskActions").substringBefore("private fun DecisionCardView")
        assertTrue("LandNowButton(model, LandNowTarget.Task(row.id)" in actions)
        assertFalse("model.landNow(" in actions)
        val button = src.substringAfter("private fun LandNowButton").substringBefore("private fun LandingPage")
        assertTrue("model.askLandNow(target)" in button && "model.confirmLandNow()" in button)
    }

    @Test fun aHostCardPerTaskAndIdleWithNone() {
        val run = HostRun(kind = "agent", name = "develop", task = TaskRow(id = 7, key = "mason #7", title = "T"))
        val busy = HostView(kind = "node", name = "marmot", runs = listOf(run))
        assertEquals(listOf(7L), Hosts.cards(busy).tasks.map { it.row.id })
        assertEquals("idle", Hosts.count(HostView(kind = "local")))
    }
}
