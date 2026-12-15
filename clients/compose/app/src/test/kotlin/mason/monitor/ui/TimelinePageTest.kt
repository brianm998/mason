// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertTextContains
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.Codec
import mason.monitor.MonitorModel
import mason.monitor.TimelineGeometry
import mason.monitor.TimelineRules
import mason.v1.TimelineView
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals

/** #2622: the Timeline page drawn from `schemas/golden/timeline`; the packing rules are in core's TimelineGeometryTest. */
@OptIn(ExperimentalTestApi::class)
class TimelinePageTest {
    private fun view(name: String): TimelineView =
        Codec.message(File("../../../schemas/golden/timeline/$name.json").readText(), TimelineView::class.java)!!

    private fun model(name: String, hidden: Set<String> = emptySet()): Pair<MonitorModel, TimelineView> {
        val v = view(name)
        val m = MonitorModel()
        m.showAllTimelineStates()
        hidden.forEach { m.toggleTimelineState(it) }
        m.timeline = v
        return m to v
    }

    private fun androidx.compose.ui.test.ComposeUiTest.show(m: MonitorModel, now: Long) = setContent {
        CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0)) { TimelinePage(m, fixedNowMs = now) }
    }

    @Test
    fun theGoldenDrawsItsBarsAndTheLandedBadge() = runComposeUiTest {
        val (m, v) = model("landed")
        show(m, v.now_ms)
        onNodeWithTag(TimelineTags.segment(11, "queued")).assertExists()
        onNodeWithTag(TimelineTags.segment(11, "landing")).assertExists()
        onNodeWithTag(TimelineTags.badge(11)).assertExists()
        onNodeWithTag(TimelineTags.NOW_LINE).assertExists()
    }

    @Test
    fun hidingQueuedDropsItsBarsAndTheLegendToggleDoesIt() = runComposeUiTest {
        val (m, v) = model("landed", hidden = setOf("queued"))
        show(m, v.now_ms)
        onNodeWithTag(TimelineTags.segment(11, "queued")).assertDoesNotExist()
        onNodeWithTag(TimelineTags.segment(11, "exploring")).assertExists()
        onNodeWithTag(TimelineTags.state("queued")).performClick()
        onNodeWithTag(TimelineTags.segment(11, "queued")).assertExists()
        onNodeWithTag(TimelineTags.state("queued")).performClick()
        onNodeWithTag(TimelineTags.segment(11, "queued")).assertDoesNotExist()
        onNodeWithTag(TimelineTags.SHOW_ALL).performClick()
        assertEquals(TimelineGeometry.barStates.toSet(), m.timelineVisible)
        onNodeWithTag(TimelineTags.segment(11, "queued")).assertExists()
    }

    @Test
    fun anEmptyWindowSaysSo() = runComposeUiTest {
        val (m, v) = model("landed")
        m.timeline = v.copy(tasks = emptyList())
        show(m, v.now_ms)
        onNodeWithTag(TimelineTags.EMPTY).assertTextContains(TimelineRules.emptyText(24 * 3_600_000L))
    }

    @Test
    fun theHoverTextForFinishedAndRunningSegments() {
        val clock = { ms: Long -> TimelineRules.clock(ms) }
        val (_, v) = model("developing")
        val l = TimelineGeometry.layout(v, TimelineGeometry.barStates.toSet(), v.from_ms, v.now_ms)
        val segs = l.rows.flatMap { it.segments }
        val running = segs.first { it.running }
        val done = segs.first { !it.running }
        val t = TimelineGeometry.hover(done, clock)
        assertEquals(true, t.startsWith("${done.key} ${done.title} — "), t)
        assertEquals(true, t.contains(TimelineGeometry.duration(done.realEnd - done.realStart)), t)
        assertEquals(true, TimelineGeometry.hover(running, clock).contains(" so far (since "))
    }
}
