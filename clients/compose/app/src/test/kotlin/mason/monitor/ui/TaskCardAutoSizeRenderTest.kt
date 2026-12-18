// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.TaskRow
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #2990: the Auto card grid drawn offscreen in a given space. */
@OptIn(ExperimentalTestApi::class)
class TaskCardAutoSizeRenderTest {
    @Test fun autoGridFillsTheGivenSpace() = runComposeUiTest {
        val m = MonitorModel(MemoryPreferences())
        val rows = (1..6L).map { TaskRow(id = it, key = "#$it", title = "Task $it", state = "queued") }
        val view = TaskCardGrid.sectionView("queued")
        val expected = TaskCardGrid.autoSize(rows.size, 900.0, 500.0)
        assertTrue(expected > TaskCardGrid.SECTION_DEFAULT)
        setContent {
            CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0), LocalCardPageHeight provides 500.0) {
                Box(Modifier.width(900.dp)) {
                    StageCardGrid(rows, m, view, TaskCardGrid.SECTION_DEFAULT) { r, size ->
                        Box(Modifier.testTag("auto:${r.id}")) { Text("#${r.id} ${size.name}") }
                    }
                }
            }
        }
        onNodeWithTag("auto:1").assertExists()
        assertEquals(expected, m.taskCardShownSize(view, autoDefault = true))
    }
}
