// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CommandResult
import mason.v1.ServerMessage
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

/** #2083: the wand's Review tab, with no clock and nothing drawn. */
class ReviewPopupTest {
    private val choices = ChatChoices.parse(
        """{"accounts":[{"account":"work","provider":"claude","default_model":"opus","models":["opus","sonnet"],"effort_levels":["low","medium"]},
            {"account":"free","provider":"codex","default_model":"","models":["gpt"],"effort_levels":[]}]}""",
    )
    private val draft = """{"prompt":"Review MASON.","default":{"account":"work","model":"opus","effort":"medium"},"open_session":null}"""

    private fun model(sent: MutableList<Pair<String, String>>): MonitorModel {
        val m = MonitorModel()
        m.sender = { c -> c.raw?.let { sent += (it.method + " " + it.path) to it.json } }
        return m
    }

    private fun reply(m: MonitorModel, id: String, json: String, ok: Boolean = true, error: String = "") =
        m.apply(ServerMessage(result = CommandResult(id = id, ok = ok, json = json, error = error)))

    @Test fun openingAsksForTheDraftAndCreatesNothing() {
        val sent = mutableListOf<Pair<String, String>>()
        val m = model(sent)
        m.beginReview()
        assertEquals(listOf("GET /sessions/review/draft", "GET /sessions/choices"), sent.map { it.first })
        m.cancelReview()
        assertNull(m.reviewPopup)
        assertTrue(sent.none { it.first.startsWith("POST") })
    }

    @Test fun startPostsTheEditedPromptAndChoiceAndOpensTheChat() {
        val sent = mutableListOf<Pair<String, String>>()
        val m = model(sent)
        m.beginReview()
        reply(m, "osession-choices", """{"accounts":[{"account":"work","provider":"claude","default_model":"opus","models":["opus","sonnet"],"effort_levels":["low","medium"]}]}""")
        reply(m, "review-draft", draft)
        assertEquals("Review MASON.", m.reviewPopup?.prompt)
        m.changeReview { it.copy(prompt = "Look at the queue.", model = "sonnet", effort = "low") }
        m.startReview()
        m.startReview() // a second press while starting sends nothing
        val posts = sent.filter { it.first == "POST /sessions/review" }
        assertEquals(1, posts.size)
        assertEquals("""{"account":"work","effort":"low","model":"sonnet","prompt":"Look at the queue."}""", posts[0].second)
        reply(m, "review-start", """{"session":{"id":9,"created":true}}""")
        assertNull(m.reviewPopup)
        assertEquals(9L, m.ownerSessionDialog)
    }

    @Test fun aRefusalIsShownAndKeepsTheEditedText() {
        val m = model(mutableListOf())
        m.beginReview()
        reply(m, "review-draft", draft)
        m.changeReview { it.copy(prompt = "mine") }
        m.startReview()
        reply(m, "review-start", "", ok = false, error = "no capacity")
        assertEquals("no capacity", m.reviewPopup?.error)
        assertEquals("mine", m.reviewPopup?.prompt)
        assertFalse(m.reviewPopup!!.starting)
    }

    @Test fun anAlreadyOpenReviewIsOfferedAndStartIsOff() {
        val m = model(mutableListOf())
        m.beginReview()
        reply(m, "review-draft", """{"prompt":"p","open_session":4}""")
        assertFalse(m.reviewPopup!!.canStart)
        m.openReviewChat()
        assertNull(m.reviewPopup)
        assertEquals(4L, m.ownerSessionDialog)
    }

    @Test fun effortIsHiddenWhereTheAdapterHasNoneAndAnAccountChangeResetsTheChoice() {
        var p = ReviewPopup(account = "work", model = "sonnet", effort = "low")
        assertTrue(p.showsEffort(choices))
        p = p.choose("free", choices)
        assertFalse(p.showsEffort(choices))
        assertEquals("", p.model)
        assertEquals("", p.effort)
        assertEquals("free (codex) · default model", p.choiceLine(choices))
    }

    @Test fun aReviewSessionIsCalledPipelineReview() {
        val s = OwnerSessionTranscript.parse("""{"session":{"id":3,"kind":"review","state":"open","messages":[]}}""")
        assertTrue(ChatHeader.line(s).startsWith("Pipeline review"))
    }
}
