// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BatchLine
import mason.v1.ConflictInfo
import mason.v1.TaskLanding
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** #2827: conflict badges, the difficult chip and the plan note, from fixture views. */
class ConflictPlanTest {
    private fun item(vararg c: ConflictInfo, resolved: String = "") =
        TaskLanding(task = 1, conflicts = c.toList(), resolved_ahead = resolved)

    @Test
    fun predictedConflictNamesTheTaskAndFile() {
        val b = ConflictPlan.badges(item(ConflictInfo(with = "#2751", files = listOf("landing.rs"), kind = "predicted", evidence = "trial merge failed")))
        assertEquals("conflicts with #2751 (landing.rs)", b.single().text)
        assertTrue(b.single().detail.contains("trial merge failed"))
    }

    @Test
    fun manyFilesAreCounted() {
        assertEquals("a, b +2", ConflictPlan.filesText(listOf("a", "b", "c", "d")))
        assertEquals("", ConflictPlan.filesText(emptyList()))
    }

    @Test
    fun semanticConflictShowsItsEvidence() {
        assertEquals("breaks literals of Task", ConflictPlan.badges(item(ConflictInfo(with = "#9", kind = "semantic", evidence = "breaks literals of Task"))).single().text)
        assertEquals("semantic conflict with #9", ConflictPlan.badges(item(ConflictInfo(with = "#9", kind = "semantic"))).single().text)
    }

    @Test
    fun resolvedAheadNamesTheCommit() {
        val c = ConflictInfo(with = "base", files = listOf("a.rs"), kind = "resolved")
        assertEquals("resolved ahead", ConflictPlan.badges(item(c)).single().text)
        assertEquals("resolved ahead (abc123)", ConflictPlan.badges(item(c, resolved = "abc123")).single().text)
    }

    @Test
    fun noConflictsNoBadge() = assertTrue(ConflictPlan.badges(TaskLanding()).isEmpty())

    @Test
    fun difficultChipHasTheReason() {
        assertNull(ConflictPlan.difficultChip(TaskLanding()))
        assertEquals("difficult: conflicted in 3 of the last 4 batches", ConflictPlan.difficultChip(TaskLanding(difficult = "conflicted in 3 of the last 4 batches")))
    }

    @Test
    fun batchLineCarriesTheNoteAndHeldOutCount() {
        assertTrue(ConflictPlan.batchLines(BatchLine()).isEmpty())
        val note = "32 tasks with no conflict between them; 5 waiting: #2611 conflicts with #2751"
        assertEquals(listOf("5 held out", note), ConflictPlan.batchLines(BatchLine(plan_note = note, held_out = 5)))
        assertEquals(listOf(note), ConflictPlan.batchLines(BatchLine(plan_note = note)))
    }
}
