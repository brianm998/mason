// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CommandResult
import mason.v1.OwnerMessage
import mason.v1.ServerMessage
import mason.v1.SessionUpdate
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** The New Project wizard's state (#2119), driven with the daemon's answers as fixtures (the Swift tests' fixtures). */
class NewProjectTest {
    companion object {
        const val SHOW = """
        {"session":{"id":7,"kind":"newproject"},"ready":true,"blocked":null,
         "brief":{"name":"Trail","summary":"A hiking log","platforms":["iOS","Android"],"host":"local","private":true,"_assessment":{}},
         "assessment":{"placement":"favor-local","blocking":false,"machines":[
           {"machine":"coordinator","verdict":"can_build_and_test","why":"Xcode 17 is here"},
           {"machine":"marmot","verdict":"can_build","why":"no simulator","missing":[{"what":"iOS runtime","how":"install it in Xcode"}]}]}}"""

        fun steps(checkStatus: String? = null, state: String = "pending", passed: Boolean = false, version: Int = 1): String {
            var step = """{"n":1,"step":{"host":"coordinator","run":"touch ~/.config/mason/tokens/gh","why":"token","url":"https://github.com/settings/tokens","check":"file:~/.config/mason/tokens/gh"},"state":"$state","note":"","passed":$passed"""
            if (checkStatus != null) step += ""","check":{"status":"$checkStatus","text":"no such file"}"""
            step += "}"
            return """{"version":$version,"why":"before Create","steps":[$step],"blocking":[]}"""
        }

        const val TASKS = """
        {"version":2,"project":null,"proof_task":null,"tasks":[
          {"key":"a","title":"Skeleton","body":"b1","after":[],"priority":"normal"},
          {"key":"b","title":"Login","body":"b2","after":["a"],"priority":"normal"},
          {"key":"c","title":"Profile","body":"b3","after":["b"],"priority":"low","filed":41}]}"""
    }

    @Test fun showDecodesBriefAssessmentAndReadiness() {
        val s = NewProjectState().applyShow(SHOW)
        assertEquals(7L, s.session)
        assertTrue(s.ready)
        assertEquals(listOf("name", "summary", "platforms", "host", "private"), s.brief.fields.map { it.key })
        assertEquals("iOS, Android", s.brief.fields[2].value)
        assertEquals("yes", s.brief.fields[4].value)
        val m = s.assessment!!.machines
        assertEquals(listOf(MachineVerdict.BUILDS_AND_TESTS, MachineVerdict.BUILDS_ONLY), m.map { it.verdict })
        assertEquals(listOf(MissingItem("iOS runtime", "install it in Xcode")), m[1].missing)
        assertFalse(s.blocked)
    }

    @Test fun stepsDecodeWithTheCheckResult() {
        val s = NewProjectSteps.parse(steps("failed", "done"))!!
        assertEquals("https://github.com/settings/tokens", s.steps[0].url)
        assertEquals("failed: no such file", s.steps[0].checkWords)
        assertEquals(1, s.failed)
        assertEquals(1, s.blocking.size)
        assertEquals("can't verify: no such file", NewProjectSteps.parse(steps("unknown", "done", true))!!.steps[0].checkWords)
        assertNull(NewProjectSteps.parse(steps())!!.steps[0].checkWords)
    }

    @Test fun tasksDecodeWithDependencyDepth() {
        val t = NewProjectTasks.parse(TASKS)!!
        assertEquals(listOf(0, 1, 2), t.tasks.map { t.depth(it) })
        assertEquals(41L, t.tasks[2].filed)
        assertFalse(t.allFiled)
    }

    @Test fun createdDecodes() {
        val c = NewProjectCreated.parse("""{"project":"trail","dir":"/r/trail","url":"https://github.com/o/trail","warnings":["w"],"proof_task":9}""")!!
        assertEquals("trail", c.project)
        assertEquals("https://github.com/o/trail", c.url)
        assertEquals(9L, c.proofTask)
        assertNull(NewProjectCreated.parse("{}"))
    }

    private fun notice(what: String, meta: Map<String, Any?>, text: String = "") =
        ChatMessage.from(mapOf("id" to 1, "role" to "tool", "kind" to "notice", "text" to text, "meta" to (meta + ("what" to what))))

    @Test fun sessionNoticesDecode() {
        var s = NewProjectState()
        s = s.applyNotices(listOf(notice("brief", mapOf("brief" to mapOf("name" to "Trail"), "ready" to false)))).first
        assertEquals("Trail", s.brief.fields.first().value)
        assertFalse(s.ready)
        s = s.applyNotices(listOf(notice("ready", mapOf("summary" to "x")))).first
        assertTrue(s.ready)
        val blocking = mapOf(
            "assessment" to mapOf("blocking" to true, "placement" to "local", "machines" to listOf(mapOf("machine" to "coordinator", "verdict" to "cannot", "why" to "no Xcode"))),
            "reason" to "no machine can test it",
        )
        s = s.applyNotices(listOf(notice("assessment", blocking))).first
        assertTrue(s.blocked)
        assertEquals("no machine can test it", s.blockedReason)
        assertEquals(MachineVerdict.CANNOT, s.assessment?.machines?.first()?.verdict)
        assertEquals(NewProjectRefresh(steps = true), s.applyNotices(listOf(notice("steps", mapOf("version" to 2)))).second)
        assertEquals(NewProjectRefresh(steps = true), s.applyNotices(listOf(notice("step_check_failed", mapOf("step" to 1)))).second)
        assertEquals(NewProjectRefresh(tasks = true), s.applyNotices(listOf(notice("tasks", mapOf("version" to 1)))).second)
        s = s.copy(creating = true).applyNotices(listOf(notice("creating_repo", mapOf("host" to "github"), "Creating the repository"))).first
        assertEquals(listOf("Creating the repository"), s.progress)
        s = s.applyNotices(listOf(notice("create_failed", mapOf("error" to "boom")))).first
        assertFalse(s.creating)
        assertEquals("boom", s.error)
    }

    @Test fun aPushedUpdateCarriesTheNoticeMetaAsAString() {
        val m = ChatMessage.from(OwnerMessage(id = 3, role = "tool", kind = "notice", meta = """{"what":"ready","brief":{"name":"Trail"}}"""))
        assertEquals("ready", m.what)
        val s = NewProjectState().applyNotices(listOf(m)).first
        assertTrue(s.ready)
        assertEquals("Trail", s.brief.fields.single().value)
    }

    @Test fun revisedStepsAreMarked() {
        var s = NewProjectState().applySteps(NewProjectSteps.parse(steps(version = 1))!!)
        assertFalse(s.stepsRevised)
        s = s.applySteps(NewProjectSteps.parse(steps(version = 2))!!)
        assertTrue(s.stepsRevised)
    }

    /** Create enablement: not ready, blocking, failed check, all passed. */
    @Test fun createEnablementTable() {
        fun step(check: String, passed: Boolean) = NewProjectStep(n = 1, check = check, passed = passed)
        data class Row(val name: String, val ready: Boolean, val blocked: Boolean, val steps: List<NewProjectStep>, val want: Boolean)
        val table = listOf(
            Row("not ready", false, false, emptyList(), false),
            Row("blocking assessment", true, true, emptyList(), false),
            Row("failed check", true, false, listOf(step("file:x", false)), false),
            Row("all passed", true, false, listOf(step("file:x", true)), true),
            Row("no steps", true, false, emptyList(), true),
            Row("a step with no check never holds it up", true, false, listOf(step("", false)), true),
        )
        for (r in table) {
            assertEquals(r.want, NewProjectRules.canCreate(r.ready, r.blocked, r.steps), r.name)
            assertEquals(r.want, NewProjectRules.whyNotCreate(r.ready, r.blocked, r.steps) == null, r.name)
        }
        assertEquals("Waiting for you to confirm the brief in the chat.", NewProjectRules.whyNotCreate(false, false, emptyList()))
        assertTrue(NewProjectRules.createReasonNeedsOwner(false, false, emptyList()))
        assertTrue(NewProjectRules.createReasonNeedsOwner(true, false, listOf(step("file:x", false))))
        assertFalse(NewProjectRules.createReasonNeedsOwner(false, true, emptyList()))
        assertFalse(NewProjectRules.createReasonNeedsOwner(true, false, emptyList()))
        assertFalse(NewProjectRules.canCreate(true, false, emptyList(), creating = true))
        assertFalse(NewProjectRules.canCreate(true, false, emptyList(), created = true))
    }

    @Test fun approveBodyHasTheSelectedKeysInOrder() {
        var s = NewProjectState().applyTasks(NewProjectTasks.parse(TASKS)!!)
        assertEquals("{}", s.approveBody)
        s = s.toggleSelected("b").toggleSelected("a")
        assertEquals("""{"keys":["a","b"]}""", s.approveBody)
    }

    // ---- through the model ----

    private class Fake {
        val sent = mutableListOf<mason.v1.Command>()
        val model = MonitorModel().also { it.isOwner = true; it.sender = { c -> sent += c } }
        fun reply(id: String, json: String, ok: Boolean = true, error: String = "") =
            model.apply(ServerMessage(result = CommandResult(id = id, ok = ok, json = json, error = error)))
        val paths get() = sent.mapNotNull { it.raw?.path }
    }

    @Test fun startOpensTheSessionAndFetchesEverything() {
        val f = Fake()
        f.model.startNewProject("a hiking log")
        assertEquals("/newproject", f.sent.last().raw!!.path)
        assertTrue(f.sent.last().raw!!.json.contains("hiking"))
        f.reply("np-open", """{"session":{"id":7}}""")
        assertEquals(7L, f.model.newProject?.session)
        assertEquals(7L, f.model.ownerSessionDialog)
        assertTrue("/newproject/7" in f.paths)
        assertTrue("/newproject/7/steps" in f.paths)
        assertTrue("/newproject/7/tasks" in f.paths)
        f.reply("np-show", SHOW)
        f.reply("np-steps", steps("ok", "done", true))
        assertTrue(f.model.newProject!!.canCreate)
        f.model.createNewProject()
        assertEquals("/newproject/7/create", f.sent.last().raw!!.path)
        f.reply("np-create", """{"project":"trail","dir":"/r/trail"}""")
        assertEquals("trail", f.model.newProject?.created?.project)
        f.model.openNewProjectCreated()
        assertEquals("trail", f.model.project)
    }

    @Test fun aViewerCannotStart() {
        val m = MonitorModel()
        m.startNewProject()
        assertNull(m.newProject)
    }

    @Test fun aSessionUpdateNoticeReFetchesTheSteps() {
        val f = Fake()
        f.model.resumeNewProject(7)
        val before = f.paths.size
        f.model.apply(ServerMessage(session_update = SessionUpdate(session = 7, messages = listOf(
            OwnerMessage(id = 5, role = "tool", kind = "notice", meta = """{"what":"steps","version":2}"""),
        ))))
        assertEquals("/newproject/7/steps", f.paths.drop(before).single())
    }

    @Test fun aMarkedStepIsSentAndAFailedCreateShowsTheDaemonsWords() {
        val f = Fake()
        f.model.resumeNewProject(7)
        f.model.markNewProjectStep(1, "done")
        assertEquals("/newproject/7/steps/1", f.sent.last().raw!!.path)
        f.reply("np-step:1", steps("failed", "done"))
        assertEquals(1, f.model.newProject?.steps?.failed)
        f.reply("np-show", SHOW)
        f.reply("np-create", """{"error":"setup steps not done"}""", ok = false, error = "409")
        assertEquals("setup steps not done", f.model.newProject?.error)
    }

    @Test fun approveSendsTheSelectionOrAll() {
        val f = Fake()
        f.model.resumeNewProject(7)
        f.reply("np-show", SHOW)
        f.reply("np-tasks", TASKS)
        f.reply("np-create", """{"project":"trail","dir":"/r/trail"}""")
        f.model.selectStarterTask("b")
        f.model.approveStarterTasks()
        assertEquals("""{"keys":["b"]}""", f.sent.last().raw!!.json)
        f.reply("np-approve", """{"filed":[{"task":50}]}""")
        assertEquals(listOf(50L), f.model.newProject?.approved)
        f.model.selectStarterTask("a")
        f.model.approveStarterTasks(all = true)
        assertEquals("{}", f.sent.last().raw!!.json)
    }

    @Test fun closingTheWindowKeepsTheSession() {
        val f = Fake()
        f.model.resumeNewProject(7)
        assertTrue(f.model.newProjectWindow)
        f.model.closeNewProjectWindow()
        assertNotNull(f.model.newProject)
        assertEquals(7L, f.model.ownerSessionDialog)
    }

    @Test fun setupLabelCountsOpenSteps() {
        fun steps(vararg passed: Boolean) = NewProjectSteps(steps = passed.mapIndexed { i, p -> NewProjectStep(n = i + 1, passed = p) })
        assertEquals("2 steps for you", steps(false, false).label)
        assertEquals("1 step for you", steps(true, false).label)
        assertEquals("All 2 steps done", steps(true, true).label)
        assertEquals("Step done", steps(true).label)
        assertFalse(steps(true, true).label.contains("for you"))
    }

    // ---- design mode ----

    private fun designShow(specState: String = "draft", extra: String = "") =
        """{"session":{"id":7},"ready":true,"mode":"design","brief":{"name":"Trail"},"spec":{"state":"$specState","problems":["no milestones"]}$extra}"""

    @Test fun startSendsTheModeAndASkeletonSendsNoPrompt() {
        val f = Fake()
        f.model.startNewProject("a hiking log\n\nwith maps", NewProjectMode.DESIGN)
        val body = f.sent.last().raw!!.json
        assertTrue(body.contains("\"mode\":\"design\""), body)
        assertTrue(body.contains("hiking log"), body)
        assertEquals(NewProjectMode.DESIGN, f.model.newProject?.mode)
        val g = Fake()
        g.model.startNewProject("", NewProjectMode.SKELETON)
        assertTrue(g.sent.last().raw!!.json.contains("\"mode\":\"skeleton\""))
        assertFalse(g.sent.last().raw!!.json.contains("prompt"))
    }

    @Test fun startIsRefusedForAnEmptyDesignPrompt() {
        assertFalse(NewProjectRules.canStart(NewProjectMode.DESIGN, "  \n "))
        assertTrue(NewProjectRules.canStart(NewProjectMode.DESIGN, "x"))
        assertTrue(NewProjectRules.canStart(NewProjectMode.SKELETON, ""))
        val f = Fake()
        f.model.startNewProject("   ", NewProjectMode.DESIGN)
        assertTrue(f.sent.isEmpty())
        assertNull(f.model.newProject)
    }

    @Test fun specStatesDecodeToSectionContent() {
        val draft = NewProjectSpec.parse("""{"state":"draft","problems":["a","b"]}""")!!
        assertEquals(listOf("a", "b"), draft.shownProblems)
        assertFalse(draft.canApprove)
        assertEquals("Draft", NewProjectWords.specState(draft.state))
        val proposed = NewProjectSpec.parse("""{"state":"proposed","text":"# Trail","problems":["old"]}""")!!
        assertTrue(proposed.canApprove)
        assertTrue(proposed.shownProblems.isEmpty())
        assertEquals("Ready for your review", NewProjectWords.specState(proposed.state))
        val approved = NewProjectSpec.parse("""{"state":"approved"}""")!!
        assertTrue(approved.approved)
        assertFalse(approved.canApprove)
        assertEquals("Approved", NewProjectWords.specState(approved.state))
        val stuck = NewProjectSpec.parse("""{"state":"blocked","why":"needs a decision"}""")!!
        assertEquals("needs a decision", stuck.why)
        assertEquals("Stuck", NewProjectWords.specState(stuck.state))
        assertNull(NewProjectSpec.parse("""{"state":"blocked","why":""}""")!!.why)
    }

    @Test fun createWaitsForTheApprovedSpecOnlyInDesignMode() {
        val design = NewProjectState(session = 7).applyShow(designShow())
        assertTrue(design.isDesign)
        assertEquals("Approve the specification first", design.createDisabledReason)
        assertFalse(design.canCreate)
        val approved = design.applySpec("""{"state":"approved"}""")
        assertNull(approved.createDisabledReason)
        assertTrue(approved.canCreate)
        val skeleton = NewProjectState(session = 7).applyShow(SHOW)
        assertFalse(skeleton.isDesign)
        assertNull(skeleton.createDisabledReason)
    }

    @Test fun showKeepsTheFetchedSpecTextWhileTheStateAgrees() {
        val s = NewProjectState(session = 7).applyShow(designShow("proposed")).applySpec("""{"state":"proposed","text":"# Trail"}""")
        assertEquals("# Trail", s.applyShow(designShow("proposed")).spec?.text)
        assertNull(s.applyShow(designShow("approved")).spec?.text)
        assertNull(s.applyShow(SHOW).spec)
    }

    @Test fun specButtonsFollowTheState() {
        val proposed = NewProjectState(session = 7).applyShow(designShow("proposed"))
        assertTrue(proposed.canApproveSpec)
        assertTrue(proposed.canFallBack)
        assertTrue(proposed.canCancel)
        assertFalse(proposed.copy(created = NewProjectCreated("trail")).canFallBack)
        assertFalse(NewProjectState(session = 7).applyShow(designShow("draft")).canApproveSpec)
        assertFalse(NewProjectState(session = 7).applyShow(SHOW).canFallBack)
        assertFalse(NewProjectState(session = 7).applyShow(SHOW).canCancel)
    }

    @Test fun approveFallbackAndCancelCallTheirEndpoints() {
        val f = Fake()
        f.model.startNewProject("idea", NewProjectMode.DESIGN)
        f.reply("np-open", """{"session":{"id":7}}""")
        f.reply("np-show", designShow("proposed"))
        assertTrue("/newproject/7/spec" in f.paths)
        f.reply("np-spec", """{"state":"proposed","text":"# Trail"}""")
        f.model.approveNewProjectSpec()
        assertEquals("/newproject/7/spec/approve", f.sent.last().raw!!.path)
        f.reply("np-spec-approve", "{}")
        f.reply("np-spec", """{"state":"approved"}""")
        assertTrue(f.model.newProject!!.spec!!.approved)
        f.model.fallBackNewProject()
        assertEquals("/newproject/7/fallback", f.sent.last().raw!!.path)
        f.reply("np-fallback", "{}")
        assertEquals(NewProjectMode.SKELETON, f.model.newProject?.mode)
        assertNull(f.model.newProject?.spec)
        // Cancel is offered in design mode only: put one back.
        f.reply("np-show", designShow("draft"))
        f.model.cancelNewProject()
        assertEquals("/sessions/7/end", f.sent.last().raw!!.path)
        assertNull(f.model.newProject)
        assertFalse(f.model.newProjectWindow)
    }

    @Test fun specAndPlanNoticesAskForTheirRefetch() {
        val s = NewProjectState(session = 7).applyShow(designShow())
        val (_, r) = s.applyNotices(listOf(notice("spec_approved", emptyMap())))
        assertTrue(r.show && r.spec && !r.plan)
        val (_, p) = s.applyNotices(listOf(notice("plan_failed", emptyMap())))
        assertTrue(p.show && p.plan && !p.spec)
        val (fb, _) = s.applyNotices(listOf(notice("fallback", emptyMap())))
        assertEquals(NewProjectMode.SKELETON, fb.mode)
        val (reg, rr) = s.applyNotices(listOf(notice("registered", emptyMap(), "Registered trail")))
        assertTrue(rr.plan)
        assertEquals(listOf("Registered trail"), reg.progress)
    }

    @Test fun planGroupsTasksByMilestoneAndCountsLanded() {
        val plan = NewProjectPlan.parse(
            """{"session":9,"state":"filed","tasks":[
              {"id":12,"title":"b","milestone":2,"state":"developing"},
              {"id":10,"title":"a","milestone":1,"state":"landed"},
              {"id":11,"title":"c","milestone":1,"state":"developing"},
              {"id":13,"title":"d"}]}""",
        )!!
        assertEquals(listOf(1L, 2L), plan.milestones.map { it.number })
        assertEquals(listOf(10L, 11L, 13L), plan.milestones[0].tasks.map { it.id })
        assertEquals("Milestone 1: 1 of 3 landed", plan.firstIteration!!.label)
        assertEquals(9L, plan.session)
        assertFalse(plan.failed)
        assertTrue(NewProjectPlan().planning)
        val failed = NewProjectPlan.parse("""{"state":"failed","why":"no tasks"}""")!!
        assertTrue(failed.failed)
        assertEquals("no tasks", failed.why)
        assertNull(NewProjectPlan().firstIteration)
    }

    @Test fun createFetchesThePlanAndRetrySendsItsEndpoint() {
        val f = Fake()
        f.model.startNewProject("idea", NewProjectMode.DESIGN)
        f.reply("np-open", """{"session":{"id":7}}""")
        f.reply("np-show", designShow("approved"))
        f.reply("np-spec", """{"state":"approved"}""")
        f.reply("np-steps", """{"version":1,"steps":[]}""")
        f.model.createNewProject()
        f.reply("np-create", """{"project":"trail","dir":"/r/trail"}""")
        assertTrue("/projects/trail/plan" in f.paths)
        assertTrue(f.model.newProject!!.showsPlan)
        f.reply("np-plan", """{"session":9,"state":"failed","why":"boom"}""")
        assertTrue(f.model.newProject!!.canRetryPlan)
        f.model.retryNewProjectPlan()
        assertEquals("/newproject/7/plan/retry", f.sent.last().raw!!.path)
        assertTrue(f.model.newProject!!.planRetrying)
        f.model.openNewProjectPlanChat()
        assertEquals(9L, f.model.ownerSessionDialog)
    }
}
