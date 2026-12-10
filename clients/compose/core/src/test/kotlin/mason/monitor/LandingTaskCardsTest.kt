// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchLine
import mason.v1.BatchMember
import mason.v1.PlannedGroup
import mason.v1.ProjectLanding
import mason.v1.TaskLanding
import mason.v1.TaskRow
import kotlin.test.Test
import kotlin.test.assertEquals

/** Task #2223 (Compose port of #2220): the Landing task card's size from width, its content and extras. Pure. */
class LandingTaskCardsTest {
    @Test
    fun taskCardSizeChangesAtEachThreshold() {
        assertEquals(TaskCardSize.M, LandingCards.taskCardSize(100.0))
        assertEquals(TaskCardSize.M, LandingCards.taskCardSize(259.0))
        assertEquals(TaskCardSize.L, LandingCards.taskCardSize(260.0))
        assertEquals(TaskCardSize.L, LandingCards.taskCardSize(339.0))
        assertEquals(TaskCardSize.XL, LandingCards.taskCardSize(340.0))
        assertEquals(TaskCardSize.XL, LandingCards.taskCardSize(439.0))
        assertEquals(TaskCardSize.XXL, LandingCards.taskCardSize(440.0))
        assertEquals(TaskCardSize.XXL, LandingCards.taskCardSize(900.0))
        assertEquals(TaskCardSize.M, LandingCards.taskCardSize(Double.NaN))
    }

    @Test
    fun innerWidthTakesTheCardPaddingOffTwice() {
        assertEquals(284.0, LandingCards.innerWidth(300.0, 8.0))
        assertEquals(0.0, LandingCards.innerWidth(10.0, 8.0))
    }

    @Test
    fun anItemWithoutARowStillMakesACard() {
        val i = TaskLanding(task = 7, key = "#7", title = "Seven", status = "queued")
        var c = LandingCards.taskContent(i)
        assertEquals(7L, c.id)
        assertEquals("#7", c.key)
        assertEquals("Seven", c.title)
        assertEquals("waiting", c.status)
        c = LandingCards.taskContent(i.copy(status = "in_batch"))
        assertEquals("running", c.status)
        assertEquals("#9", LandingCards.taskContent(TaskLanding(task = 9)).key, "an item with only an id still has a key")
    }

    @Test
    fun theRowWinsOverTheItemsOwnFields() {
        val i = TaskLanding(
            task = 7, key = "#7", title = "item title", status = "queued",
            row = TaskRow(id = 7, key = "#7", title = "row title", state = "developing", project = "web"),
        )
        val c = LandingCards.taskContent(i)
        assertEquals("row title", c.title)
        assertEquals("running", c.status)
        assertEquals("web", c.project)
    }

    @Test
    fun extrasSayStandingOrPlaceAndWhy() {
        val i = TaskLanding(status = "in_batch", standing = "verifying")
        assertEquals("verifying", LandingCards.extras(i))
        val q = TaskLanding(status = "queued", position = 2, why = "behind 1 batch")
        assertEquals("queued #2, behind 1 batch", LandingCards.extras(q))
        assertEquals("queued #2", LandingCards.extras(q.copy(why = "")))
        assertEquals("", LandingCards.extras(TaskLanding(status = "queued")))
    }

    @Test
    fun membersComeFromTheBatchWithTheirStandingAndAMissingItemStillCounts() {
        val c = ProjectLanding(
            project = "web",
            items = listOf(TaskLanding(task = 1, key = "#1", title = "one", status = "in_batch", batch = 3)),
        )
        val b = BatchLine(id = 3, running = true, members = listOf(BatchMember(task = 1, standing = "verifying"), BatchMember(task = 2)))
        val m = LandingCards.members(c, b)
        assertEquals(listOf(1L, 2L), m.map { it.task })
        assertEquals("verifying", m[0].standing)
        assertEquals("#2", m[1].key)
        assertEquals("web", m[1].project)
        assertEquals(listOf(1L), LandingCards.members(c, b.copy(members = emptyList())).map { it.task }, "an older daemon: the items in the batch")
    }

    @Test
    fun theQueueIsTheQueuedTasksInNoPlannedGroupInQueueOrder() {
        val c = ProjectLanding(
            project = "web",
            items = listOf(
                TaskLanding(task = 1, status = "in_batch", batch = 3),
                TaskLanding(task = 4, status = "queued", position = 2),
                TaskLanding(task = 5, status = "queued", position = 1),
                TaskLanding(task = 6, status = "queued", position = 3),
            ),
            planned = listOf(PlannedGroup(ordinal = 1, tasks = listOf(6))),
        )
        assertEquals(listOf(5L, 4L), LandingCards.unplanned(c).map { it.task })
    }
}
