// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.MINI_GRAPH_HEIGHT
import mason.android.ui.openGraphCard
import mason.monitor.Page
import mason.monitor.TaskCardSize
import mason.monitor.TaskGraphGeometry
import mason.v1.GraphNode
import mason.v1.TaskGraphView
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #2334: Home's mini graph draws xs cards in a fixed-height area; a card tap opens its task. */
class MiniGraphTest {
    private val view = TaskGraphView(nodes = listOf(GraphNode(id = 7, slot = 0, lane = 0), GraphNode(id = 8, slot = 1, lane = 1)))

    @Test fun miniGraphDrawsXsCardsThatFitTheFixedHeight() {
        val geo = TaskGraphGeometry.of(view, 0.75, false, 1.0, TaskCardSize.XS)
        assertEquals(TaskCardSize.XS.width, geo.cardWidth)
        assertEquals(TaskCardSize.XS.height, geo.cardHeight)
        assertEquals(180, MINI_GRAPH_HEIGHT)
        for (n in view.nodes) assertTrue(geo.cardRect(n).maxY <= MINI_GRAPH_HEIGHT)
    }

    @Test fun tappingAMiniCardOpensThatTask() {
        val opened = mutableListOf<Page>()
        openGraphCard(8, opened::add)
        assertEquals(listOf<Page>(Page.Task(8)), opened)
    }
}
