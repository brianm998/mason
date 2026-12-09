// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

class IntakeTest {
    private fun cand(project: String, n: Long) =
        IntakeCandidate(project = project, number = n, title = "c$n", reason = "why", outsider = true, created_ms = 1000)

    private fun imported(id: Long, issue: Long, refine: IntakeRefine?, project: String = "web") =
        TaskRow(id = id, project = project, title = "t$id", issue = issue, issue_url = "https://x/$issue", refine = refine)

    private fun model(): MonitorModel {
        val m = MonitorModel()
        m.header = HeaderView(
            candidates = listOf(cand("web", 9), cand("api", 3)),
            pending_issues = listOf(PendingIssue(project = "web", number = 4, title = "p", reason = "blocked")),
        )
        m.sidebar = SidebarView(sections = listOf(SidebarSection(state = "proposed_imports", rows = listOf(
            imported(1, 10, null),
            imported(2, 11, IntakeRefine(marker = "refining")),
            imported(3, 12, IntakeRefine(verdict = "needs_owner", summary = "ask")),
            imported(4, 13, IntakeRefine(verdict = "ready")),
            imported(5, 14, IntakeRefine(verdict = "split", parts = listOf(IntakeSplitPart(title = "a", after = listOf(0))))),
            imported(6, 0, null),
        ))))
        return m
    }

    @Test fun entriesGroupInOrderAndWithinAGroupByProjectThenNumber() {
        val g = model().intakeGroups()
        assertEquals(
            listOf(IntakeGroup.New, IntakeGroup.Proposed, IntakeGroup.Refining, IntakeGroup.NeedsYou, IntakeGroup.Ready, IntakeGroup.Split, IntakeGroup.Blocked),
            g.map { it.first })
        assertEquals(listOf("api" to 3L, "web" to 9L), g[0].second.map { it.project to it.number })
        // A sidebar row that is not an imported issue is not on the page.
        assertEquals(1, g[1].second.size)
        assertEquals(0L, g[0].second[0].task)
        assertEquals(3L, g.first { it.first == IntakeGroup.NeedsYou }.second[0].task)
    }

    @Test fun countsLeaveRefiningOutAndNeedsYouIsCounted() {
        val m = model()
        assertEquals(7, m.intakeCount)
        assertEquals(1, m.intakeNeedsYouCount)
        assertTrue(MonitorModel().intakeGroups().isEmpty())
    }

    @Test fun buttonsFollowTheVerdict() {
        val e = { g: IntakeGroup -> IntakeEntry(g, "p", 1, "t", 1, "") }
        assertEquals(listOf("Enqueue", "Propose", "Dismiss", "Open issue"), Intake.buttons(e(IntakeGroup.New), true))
        assertEquals(listOf("Approve split", "Approve as one", "Reject"), Intake.buttons(e(IntakeGroup.Split), true))
        assertEquals(listOf("Approve as one", "Reject"), Intake.buttons(e(IntakeGroup.Split), false))
        assertEquals(listOf("Open issue"), Intake.buttons(e(IntakeGroup.Blocked), true))
        assertEquals("- a\n- b", Intake.askReporterText(IntakeRefine(questions_for_reporter = listOf("a", "b"))))
    }

    @Test fun eachActionIsOneRequest() {
        val m = MonitorModel()
        val sent = mutableListOf<Raw>()
        m.sender = { c -> c.raw?.let { sent += it } }
        m.intakeTake("web", 9, queued = true)
        m.intakeDismiss("web", 9, "spam")
        m.intakeRefine(5, "  ")
        m.intakeNote(5, "   ", post = false)
        m.intakeNote(5, " hi ", post = true)
        m.intakeApprove(5, explore = false)
        m.intakeApproveSplit(5)
        m.intakeSaveSplit(5, listOf(IntakePartEdit("a", "b", "normal", "t", listOf(0)), IntakePartEdit("c", "", "", "", emptyList(), drop = true)))
        assertEquals(
            listOf("/intake/web/9/take", "/intake/web/9/dismiss", "/tasks/5/refine", "/tasks/5/notes", "/tasks/5/approve", "/tasks/5/approve", "/tasks/5/split"),
            sent.map { it.path })
        assertTrue(sent.all { it.method == "POST" })
        assertEquals("""{"as":"queued"}""", sent[0].json)
        assertEquals("{}", sent[2].json)
        assertEquals(mapOf("text" to "hi", "post" to true), Codec.json(sent[3].json))
        assertEquals("{}", sent[4].json)
        assertEquals(mapOf("split" to true), Codec.json(sent[5].json))
        val parts = Codec.json(sent[6].json)!!["parts"] as List<*>
        assertEquals(2, parts.size)
        assertEquals(true, (parts[1] as Map<*, *>)["drop"])
        assertEquals(null, (parts[0] as Map<*, *>)["drop"])
    }

    @Test fun theIntakePageIsASectionWithAddress() {
        assertEquals(Page.Section("intake"), Page.from("mason://section/intake"))
        assertEquals("Intake", SectionPages.title("intake"))
    }
}
