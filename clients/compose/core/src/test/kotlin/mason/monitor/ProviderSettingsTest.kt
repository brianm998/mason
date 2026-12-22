// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Command
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotNull
import kotlin.test.assertTrue

/** The Provider settings dialog's model: decoding the view and sending its two commands. */
class ProviderSettingsTest {
    private val json = """
        {"account":"claude-a","adapter":"claude","shared":true,"shared_text":"shared by every claude account",
         "rows":[
           {"tier":"strong","level":"high","model":"opus","effort":"high","source":"built-in","overrides":[],"uses":[],"last_7_days":{"sessions":3,"tasks":2,"tokens":900,"share":0.25},"idle":false},
           {"tier":"deep","level":"medium","model":"sonnet","effort":"","source":"provider file","overrides":[{"project":"star","model":"sonnet","effort":""}],"uses":[{"kind":"step","name":"develop","project":"mason","description":""}],"last_7_days":{"sessions":0,"tasks":0,"tokens":0,"share":0.0},"idle":true},
           {"tier":"deep","level":"low","model":"haiku","effort":"","source":"built-in","overrides":[],"uses":[],"last_7_days":null,"idle":false},
           {"tier":"repeat_diagnose","level":"","model":"opus","effort":"","source":"built-in","overrides":[],"uses":[],"idle":false},
           {"tier":"diagnose","level":"","model":"sonnet","effort":"","source":"built-in","overrides":[],"uses":[],"idle":false}
         ],
         "models":[
           {"model":"opus","name":"Opus","cli_default":false,"description":"the most capable","context_window":1000000,"week":{"sessions":3,"share_percent":60.0,"avg_tokens_per_session":300,"input":500,"output":400}},
           {"model":"sonnet","name":"Sonnet","cli_default":false,"description":"","context_window":200000},
           {"model":"","name":"CLI default","cli_default":true}
         ]}
    """.trimIndent()

    private fun owner() = MonitorModel().also { it.connected = true; it.isOwner = true }

    @Test fun tierModelChoiceSendsSetTierModel() {
        val m = owner()
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        assertTrue(m.setTierModel("claude", "deep", "medium", "opus"))
        val c = sent.single().set_tier_model!!
        assertEquals(listOf("claude", "deep", "medium", "opus"), listOf(c.adapter_, c.tier, c.level, c.model))
        // The control is pending until masond answers.
        assertNotNull(m.pendingNamed("tier-model", "claude/deep/medium"))
        // Built-in is an empty model.
        m.setTierModel("claude", "diagnose", "", "")
        assertEquals("", sent[1].set_tier_model!!.model)
    }

    @Test fun labelEditSendsSetProviderLabel() {
        val m = owner()
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        assertTrue(m.setProviderLabel("claude-a", "  Work  "))
        val c = sent.single().set_provider_label!!
        assertEquals("claude-a" to "Work", c.name to c.label)
        val viewer = MonitorModel()
        viewer.sender = { sent += it }
        assertEquals(false, viewer.setProviderLabel("claude-a", "x"))
        assertEquals(1, sent.size)
    }

    @Test fun modelsListedStrongestFirst() {
        val v = ProviderModels.parse(json)!!
        assertEquals(listOf("opus", "sonnet", ""), v.models.map { it.model })
        assertEquals(1_000_000L, v.option("opus")!!.contextWindow)
        assertEquals("shared by every claude account", v.sharedText)
        val row = v.row("deep", "medium")!!
        val labels = ProviderSettings.choices(v, row).map { it.label }
        assertEquals(listOf("Built-in", "Opus", "Sonnet", "CLI default"), labels)
        assertEquals("Sonnet", ProviderSettings.current(v, row))
        // Groups: deep (low to high), strong, then the two diagnoses.
        assertEquals(listOf("deep", "strong", "diagnose", "repeat diagnose"), ProviderSettings.groups(v.rows).map { it.first })
        assertEquals(listOf("low", "medium"), ProviderSettings.groups(v.rows)[0].second.map { it.level })
        assertTrue(row.idle)
        assertEquals("project star: sonnet", row.overrides.single().text)
        assertEquals("effort: high", ProviderSettings.effortText(v.row("strong", "high")!!))
    }
}
