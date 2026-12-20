// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.monitor.MonitorModel
import mason.monitor.TaskCardContent
import mason.monitor.TaskCardSize
import mason.monitor.TaskPriority
import mason.v1.Command
import mason.v1.TaskRow
import java.io.File
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #3335: the phone shows a task's priority on its cards and page, and changes it from the page. */
class PhonePriorityTest {
    private val screens = File("src/main/kotlin/mason/android/ui/PhoneScreens.kt").readText()
    private val graph = File("src/main/kotlin/mason/android/ui/PhoneGraph.kt").readText()

    @Test fun cardShowsThePriority() {
        val row = TaskRow(id = 7, priority = "high")
        assertEquals("high", TaskCardContent.of(row).priority)
        assertEquals("", TaskPriority.cardWord("normal", TaskCardSize.S))
        assertEquals("Normal", TaskPriority.cardWord("normal", TaskCardSize.M))
        assertEquals("Urgent", TaskPriority.cardWord("urgent", TaskCardSize.S))
        assertEquals("Low", TaskPriority.cardWord("low", TaskCardSize.XXL))
        assertEquals("", TaskPriority.cardWord("high", TaskCardSize.XS))
        assertEquals("●", TaskPriority.mark("high", TaskCardSize.XS))
        assertEquals("", TaskPriority.mark("normal", TaskCardSize.XS))
        assertEquals("priority high", TaskPriority.spoken("high"))
        assertEquals("priority normal", TaskPriority.spoken("normal"))
        assertTrue("TaskPriority.spoken(prio)" in graph && ":priority\"" in graph)
    }

    @Test fun taskPageOffersFourLevelsWhileChangeable() {
        assertEquals(TaskPriority.Row.MENU, TaskPriority.row("normal", canSetPriority = true, isOwner = true))
        assertEquals(listOf("urgent", "high", "normal", "low"), TaskPriority.LEVELS)
        assertEquals(TaskPriority.Row.NONE, TaskPriority.row("", canSetPriority = true, isOwner = true))
        assertEquals(TaskPriority.Row.TEXT, TaskPriority.row("high", canSetPriority = true, isOwner = false))
        assertTrue("ModalBottomSheet" in screens && "TaskPriority.LEVELS" in screens)
    }

    @Test fun taskPageIsTextWhenLanded() {
        assertEquals(TaskPriority.Row.TEXT, TaskPriority.row("low", canSetPriority = false, isOwner = true))
    }

    @Test fun choosingALevelSendsTheCommand() {
        val m = MonitorModel()
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        m.setPriority(7, "urgent")
        val c = sent.single().set_task_priority!!
        assertEquals(7L, c.task)
        assertEquals("urgent", c.priority)
    }
}
