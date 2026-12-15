// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.TimelineSpan
import mason.v1.TimelineTask
import mason.v1.TimelineView
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/**
 * #2622: the Timeline page's row packing, against the `.expected.json` files in `schemas/golden/timeline` and hand-built
 * cases (the same ones as the Swift tests). A fixed `now`; nothing here reads a clock.
 */
class TimelineGeometryTest {
    private val dir = File("../../../schemas/golden/timeline")
    private val hour = 3_600_000L
    private val all = TimelineGeometry.barStates.toSet()

    private fun golden(name: String): TimelineView =
        Codec.message(File(dir, "$name.json").readText(), TimelineView::class.java) ?: error("$name: not a TimelineView")

    private fun rows(l: TimelineGeometry.Layout) = l.rows.map { r -> r.segments.map { "${it.taskId}:${it.state}" } }

    @Test fun everyGoldenPacksAsItsExpectedFileForBothFilters() {
        val names = dir.listFiles()!!.map { it.name }.filter { it.endsWith(".json") && !it.endsWith(".expected.json") }
            .map { it.removeSuffix(".json") }.sorted()
        assertEquals(6, names.size)
        for (n in names) {
            val v = golden(n)
            val exp = Codec.json(File(dir, "$n.expected.json").readText())!!
            for ((key, visible) in listOf("all" to all, "queuedHidden" to all - "queued")) {
                @Suppress("UNCHECKED_CAST")
                val want = ((exp[key] as Map<String, Any?>)["rows"] as List<List<String>>)
                val l = TimelineGeometry.layout(v, visible, v.from_ms, v.now_ms)
                assertEquals(want, rows(l), "$n $key")
            }
        }
    }

    private fun task(id: Long, vararg spans: Triple<String, Long, Long>) = TimelineTask(
        id = id, key = "#$id", title = "Task $id",
        spans = spans.map { TimelineSpan(state = it.first, start_ms = it.second * hour, end_ms = it.third * hour) })

    private fun view(vararg tasks: TimelineTask) = TimelineView(from_ms = 0, now_ms = 100 * hour, tasks = tasks.toList())

    private fun layout(v: TimelineView, hidden: Set<String> = emptySet(), from: Long = 0) =
        TimelineGeometry.layout(v, all - hidden, from * hour, 100 * hour)

    private fun s(state: String, a: Long, b: Long) = Triple(state, a, b)

    @Test fun aLandedTaskFreesItsRowForALaterTaskNotAnEarlierOne() {
        val landed = task(1, s("developing", 10, 20), s("landing", 20, 21), s("landed", 21, 0))
        val after = task(2, s("developing", 30, 0))
        val during = task(3, s("developing", 22, 0))
        val l = layout(view(landed, after))
        assertEquals(1, l.rows.size)
        assertEquals(listOf(1L, 2L), l.rows[0].taskIds)
        assertEquals(1, l.rows[0].badges.size)
        assertEquals(listOf(listOf(1L), listOf(3L)), layout(view(landed, during)).rows.map { it.taskIds })
    }

    @Test fun aFailedTaskKeepsItsRowHeld() {
        val failed = task(1, s("developing", 10, 20), s("failed", 20, 0))
        val later = task(2, s("developing", 50, 0))
        assertEquals(listOf(listOf(1L), listOf(2L)), layout(view(failed, later)).rows.map { it.taskIds })
    }

    @Test fun aCanceledTaskEndsAtItsTick() {
        val canceled = task(1, s("developing", 10, 20), s("canceled", 20, 0))
        val later = task(2, s("developing", 30, 0))
        val l = layout(view(canceled, later))
        assertEquals(listOf(listOf(1L, 2L)), l.rows.map { it.taskIds })
        assertEquals(1, l.rows[0].ticks.size)
        assertFalse(l.rows[0].segments.any { it.state == "canceled" || it.state == "landed" })
    }

    @Test fun hidingAMiddleStateKeepsTheRowAndLeavesAGap() {
        val a = task(1, s("developing", 10, 20), s("queued", 20, 30), s("testing", 30, 0))
        val b = task(2, s("developing", 25, 0))
        val shown = layout(view(a, b))
        val hid = layout(view(a, b), setOf("queued"))
        assertEquals(shown.rows.map { it.taskIds }, hid.rows.map { it.taskIds })
        assertEquals(listOf("1:developing", "1:testing"), rows(hid)[0])
    }

    @Test fun aTaskWithOnlyHiddenStatesIsGone() {
        assertTrue(layout(view(task(1, s("queued", 10, 0))), setOf("queued")).isEmpty)
    }

    @Test fun aClippedSpanKeepsItsRealTimes() {
        val l = layout(view(task(1, s("developing", 10, 60))), from = 40)
        val seg = l.rows[0].segments[0]
        assertEquals(0.0, seg.x0)
        assertEquals(10 * hour, seg.realStart)
        assertEquals(60 * hour, seg.realEnd)
        assertEquals(20.0 / 60.0, seg.x1, 1e-9)
    }

    @Test fun aRunningSpanReachesNow() {
        val seg = layout(view(task(1, s("testing", 90, 0)))).rows[0].segments[0]
        assertTrue(seg.running)
        assertEquals(1.0, seg.x1)
        assertEquals(100 * hour, seg.realEnd)
    }

    @Test fun ticksFollowTheSpan() {
        assertEquals(7, TimelineGeometry.axisTicks(0, 6 * hour).size)
        assertEquals(9, TimelineGeometry.axisTicks(0, 24 * hour).size)
        assertEquals(8, TimelineGeometry.axisTicks(0, 168 * hour).size)
    }

    @Test fun hoverTextForFinishedAndRunningSegments() {
        var seg = TimelineGeometry.Segment(123, "#123", "Title", "testing", 0.0, 1.0, 0, 72 * 60_000, false, true)
        val clock = { ms: Long -> "t${ms / 60_000}" }
        assertEquals("#123 Title — Testing — 1 h 12 min (t0–t72)", TimelineGeometry.hover(seg, clock))
        seg = seg.copy(running = true, realEnd = 23 * 60_000)
        assertEquals("#123 Title — Testing — 23 min so far (since t0)", TimelineGeometry.hover(seg, clock))
        assertTrue(TimelineGeometry.hover(seg.copy(state = "needs_attention"), clock).contains("Needs attention"))
    }

    @Test fun theEmptyTextNamesTheSpan() {
        assertEquals("Nothing ran in the last 24 hours", TimelineRules.emptyText(24 * hour))
        assertEquals("Nothing ran in the last 3 days", TimelineRules.emptyText(72 * hour))
    }

    @Test fun theFilterIsKeptAndShowAllResetsIt() {
        val m = MonitorModel()
        assertEquals(setOf("proposed", "deferred"), m.timelineHidden)
        m.toggleTimelineState("queued")
        m.toggleTimelineState("proposed")
        assertEquals(setOf("deferred", "queued"), m.timelineHidden)
        m.showAllTimelineStates()
        assertEquals(TimelineGeometry.barStates.toSet(), m.timelineVisible)
        assertEquals(TimelineRules.DEFAULT_SPAN_MS, m.timelineSpanMs)
        assertEquals("mason://timeline", Page.Timeline.url)
        assertEquals(Page.Timeline, Page.from("mason://timeline"))
    }
}
