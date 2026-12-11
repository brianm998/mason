// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.TaskRow
import kotlin.test.*

/** Task #2221 (the Compose side of the Swift SidebarCardContentTests, #2218): a sidebar card keeps every piece a row showed. */
class SidebarCardTest {
    private fun fullRow() = TaskRow(
        id = 4321, key = "#4321", title = "Make the sidebar rows cards", project = "mason",
        state = "proposed", in_state_ms = 61_000, typical = "usually 5 to 8 min", display = "deep (Opus)", model = "opus",
        run_on_override = "marmot", account = "main", proposal = "agent · pipeline",
        issue = 12, issue_url = "https://example.com/12", blockers = listOf(3, 4), allowed_actions = listOf("approve"),
    )

    @Test fun aFullRowKeepsEveryPieceOnTheCard() {
        val r = fullRow()
        val p = SidebarCard.pieces(r, accounts = 2, canAct = true)
        assertEquals(listOf("#4321", "Make the sidebar rows cards"), listOf(p.key, p.title))
        assertEquals("mason, ${QueueWait.line(r)}", p.waitLine)
        assertEquals("runs on marmot", p.runOn)
        assertEquals("agent · pipeline", p.proposal)
        assertEquals("usually 5 to 8 min", p.typical)
        assertEquals("deep (Opus)", p.model, "the display name wins over the model, as on the row")
        assertEquals("main", p.account)
        assertEquals(12L, p.issue)
        assertEquals("https://example.com/12", p.issueUrl)
        assertTrue(p.canApprove)
        assertEquals(listOf(3L, 4L), p.blockers)
    }

    @Test fun piecesTheRowLeftOutStayOut() {
        val r = fullRow().copy(display = "", model = "", typical = "", proposal = "", run_on_override = "")
        val p = SidebarCard.pieces(r, accounts = 1, canAct = false)
        assertNull(p.model)
        assertNull(p.typical)
        assertNull(p.proposal)
        assertNull(p.runOn)
        assertNull(p.account, "one account: nothing to tell apart")
        assertFalse(p.canApprove, "no Approve without the right to act")
        assertEquals("opus", SidebarCard.pieces(fullRow().copy(display = ""), 1, true).model)
        assertFalse(SidebarCard.pieces(fullRow().copy(state = "queued"), 1, true).canApprove)
    }

    @Test fun theCardColourFollowsTheRowsState() {
        assertEquals("running", TaskCardContent.of(fullRow().copy(state = "developing")).status)
        assertEquals("problem", TaskCardContent.of(fullRow().copy(state = "failed")).status)
        assertEquals("waiting", TaskCardContent.of(fullRow().copy(state = "queued")).status)
        assertEquals("done", TaskCardContent.of(fullRow().copy(state = "landed")).status)
    }

    @Test fun theMetaLineGivesWayModelFirstThenTheUsualTime() {
        fun at(w: Double) = MetaFit.choose(w, spacing = 8.0, duration = 40.0, typical = 60.0, model = 80.0, account = 30.0, icon = 16.0)
        // All five: 40 + 60 + 80 + 30 + 16 + 4 gaps of 8 = 258.
        assertEquals(MetaFit.ALL, at(258.0))
        assertEquals(MetaFit.NO_MODEL, at(257.0))
        assertEquals(MetaFit.NO_MODEL, at(170.0))
        assertEquals(MetaFit.NO_TYPICAL, at(169.0))
        assertEquals(MetaFit.NO_TYPICAL, at(102.0))
        assertEquals(MetaFit.WRAPPED, at(101.0))
        assertTrue(MetaFit.ALL.showsModel && MetaFit.ALL.showsTypical)
        assertTrue(!MetaFit.NO_MODEL.showsModel && MetaFit.NO_MODEL.showsTypical)
        assertTrue(!MetaFit.NO_TYPICAL.showsTypical && !MetaFit.WRAPPED.showsTypical)
    }

    @Test fun absentPiecesTakeNoRoom() {
        assertEquals(MetaFit.ALL, MetaFit.choose(64.0, 8.0, duration = 40.0, typical = null, model = null, account = null, icon = 16.0))
        assertEquals(MetaFit.NO_MODEL, MetaFit.choose(132.0, 8.0, duration = 40.0, typical = 60.0, model = 80.0, account = null, icon = 16.0))
    }

    @Test fun theGapAndTheRingAreFixed() {
        assertEquals(6.0, SidebarCard.GAP)
        assertEquals(2.0, SidebarCard.RING)
    }
}
