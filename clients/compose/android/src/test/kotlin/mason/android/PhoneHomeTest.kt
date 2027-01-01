// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.phoneHomeLanding
import mason.android.ui.phoneNeedsYouLine
import mason.monitor.AwaitedView
import mason.monitor.Hosts
import mason.monitor.MonitorModel
import mason.monitor.ViewLoadState
import mason.monitor.loadState
import mason.v1.AttentionItem
import mason.v1.HomeView
import mason.v1.HostRun
import mason.v1.HostView
import mason.v1.LandingView
import mason.v1.TaskRow
import mason.v1.View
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
        val button = src.substringAfter("internal fun LandNowButton").substringBefore("What the phone Releases page draws")
        assertTrue("model.askLandNow(target)" in button && "model.confirmLandNow()" in button)
    }

    /** Task 4302: the phone's card shows an answered wait, links the waited tasks and drops it. */
    @Test fun theCardShowsAWaitAndDropsIt() {
        val card = src.substringAfter("private fun DecisionCardView")
        assertTrue("card:\$task:waiting" in card && "open(Page.Task(b))" in card)
        assertTrue("model.dropWait(task)" in card && "card.isChosen(i)" in card)
    }

    @Test fun aHostCardPerTaskAndIdleWithNone() {
        val run = HostRun(kind = "agent", name = "develop", task = TaskRow(id = 7, key = "mason #7", title = "T"))
        val busy = HostView(kind = "node", name = "marmot", runs = listOf(run))
        assertEquals(listOf(7L), Hosts.cards(busy).tasks.map { it.row.id })
        assertEquals("idle", Hosts.count(HostView(kind = "local")))
    }

    /** #4214: a landing view not yet arrived is loading, not empty. Android tests draw nothing, so
     *  what the preview composes is read from the source. */
    @Test fun aMissingLandingViewLoadsAndIsNotCalledEmpty() {
        var time = 1_000_000L
        val model = MonitorModel(now = { time })
        time += 2_000
        assertNull(phoneHomeLanding(model))
        assertEquals(ViewLoadState.Loading, model.loadState(AwaitedView.Landing))
        model.apply(View(landing = LandingView()))
        assertNull(model.loadState(AwaitedView.Landing))
        assertTrue(phoneHomeLanding(model)!!.isEmpty)
        val preview = src.substringAfter("private fun HomeLanding(").substringBefore("private fun HomeHosts")
        assertTrue(preview.indexOf("PhoneViewLoading(model, AwaitedView.Landing") in 0 until preview.indexOf("Nothing is landing."))
    }
}
