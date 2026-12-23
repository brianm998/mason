// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import mason.v1.CardOption
import mason.v1.CommandResult
import mason.v1.DecisionCard
import mason.v1.OwnerStep
import mason.v1.ServerMessage

/** s1685 in Compose (task 1625): which options open the Instructions dialog, the per-step state machine, ticks across a revision, the `steps_run` sent and the one-line copy. */
class InstructionsTest {
    private fun step(host: String, run: String, dir: String = "") = OwnerStep(host = host, run = run, dir = dir, why = "why", expect_ = "ok")

    private fun card(version: Int = 0, steps: List<OwnerStep>? = null, hash: String = "h1") = DecisionCard(
        ask = "Fix the relay?",
        hash = hash,
        options = listOf(
            CardOption(label = "Restart it", steps_version = version, steps = steps ?: listOf(step("marmot", "unlock"), step("coordinator", "mason node doctor marmot"), step("marmot", "kick"))),
            CardOption(label = "Leave it"),
        ),
    )

    @Test
    fun onlyAnOptionWithStepsOpensTheDialog() {
        val c = card()
        assertTrue(OwnerStepsRules.opensDialog(c.options[0]))
        assertFalse(OwnerStepsRules.opensDialog(c.options[1]))
        assertNotNull(InstructionsState.open(3, c, 0))
        assertNull(InstructionsState.open(3, c, 1))
        assertNull(InstructionsState.open(3, c, 5))
        val m = MonitorModel()
        assertFalse(m.openInstructions(3, c, 1))
        assertNull(m.instructions)
        assertTrue(m.openInstructions(3, c, 0))
        assertEquals(3, m.instructions?.steps?.size)
    }

    @Test
    fun theMarkerNamesTheHostsOnce() {
        val c = card()
        assertEquals(listOf("marmot", "coordinator"), OwnerStepsRules.hosts(c.options[0]))
        assertEquals("needs you on marmot and the coordinator", OwnerStepsRules.marker(c.options[0]))
        assertEquals("needs you on marmot", OwnerStepsRules.marker(card(steps = listOf(step("marmot", "x"))).options[0]))
        assertEquals("needs you on any machine", OwnerStepsRules.marker(card(steps = listOf(step("any", "x"))).options[0]))
        assertNull(OwnerStepsRules.marker(c.options[1]))
        assertEquals("Open instructions: 3 steps on marmot and the coordinator ›", OwnerStepsRules.hint(c.options[0]))
        assertEquals("Open instructions: 1 step on marmot ›", OwnerStepsRules.hint(card(steps = listOf(step("marmot", "x"))).options[0]))
        assertNull(OwnerStepsRules.hint(c.options[1]))
        assertNull(OwnerStepsRules.preview(c.options[1]))
        assertEquals("echo hi", OwnerStepsRules.preview(card(steps = listOf(step("marmot", "echo hi"))).options[0]))
        assertEquals("a".repeat(9) + "…", OwnerStepsRules.preview(card(steps = listOf(step("marmot", "a".repeat(100)))).options[0], max = 10))
    }

    @Test
    fun doneIsEnabledOnceEveryStepIsTickedSkippedOrChanged() {
        var s = InstructionsState.open(3, card(), 0)!!
        assertFalse(s.canSend)
        s = s.set(0, StepStatus.DONE).set(1, StepStatus.SKIPPED)
        assertFalse(s.canSend)
        assertEquals(1, s.remaining)
        s = s.set(2, StepStatus.CHANGED)
        assertTrue(s.canSend)
        // Ticking the same state again clears it.
        s = s.set(2, StepStatus.CHANGED)
        assertFalse(s.canSend)
        s = s.set(2, StepStatus.DONE)
        assertTrue(s.canSend)
        // Another state replaces the one there was.
        s = s.set(0, StepStatus.SKIPPED)
        assertEquals(StepStatus.SKIPPED, s.progress[0].status)
    }

    @Test
    fun aRevisionReplacesTheListAndTicksStayForUnchangedCommands() {
        var s = InstructionsState.open(3, card(), 0)!!.set(0, StepStatus.DONE).set(1, StepStatus.SKIPPED).setNote(1, "was up")
        assertFalse(s.revised)
        val revised = listOf(step("marmot", "unlock -db"), step("coordinator", "mason node doctor marmot"), step("marmot", "kick"))
        s = s.update(1, revised)
        assertTrue(s.revised)
        assertEquals(0, s.previous?.version)
        assertEquals(3, s.previous?.steps?.size)
        assertEquals(listOf(StepStatus.PENDING, StepStatus.SKIPPED, StepStatus.PENDING), s.progress.map { it.status })
        assertEquals("was up", s.progress[1].note)
        // The same or an older version changes nothing.
        assertEquals(3, s.update(1, listOf(step("any", "other"))).steps.size)
        // A revision that moves a step keeps its tick with it.
        s = s.update(2, listOf(revised[2], revised[1], revised[0]))
        assertEquals(listOf(StepStatus.PENDING, StepStatus.SKIPPED, StepStatus.PENDING), s.progress.map { it.status })
    }

    @Test
    fun theOpenDialogFollowsTheCardAndCloseKeepsTheTicks() {
        val m = MonitorModel()
        assertTrue(m.openInstructions(3, card(), 0))
        m.mutateInstructions { it.set(0, StepStatus.DONE) }
        val next = listOf(step("marmot", "unlock"), step("any", "new"))
        m.followInstructions(card(version = 1, steps = next))
        assertEquals(1, m.instructions?.version)
        assertEquals(listOf(StepStatus.DONE, StepStatus.PENDING), m.instructions?.progress?.map { it.status })
        m.closeInstructions()
        assertNull(m.instructions)
        // Opened again on the same card hash: the ticks and the revision are still there.
        assertTrue(m.openInstructions(3, card(version = 1, steps = next), 0))
        assertEquals(listOf(StepStatus.DONE, StepStatus.PENDING), m.instructions?.progress?.map { it.status })
        // Another card hash starts again.
        m.closeInstructions()
        assertTrue(m.openInstructions(3, card(hash = "h2"), 0))
        assertEquals(List(3) { StepStatus.PENDING }, m.instructions?.progress?.map { it.status })
    }

    @Test
    fun theStepsRunSentCarriesTheVersionAndEachStep() {
        var s = InstructionsState.open(3, card(version = 2), 0)!!
        s = s.set(0, StepStatus.DONE).set(1, StepStatus.CHANGED).setNote(1, "  used sudo ").set(2, StepStatus.SKIPPED).copy(session = 41)
        val a = s.answer(context = " ctx ")
        assertEquals(3L, a.task)
        assertEquals("1", a.answer)
        assertEquals("h1", a.card_hash)
        assertEquals("ctx", a.context)
        val run = Codec.json(a.steps_run)!!
        assertEquals(2.0, run["version"])
        assertEquals(41.0, run["session"])
        val steps = (run["steps"] as List<*>).map { it as Map<*, *> }
        assertEquals(listOf("done", "changed", "skipped"), steps.map { it["status"] })
        assertNull(steps[0]["note"])
        assertEquals("used sudo", steps[1]["note"])
        assertEquals("""{"session":41,"steps":[{"status":"done"},{"note":"used sudo","status":"changed"},{"status":"skipped"}],"version":2}""", a.steps_run)
        // Without the steps it is the plain option answer.
        assertEquals("", s.answer(withSteps = false).steps_run)
        // No session: the key is left out.
        assertFalse(s.copy(session = null).stepsRunJson().contains("session"))
        // A step still pending is reported as pending.
        assertTrue(InstructionsState.open(3, card(), 0)!!.stepsRunJson().contains(""""status":"pending""""))
    }

    @Test
    fun doneSendsTheTypedAnswerWithStepsRunAndTheResultClosesTheDialog() {
        val m = MonitorModel()
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        m.openInstructions(3, card(), 0)
        m.sendInstructionsAnswer()
        assertTrue(sent.isEmpty())
        for (i in 0 until 3) m.mutateInstructions { it.set(i, StepStatus.DONE) }
        m.sendInstructionsAnswer()
        assertEquals("answer-steps:3", sent.single().id)
        assertTrue(sent.single().answer!!.steps_run.contains(""""version":0"""))
        m.apply(ServerMessage(result = CommandResult(id = "answer-steps:3", ok = false, error = "stale card")))
        assertEquals("stale card", m.instructionsError)
        assertNotNull(m.instructions)
        m.apply(ServerMessage(result = CommandResult(id = "answer-steps:3", ok = true)))
        assertNull(m.instructions)
    }

    @Test
    fun theStepsChatOpensOnTheCardsOneBasedOptionForALaterOption() {
        val m = MonitorModel()
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        val c = card()
        val two = c.copy(options = c.options.map { it.copy(steps_version = 1, steps = listOf(step("marmot", "kick"))) })
        m.openInstructions(3, two, 1)
        m.writeToStepsChat("this step is wrong")
        assertEquals("/cards/3/2/steps-session", sent.single().raw!!.path)
    }

    @Test
    fun sendIsEnabledByTextAndTheBoxTextIsTheContext() {
        val m = MonitorModel()
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        m.openInstructions(3, card(), 0)
        m.setInstructionsDraft("   ")
        assertFalse(m.instructions!!.canSend)
        m.sendInstructionsAnswer()
        assertTrue(sent.isEmpty())
        val paste = (1..20).joinToString("\n") { "line $it" }
        m.setInstructionsDraft(paste)
        assertEquals(paste, m.instructions!!.draft)
        assertTrue(m.instructions!!.canSend)
        m.mutateInstructions { it.set(0, StepStatus.DONE) }
        m.closeInstructions()
        m.openInstructions(3, card(), 0)
        assertEquals(paste, m.instructions!!.draft)
        m.sendInstructionsAnswer()
        val a = sent.single().answer!!
        assertTrue(a.context.contains("line 20"))
        assertTrue(a.steps_run.contains(""""status":"pending""""))
        assertTrue(a.steps_run.contains(""""status":"done""""))
    }

    @Test
    fun theStepsChatOpensOnTheFirstMessage() {
        val m = MonitorModel()
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        m.openInstructions(3, card(), 0)
        m.writeToStepsChat("this step is wrong")
        assertEquals("/cards/3/1/steps-session", sent.single().raw!!.path)
        m.apply(ServerMessage(result = CommandResult(id = "steps-session:3", ok = true, json = """{"session":{"id":41}}""")))
        assertEquals(41L, m.instructions?.session)
        assertEquals(41L, m.ownerSessionDialog)
        assertTrue(sent.any { it.raw?.path == "/sessions/41/messages" && it.raw!!.json.contains("this step is wrong") })
    }

    @Test
    fun copyAsOneLineQuotesTheDirectory() {
        assertEquals("make test", OwnerStepsRules.oneLine(step("marmot", "make test")))
        assertEquals("cd /srv/mason && make test", OwnerStepsRules.oneLine(step("marmot", "make test", dir = "/srv/mason")))
        assertEquals("cd '/Users/me/my dir'\\''s' && ls", OwnerStepsRules.oneLine(step("marmot", "ls", dir = "/Users/me/my dir's")))
    }

    @Test
    fun aStepByHandIsTextItsPreviewIsWhyAndItsChatIsProminent() {
        val hand = step("any", "").copy(why = "Install a JDK 21")
        val c = card(steps = listOf(hand))
        assertTrue(OwnerStepsRules.byHand(hand))
        assertFalse(OwnerStepsRules.byHand(step("any", "ls")))
        assertEquals("Install a JDK 21", OwnerStepsRules.preview(c.options[0]))
        assertEquals("Install a JDK 21", OwnerStepsRules.oneLine(hand))
        assertTrue(OwnerStepsRules.chatIsProminent(c.options[0].steps))
        assertFalse(OwnerStepsRules.chatIsProminent(card().options[0].steps))
        assertEquals("Help me with step 1: Install a JDK 21", OwnerStepsRules.chatMessage(0, hand))
        assertTrue("agent about this step" in OwnerStepsRules.CHAT_ABOUT_STEP)
        // Another step by hand does not take the first one's tick.
        var s = InstructionsState.open(3, c, 0)!!.set(0, StepStatus.DONE)
        assertTrue(s.canSend)
        s = s.update(1, listOf(hand.copy(why = "Install the signing key"), hand))
        assertEquals(listOf(StepStatus.PENDING, StepStatus.DONE), s.progress.map { it.status })
    }

    private fun ownerCard(hash: String = "h9") = DecisionCard(
        ask = "Unlock the key?", hash = hash,
        options = listOf(
            CardOption(label = "Do it myself", who = "owner"),
            CardOption(label = "Retry", who = "mason"),
            CardOption(label = "Fix then retry", who = "both"),
            CardOption(label = "Old daemon option"),
        ),
    )

    @Test
    fun ownerOptionsOpenTheDialogEvenWithoutSteps() {
        val c = ownerCard()
        assertTrue(OwnerStepsRules.opensDialog(c.options[0]))
        assertFalse(OwnerStepsRules.opensDialog(c.options[1]))
        assertTrue(OwnerStepsRules.opensDialog(c.options[2]))
        assertFalse(OwnerStepsRules.opensDialog(c.options[3]))
        val s = InstructionsState.open(3, c, 0)!!
        assertTrue(s.steps.isEmpty())
        assertTrue(s.canSend)
        assertFalse(s.sendsSteps)
        assertNull(OwnerStepsRules.marker(c.options[0]))
    }

    @Test
    fun badgePrefaceContinuesAndWaitingLines() {
        val c = ownerCard()
        assertEquals("YOU DO THIS", OwnerStepsRules.youDoThisBadge(c.options[0]))
        assertNull(OwnerStepsRules.youDoThisBadge(c.options[1]))
        assertEquals("YOU DO THIS", OwnerStepsRules.youDoThisBadge(c.options[2]))
        assertNull(OwnerStepsRules.youDoThisBadge(c.options[3]))
        assertEquals(
            "Options marked YOU DO THIS are work you do yourself. Picking one opens instructions and a chat for help; MASON waits until you press Done.",
            OwnerStepsRules.cardPreface(c),
        )
        assertNull(OwnerStepsRules.cardPreface(card()))
        assertNull(OwnerStepsRules.continuesLine(c.options[2], null))
        assertNull(OwnerStepsRules.continuesLine(c.options[2], "  "))
        assertNull(OwnerStepsRules.continuesLine(c.options[0], "retries"))
        assertEquals("then MASON continues: retries", OwnerStepsRules.continuesLine(c.options[2], "retries"))
        assertEquals("waiting on you: Fix it", OwnerStepsRules.waitingLine("Fix it"))
    }

    @Test
    fun anOwnerOptionSendsNothingOnOpenAndDoneSendsThePlainAnswerAndWaitingClears() {
        val m = MonitorModel()
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        val c = ownerCard()
        m.home = mason.v1.HomeView(attention = listOf(mason.v1.AttentionItem(task = mason.v1.TaskRow(id = 3), card = c)))
        assertNull(m.waitingOnOwner(3))
        assertTrue(m.openInstructions(3, c, 0))
        assertTrue(sent.isEmpty())
        assertEquals("Do it myself", m.waitingOnOwner(3))
        assertNull(m.waitingOnOwner(4))
        m.sendInstructionsAnswer()
        assertEquals("answer-steps:3", sent.single().id)
        assertEquals("", sent.single().answer!!.steps_run)
        assertEquals("1", sent.single().answer!!.answer)
        m.apply(ServerMessage(result = CommandResult(id = "answer-steps:3", ok = true)))
        assertNull(m.waitingOnOwner(3))
        // A card that changed under the dialog no longer waits.
        assertTrue(m.openInstructions(3, c, 0))
        m.home = mason.v1.HomeView(attention = listOf(mason.v1.AttentionItem(task = mason.v1.TaskRow(id = 3), card = ownerCard("h10"))))
        assertNull(m.waitingOnOwner(3))
    }
}
