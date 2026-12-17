// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.phoneBandLabels
import mason.android.ui.phoneGroupLabels
import mason.monitor.GraphLayoutChoice
import mason.monitor.MemoryPreferences
import mason.monitor.MonitorConnection
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.v1.GraphBand
import mason.v1.GraphGroup
import mason.v1.GraphNode
import mason.v1.TaskGraphView
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #2758: the phone graph draws the board's group labels (no band labels) and the layout choice reaches the subscription. */
class PhoneGraphBoardTest {
    private val board = TaskGraphView(
        nodes = listOf(GraphNode(id = 1, slot = 0, lane = 0), GraphNode(id = 2, slot = 0, lane = 1)),
        groups = listOf(
            GraphGroup(label = "#1 · 2", first_lane = 0, last_lane = 0, count = 2, kind = "cluster"),
            GraphGroup(label = "mason", first_lane = 1, last_lane = 1, count = 1, kind = "pool"),
        ),
        layout = "board",
    )

    @Test fun aBoardViewYieldsGroupLabelsAndNoBandLabels() {
        assertEquals(listOf("#1 · 2", "No dependencies · mason"), phoneGroupLabels(board))
        assertTrue(phoneBandLabels(board).isEmpty())
    }

    @Test fun aTimelineViewYieldsBandLabelsAndNoGroupLabels() {
        val t = TaskGraphView(bands = listOf(GraphBand(priority = "high", count = 3)))
        assertEquals(listOf("High 3"), phoneBandLabels(t))
        assertTrue(phoneGroupLabels(t).isEmpty())
    }

    @Test fun theLayoutChoiceReachesTheSubscription() {
        val m = MonitorModel(MemoryPreferences())
        m.go(Page.Graph)
        assertEquals("auto", MonitorConnection.subscribeMessage(m).subscribe!!.graph_layout)
        m.pickGraphLayout(GraphLayoutChoice.Board)
        assertEquals("board", MonitorConnection.subscribeMessage(m).subscribe!!.graph_layout)
        m.go(Page.Home)
        assertEquals("", MonitorConnection.subscribeMessage(m).subscribe!!.graph_layout)
    }
}
