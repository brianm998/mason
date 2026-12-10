// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performMouseInput
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.*
import mason.v1.GraphNode
import mason.v1.GraphZone
import mason.v1.TaskBadge
import mason.v1.TaskGraphView
import kotlin.test.Test
import kotlin.test.assertTrue

/** #2210: the health badge on a graph card, rendered offscreen from a fixed view. */
@OptIn(ExperimentalTestApi::class)
class TaskBadgeUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun node(id: Long, slot: Int, badge: TaskBadge?) =
        GraphNode(id = id, key = "#$id", title = "Task $id", slot = slot, lane = 0, status = "running", status_text = "text $id", badge = badge)

    private fun view() = TaskGraphView(
        nodes = listOf(
            node(1, 0, TaskBadge(kind = "quiet", level = "warn", text = "No output for 14 min", detail = "Usually 3 min")),
            node(2, 1, TaskBadge(kind = "needs_you", level = "act", text = "Needs you")),
            node(3, 2, TaskBadge(kind = "held", level = "info", text = "Held")),
            node(4, 3, TaskBadge(kind = "slow", level = "warn", text = "Slow", also = listOf("quiet"))),
            node(5, 4, null),
        ),
        zones = listOf(GraphZone("Developing", 0, 4, 5, "developing")),
    )

    private fun close(a: Color, b: Color) =
        listOf(a.red - b.red, a.green - b.green, a.blue - b.blue).all { kotlin.math.abs(it) < 0.02f }

    /** A pixel of the fill ring above the glyph: 0.33 of the diameter above the centre. */
    private fun androidx.compose.ui.test.ComposeUiTest.fillAt(id: Long): Color {
        val img = onNodeWithTag("graph:card:$id:badge").captureToImage().toPixelMap()
        return img[img.width / 2, (img.height * 0.17f).toInt()]
    }

    @Test fun badgeColourFollowsLevelAndHeldIsNeverAmber() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        assertTrue(close(fillAt(1), theme.slow), "warn is amber")
        assertTrue(close(fillAt(2), theme.attention), "act is red")
        assertTrue(close(fillAt(3), theme.muted), "held is gray")
        assertTrue(!close(fillAt(3), theme.slow))
        assertTrue(close(fillAt(4), theme.slow), "a count badge keeps its level")
    }

    @Test fun noBadgeWhenTheDaemonSentNone() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        onNodeWithTag("graph:card:5").assertExists()
        onNodeWithTag("graph:card:5:badge").assertDoesNotExist()
        onNodeWithTag("graph:card:1:badge").assertExists()
    }

    @Test fun hoverPanelLeadsWithTheBadgeText() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        onNodeWithTag("graph:card:1").performMouseInput { moveTo(center) }
        onNodeWithTag("graph:panel:badge-text").assertTextEquals("No output for 14 min")
        onNodeWithTag("graph:panel:badge-detail").assertTextEquals("Usually 3 min")
    }
}
