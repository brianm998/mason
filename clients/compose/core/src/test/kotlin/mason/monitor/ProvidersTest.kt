// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.time.ZoneId
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import mason.v1.CommandResult
import mason.v1.ProviderLive
import mason.v1.ProviderLivePoint
import mason.v1.ProviderStatus
import mason.v1.ProviderTask
import mason.v1.ServerMessage
import mason.v1.TaskRow
import org.json.JSONObject

/** The Providers screen's model: card states, price categories, ordering, waits and the add form. */
class ProvidersTest {
    private val utc = ZoneId.of("UTC")

    private fun status(
        name: String, billing: String = "subscription", overage: String = "hold",
        availability: String = "accepting", priority: Long? = null,
    ) = ProviderStatus(
        name = name, adapter_name = "claude", model = "opus", billing = billing, overage = overage,
        availability = availability, tier = "strong", speed_tps = 60.0, sessions_used = 1, sessions_limit = 3,
        has_priority = priority != null, priority = priority ?: 0L,
    )

    @Test fun priceCategories() {
        assertEquals("free", ProviderCard.category("free", "hold"))
        assertEquals("subscription", ProviderCard.category("subscription", "hold"))
        assertEquals("subscription with overage", ProviderCard.category("subscription", "allow"))
        assertEquals("credits", ProviderCard.category("credits", "hold"))
        assertEquals("paid", ProviderCard.category("api", "hold"))
    }

    @Test fun availabilityStates() {
        var p = status("a")
        assertEquals("can take a session now", ProviderCard.of(p, utc).availabilityText)
        p = p.copy(availability = "paused")
        assertTrue(ProviderCard.of(p, utc).paused)
        assertEquals("paused", ProviderCard.of(p, utc).availabilityText)
        p = p.copy(availability = "not_logged_in")
        assertEquals("not logged in", ProviderCard.of(p, utc).availabilityText)
        p = p.copy(availability = "down", availability_reason = "no answer")
        assertEquals("down (no answer)", ProviderCard.of(p, utc).availabilityText)
        p = p.copy(availability = "waiting")
        assertEquals("waiting, end time unknown (no answer)", ProviderCard.of(p, utc).availabilityText)
        p = p.copy(availability_reason = "", has_available_until = true, available_until_ms = 1_800_000_000_000)
        assertTrue(ProviderCard.of(p, utc).availabilityText.startsWith("waiting until "))
        assertEquals("status unknown", ProviderCard.of(status("a", availability = "what"), utc).availabilityText)
    }

    // Task 4594: the pacing and moved-sessions words are the daemon's.
    @Test fun pacingAndMovedWords() {
        val p = status("a").copy(
            paced = true, pacing_text = "Pacing: usage window will not last",
            moved_text = "Claude is out until 21:10; 9 sessions moved to Codex",
        )
        val c = ProviderCard.of(p, utc)
        assertEquals("Pacing: usage window will not last", c.availabilityText)
        assertTrue(c.paced)
        assertEquals("Claude is out until 21:10; 9 sessions moved to Codex", c.movedText)
        // Set aside: still accepting, with the daemon's sentence.
        val lifted = p.copy(paced = false, pacing_text = "Climbing fast; used because the other accounts are out")
        assertEquals(lifted.pacing_text, ProviderCard.of(lifted, utc).availabilityText)
        assertFalse(ProviderCard.of(lifted, utc).paced)
        // A held account says its hold, not the pacing.
        assertEquals("paused", ProviderCard.of(p.copy(availability = "paused"), utc).availabilityText)
    }

    @Test fun costingExtraAndAdapterModel() {
        val c = ProviderCard.of(status("a", overage = "allow").copy(costs_extra_now = true), utc)
        assertTrue(c.costsExtra)
        assertEquals("claude · opus", c.adapterModel)
        assertEquals("strong, 60 tok/s (as given)", c.tierSpeed)
        assertEquals("1 of 3 sessions", c.sessions)
        assertEquals("", c.measured)
        assertFalse(ProviderCard.of(status("a"), utc).costsExtra)
    }

    @Test fun cardsFollowPriorityWithUnsetLast() {
        val cards = ProviderCards.ordered(listOf(status("c"), status("b", priority = 2), status("a", priority = 1)), utc)
        assertEquals(listOf("a", "b", "c"), cards.map { it.name })
        assertEquals(listOf("x", "y"), ProviderCards.ordered(listOf(status("x"), status("y")), utc).map { it.name })
    }

    @Test fun move() {
        assertEquals(listOf("c", "a", "b"), ProviderCards.move(listOf("a", "b", "c"), 2, 0))
        assertEquals(listOf("b", "c", "a"), ProviderCards.move(listOf("a", "b", "c"), 0, 2))
        assertEquals(listOf("a", "b"), ProviderCards.move(listOf("a", "b"), 1, 1))
        assertEquals(listOf("a", "b"), ProviderCards.move(listOf("a", "b"), 5, 0))
    }

    @Test fun waitsAndMoveOffer() {
        val r = TaskRow(id = 7, title = "Fix", why_waiting = "waiting for claude limit, expected about Tue 09:00 UTC (in 2 h)")
        val other = TaskRow(id = 8, why_waiting = "Waiting for compile slot")
        val w = ProviderCards.waits(listOf(r, other))
        assertEquals(listOf(7L), w.map { it.task })
        assertEquals("claude", w.first().account)
        val stuck = ProviderCards.ordered(listOf(status("claude", availability = "waiting"), status("codex", availability = "paused")), utc)
        assertFalse(ProviderCards.anyAccepting(stuck, "claude"))
        val ok = ProviderCards.ordered(listOf(status("claude", availability = "waiting"), status("codex")), utc)
        assertTrue(ProviderCards.anyAccepting(ok, "claude"))
    }

    @Test fun moveButtonFollowsTheRowsOffer() {
        val r = TaskRow(id = 7, title = "Fix", why_waiting = "waiting for codex limit, time unknown", move_offered = "claude")
        var w = ProviderCards.waits(listOf(r)).first()
        assertTrue(w.canMove)
        assertEquals("Move to claude", w.moveLabel)
        val refusal = "no other account is accepting a session now (claude: the project is pinned to codex)"
        w = ProviderCards.waits(listOf(r.copy(move_offered = "", move_refusal = refusal))).first()
        assertFalse(w.canMove)
        assertEquals("Move to another provider", w.moveLabel)
        assertEquals(refusal, w.refusal)
    }

    @Test fun addFormBodyAndChoices() {
        val json = """{"adapters":[{"name":"claude","install":"npm i","login":"claude login","login_note":"n","billing":["subscription","api"],"env_file":""}]}"""
        val f = AddProviderForm()
        f.adapters = AdapterInfo.list(json)
        assertFalse(f.canSubmit)
        f.choose("claude")
        assertEquals("subscription", f.billing)
        f.name = " work "
        assertTrue(f.canSubmit)
        f.billing = "api"; f.monthlyBudget = "50"
        val o = JSONObject(f.body())
        assertEquals("work", o.getString("name"))
        assertEquals("api", o.getString("billing"))
        assertEquals(50.0, o.getDouble("monthly_budget_usd"))
        f.busy = true
        assertFalse(f.canSubmit)
    }

    @Test fun testResult() {
        val t = ProviderTestResult.parse("""{"test":{"state":"running","lines":["a"]}}""")
        assertEquals(true, t?.running)
        assertEquals(listOf("a"), t?.lines)
        assertNull(ProviderTestResult.parse("{}"))
        assertTrue(AdapterInfo.list("not json").isEmpty())
    }

    // ---- Task 2181: the tasks an account serves, and the account on rows and pages ----

    @Test fun servingLinesKeepTheDaemonsOrderAndMuteWaiting() {
        val p = status("credits").copy(
            serving = listOf(
                ProviderTask(task = 12, project = "mason", title = "Fix it", step = "develop", model = "opus", since_ms = 1_000, waiting = false),
                ProviderTask(task = 15, project = "star", title = "Wait", step = "develop", model = "opus", since_ms = 61_000, waiting = true),
            ),
        )
        val lines = ProviderServing.lines(p, nowMs = 181_000)
        assertEquals(listOf(12L, 15L), lines.map { it.task })
        assertEquals("#12 Fix it", lines[0].link)
        assertEquals("mason · develop · opus · 3 min", lines[0].detail)
        assertFalse(lines[0].waiting)
        // A waiting task names no step or model: it has not started on this account.
        assertEquals("#15 Wait · star · waiting for a session · 2 min", lines[1].text)
        assertTrue(lines[1].waiting)
        assertEquals("Serving 1, 1 waiting", ProviderServing.heading(p))
    }

    @Test fun servingLinesLeaveOutWhatIsUnknown() {
        val p = status("a").copy(serving = listOf(ProviderTask(task = 7)))
        assertEquals("#7", ProviderServing.lines(p, nowMs = 5_000).single().text)
        assertEquals("Serving 1", ProviderServing.heading(p))
        // An account serving nothing draws no list at all.
        assertNull(ProviderServing.heading(status("a")))
        assertTrue(ProviderServing.lines(status("a"), nowMs = 5_000).isEmpty())
    }

    @Test fun rowLabelOnlyWithMoreThanOneAccount() {
        val row = TaskRow(id = 3, account = "credits")
        assertNull(ProviderServing.rowLabel(row, accounts = 0))
        assertNull(ProviderServing.rowLabel(row, accounts = 1))
        assertEquals("credits", ProviderServing.rowLabel(row, accounts = 2))
        // A task no LLM step has served yet has no label, whatever the count.
        assertNull(ProviderServing.rowLabel(TaskRow(id = 4), accounts = 2))
        assertEquals(1, ProviderServing.accounts(listOf(status("a"), status("a"))))
        assertEquals(2, ProviderServing.accounts(listOf(status("a"), status("b"))))
    }

    @Test fun taskPageAccountLine() {
        assertEquals("Account: claude", ProviderServing.pageLine(TaskRow(id = 3, account = "claude")))
        assertNull(ProviderServing.pageLine(TaskRow(id = 3)))
    }

    @Test fun otherPolicySwitchesBetweenSpeedAndFiscalRestraint() {
        assertEquals("fiscal-restraint", ProviderCards.otherPolicy("speed"))
        assertEquals("speed", ProviderCards.otherPolicy("fiscal-restraint"))
        assertEquals("speed", ProviderCards.otherPolicy("spending"))
    }

    // ---- live figures of a local model: the inputs and results of the Swift monitor's tests ----

    private fun running() = ProviderLive(
        name = "qwen", up = true, at_ms = 1_000_000, has_model_loaded = true, model_loaded = true,
        has_requests_running = true, requests_running = 1,
    )

    @Test fun liveLinesOfARunningAccount() {
        val l = ProviderLiveLines.of(running().copy(
            has_gpu = true, gpu_percent = 70.4, has_machine_gpu = true, machine_gpu_percent = 72.0,
            has_cpu = true, cpu_percent = 3.1, cpu_cores_used = 1.12, cores = 36,
            has_memory_used = true, memory_used_bytes = 59L shl 30, has_memory_max = true, memory_max_bytes = 100L shl 30,
            has_context = true, context_used = 53_000, context_limit = 200_000,
            has_last_generation_tps = true, last_generation_tps = 58.0, has_generation_tps = true, generation_tps = 12.0,
            has_prompt_tps = true, prompt_tps = 650.0, has_cache_share = true, cache_share = 0.86,
            has_requests_waiting = true, requests_waiting = 2,
        ))
        assertEquals("running, 1 request", l.state)
        assertFalse(l.failed)
        assertEquals("GPU 70% · whole Mac 72%", l.gpu)
        assertEquals("CPU 1.1 of 36 cores (3%)", l.cpu)
        assertEquals(ProviderGauge("memory 59 of 100 GB", 0.59), l.memory)
        assertEquals(ProviderGauge("context 53k of 200k tokens", 0.265), l.context)
        assertEquals("58 tok/s writing · 650 tok/s reading · 86% of the prompt from cache", l.speed)
        assertEquals("2 requests waiting", l.waiting)
    }

    @Test fun liveStatesAndMissingFigures() {
        // Idle, with nothing else given: no other line at all, and no "0 requests waiting".
        val idle = ProviderLiveLines.of(running().copy(requests_running = 0, has_requests_waiting = true))
        assertEquals(
            ProviderLiveLines("running, idle", false, null, null, null, null, null, null, null, null, null), idle,
        )
        assertEquals("running, model not loaded", ProviderLiveLines.of(running().copy(model_loaded = false)).state)
        val stopped = ProviderLiveLines.of(running().copy(up = false, down_reason = "connection refused"))
        assertEquals("model server not answering: connection refused", stopped.state)
        assertTrue(stopped.failed)

        // Only some speed parts; a memory figure with no cap draws no bar; from 85 % it warns.
        assertEquals("50% of the prompt from cache", ProviderLiveLines.of(running().copy(has_cache_share = true, cache_share = 0.5)).speed)
        assertEquals(
            ProviderGauge("memory 19 GB", null),
            ProviderLiveLines.of(running().copy(has_memory_used = true, memory_used_bytes = 19L shl 30)).memory,
        )
        val full = ProviderLiveLines.of(running().copy(
            has_memory_used = true, memory_used_bytes = 85L shl 30, has_memory_max = true, memory_max_bytes = 100L shl 30,
        ))
        assertTrue(full.memory!!.caution)
    }

    @Test fun sharedAndRemoteAccounts() {
        val point = ProviderLivePoint(at_ms = 1_000_000, has_gpu = true, gpu_percent = 40.0)
        val shared = ProviderLiveLines.of(running().copy(shared_with = listOf("b"), points = listOf(point)), mapOf("b" to "Small model"))
        assertEquals("shared with Small model, cannot be split", shared.shared)
        assertTrue(shared.graph != null)
        val remote = ProviderLiveLines.of(running().copy(not_measured_reason = "on marmot, not measured from here", points = listOf(point)))
        assertEquals("on marmot, not measured from here", remote.notMeasured)
        assertNull(remote.graph, "the reason stands in place of the graph")
    }

    @Test fun gpuGraphPointsAndLabel() {
        fun point(at: Long, gpu: Double?) = ProviderLivePoint(at_ms = at, has_gpu = gpu != null, gpu_percent = gpu ?: 0.0)
        val g = ProviderGpuGraph.of(
            listOf(point(100_000, 90.0), point(400_000, 5.0), point(550_000, null), point(700_000, 80.0), point(1_000_000, 70.0)),
            1_000_000,
        )!!
        // The first point is older than 10 minutes; the one with no GPU figure is not drawn as 0.
        assertEquals(listOf(GraphLayout.Point(0.0, 5.0), GraphLayout.Point(0.5, 80.0), GraphLayout.Point(1.0, 70.0)), g.samples)
        assertEquals("GPU over the last 10 minutes: now 70%, lowest 5%, highest 80%", g.label)
        assertNull(ProviderGpuGraph.of(listOf(point(1_000_000, null)), 1_000_000))
    }

    @Test fun fixedScaleGraphPoints() {
        assertEquals(
            listOf(GraphLayout.Point(0.0, 38.0), GraphLayout.Point(100.0, 0.0), GraphLayout.Point(200.0, 0.0)),
            GraphLayout.fixedScale(
                listOf(GraphLayout.Point(0.0, 5.0), GraphLayout.Point(0.5, 100.0), GraphLayout.Point(1.0, 130.0)), 100.0, 200.0, 40.0,
            ),
        )
    }

    @Test fun serverButtonByStateSessionsAndPermission() {
        fun row(state: String, sessions: Int = 0, note: String = "") =
            running().copy(can_control = true, server_state = state, sessions_running = sessions, server_note = note)
        fun control(r: ProviderLive) = ProviderServerControl.of(r, canAct = true)
        val stop = ProviderServerControl.Action.STOP

        val idle = control(row("running"))!!
        assertEquals("Stop server", idle.title)
        assertEquals(stop, idle.action)
        assertNull(idle.ask, "no session: it stops at once")
        assertEquals("Frees the model's memory. It starts again at the next login.", idle.help)
        assertEquals(
            ProviderServerControl.Ask("1 task is using this model.", "Stop when it has finished"),
            control(row("running", sessions = 1))?.ask,
        )
        assertEquals(
            ProviderServerControl.Ask("2 tasks are using this model.", "Stop when they have finished"),
            control(row("running", sessions = 2))?.ask,
        )
        for (state in listOf("stopped", "failed")) {
            assertEquals(ProviderServerControl("Start server", ProviderServerControl.Action.START), control(row(state, sessions = 1)))
            assertNull(control(row(state))?.help)
        }
        assertEquals(ProviderServerControl("Starting…", null), control(row("starting")))
        assertEquals(
            ProviderServerControl("Keep running", ProviderServerControl.Action.KEEP_RUNNING),
            control(row("stopping", sessions = 1)),
        )

        assertNull(ProviderServerControl.of(row("running"), canAct = false))
        assertNull(ProviderServerControl.of(null, canAct = true))
        assertNull(control(running().copy(server_state = "running")), "no can_control")

        // Stopped by the owner is not a fault; a server that fell over or a failed start is.
        val byOwner = ProviderLiveLines.of(row("stopped", note = "stopped by the owner").copy(up = false))
        assertEquals("server stopped", byOwner.state)
        assertEquals("stopped by the owner", byOwner.serverNote)
        assertFalse(byOwner.failed)
        assertTrue(ProviderLiveLines.of(row("stopped", note = "the server is not answering").copy(up = false)).failed)
        val failed = ProviderLiveLines.of(row("failed", note = "did not stop: busy"))
        assertTrue(failed.failed)
        assertTrue(failed.serverFailed)
        assertEquals("did not stop: busy", failed.serverNote)
        assertNull(ProviderLiveLines.of(running().copy(server_note = "ignored")).serverNote)
    }

    @Test fun aServerCommandEndsOnALiveAnswerThatShowsTheChange() {
        val m = MonitorModel()
        val sent = mutableListOf<mason.v1.Command>()
        m.connected = true
        m.isOwner = true
        m.sender = { sent += it }
        fun result(id: String, json: String = "", ok: Boolean = true, error: String = "") =
            m.apply(ServerMessage(result = CommandResult(id = id, ok = ok, json = json, error = error)))
        fun live(state: String) = result("prov-live", """{"providers":[{"name":"q","canControl":true,"serverState":"$state"}]}""")
        fun label() = m.pendingLabel(PendingCommand.SERVER_KIND, "q")

        live("running")
        m.stopProviderServer("q", now = true)
        assertEquals("/providers/q/server/stop", sent.last().raw?.path)
        assertEquals("{\"now\":true}", sent.last().raw?.json)
        assertEquals("Stopping…", label())
        result(sent.last().id)
        assertEquals("/providers/live", sent.last().raw?.path, "the live view is asked at once")
        m.apply(ServerMessage(view = mason.v1.ViewUpdate(view = mason.v1.View(usage = mason.v1.UsageView()))))
        live("running")
        assertTrue(m.isPending(PendingCommand.SERVER_KIND, "q"), "the live view still says running")
        live("stopping")
        assertFalse(m.isPending(PendingCommand.SERVER_KIND, "q"))

        m.keepProviderServer("q")
        assertEquals("/providers/q/server/start", sent.last().raw?.path)
        assertEquals("Keeping it running…", label())
        result(sent.last().id, ok = false, error = "did not start")
        assertNull(label())
        assertEquals("did not start", m.namedError(PendingCommand.SERVER_KIND, "q"))

        m.startProviderServer("q")
        assertEquals("Starting…", label())
    }

    @Test fun aLiveAnswerFillsOnlyTheListedAccounts() {
        val m = MonitorModel()
        val sent = mutableListOf<mason.v1.Command>()
        m.sender = { sent += it }
        fun answer(ok: Boolean, json: String = "", error: String = "") =
            m.apply(ServerMessage(result = CommandResult(id = "prov-live", ok = ok, json = json, error = error)))
        answer(true, """{"providers":[{"name":"qwen","up":true,"atMs":"5","unknownLater":1}]}""")
        assertEquals(5L, m.providerLive.slot("qwen").value?.at_ms)
        assertNull(m.providerLive.slot("claude").value)
        // A daemon without the call: no notice, the last figures stay.
        answer(false, error = "not found")
        assertNull(m.providerNotice)
        assertEquals(5L, m.providerLive.slot("qwen").value?.at_ms)
        answer(true, """{"providers":[]}""")
        assertNull(m.providerLive.slot("qwen").value)
    }
}
