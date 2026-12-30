// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.time.ZoneId
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue
import mason.v1.ProviderStatus
import mason.v1.ProviderTask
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
}
