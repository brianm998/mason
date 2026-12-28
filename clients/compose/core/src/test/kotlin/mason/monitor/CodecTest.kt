// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertNull
import kotlin.test.assertTrue
import mason.v1.CommandResult
import mason.v1.ServerMessage

/** Task 3294: the Projects view's per-problem rows and the DIAGNOSIS view decode. */
class CodecTest {
    @Test fun decodesProjectProblems() {
        val text = """{"view":{"seq":"3","view":{"projects":{"cards":[{"project":"mason","active":true,
            "health":{"level":"error","line":"2 problems","open":"mason://landing","problems":[
              {"kind":"red_base","key":"red_base:mason:abc","line":"develop is red","open":"mason://landing","fixState":"none"},
              {"kind":"failed_task","key":"failed_task:mason:7","line":"#7 failed","open":"mason://task/7","fixState":"diagnosing","diagnosisId":"12","startedMs":"1000"},
              {"kind":"stuck_task","key":"stuck_task:mason:8","line":"#8 stuck","fixState":"ready","diagnosisId":"13"},
              {"kind":"frozen","key":"frozen:mason:1","line":"frozen","fixState":"fixing","fixTask":"99","fixLine":"retrying"}]}}]}}}}"""
        val m = Codec.decode(text)
        assertNotNull(m)
        val h = m.view!!.view!!.projects!!.cards[0].health!!
        assertEquals(4, h.problems.size)
        assertEquals("red_base:mason:abc", h.problems[0].key)
        assertEquals(12L, h.problems[1].diagnosis_id)
        assertEquals(1000L, h.problems[1].started_ms)
        assertEquals(99L, h.problems[3].fix_task)
        val rows = h.problems.map { ProjectProblemRow.of(it, nowMs = 61_000) }
        assertEquals(
            listOf("Fix", "Diagnosing… 1 min", "Make fixes", "Fixing: #99"),
            rows.map { it.control.label },
        )
        assertEquals("mason://diagnosis/12", rows[1].controlAddress)
        assertEquals("mason://task/99", rows[3].controlAddress)
    }

    @Test fun decodesTheDiagnosisView() {
        val text = """{"view":{"seq":"4","view":{"diagnosis":{"id":"12","subject":"failed_task:mason:7","state":"running",
            "ranOn":"Opus high","transcript":[{"id":"1","kind":"agent","text":"Looking"}],"card":"{\"ask\":\"Fix it?\"}"}}}}"""
        val d = Codec.decode(text)!!.view!!.view!!.diagnosis!!
        assertEquals("12", d.id)
        assertEquals("Opus high", d.ran_on)
        assertEquals(1, d.transcript.size)
        assertTrue(ProblemCardContent.parse(d.card)!!.ask == "Fix it?")
    }

    @Test fun aProblemAnswerWithASessionOpensIt() {
        val m = MonitorModel()
        val r = CommandResult(id = "problem-answer:p/base:p:x", ok = true, json = """{"said":"fix by deep: #9"}""")
        m.apply(ServerMessage(result = r))
        assertEquals("fix by deep: #9", m.problemNotice)
        assertNull(m.ownerSessionDialog)
        m.apply(ServerMessage(result = r.copy(json = """{"said":"opened owner session #55","session":55}""")))
        assertEquals(55L, m.ownerSessionDialog)
    }
}
