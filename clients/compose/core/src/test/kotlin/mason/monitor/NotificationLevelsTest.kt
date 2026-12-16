// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import kotlin.test.*

/** s929: info banners and a progressing masond update leave the bar; the status line counts them. */
class NotificationLevelsTest {
    private fun banner(kind: String, level: String, text: String) = Banner(kind = kind, level = level, text = text)

    @Test
    fun infoIsSummarisedAndActionAndWarningAreNot() {
        val m = MonitorModel(MemoryPreferences())
        m.header = HeaderView(
            banners = listOf(
                banner("push_auth", "action", "star: push refused"),
                banner("ci_watch", "info", "mason: 2 red CI jobs being fixed: #935, #836"),
                banner("landing_frozen", "warning", "Landing is frozen for mason"),
            ),
            update = UpdateInfo(daemon_text = "Updating masond: building 4259e0bc…", daemon_level = "info"),
        )
        assertEquals("masond updating · 2 CI jobs being fixed", m.infoSummary)
        assertEquals(2, m.infoNotices.size)
        assertTrue(m.daemonUpdateIsInfo)
    }

    @Test
    fun anHttpsCredentialsBannerHasNoKeyPickerAndOffersSshOnlyToTheOwnerForGithub() {
        val github = Banner(kind = "git_credentials", level = "action", text = "p: the remote is http(s)", action_label = "Use SSH instead…")
        val other = Banner(kind = "git_credentials", level = "action", text = "q: the remote is http(s)")
        val m = MonitorModel(MemoryPreferences())
        m.header = HeaderView(banners = listOf(github, other))
        val texts = m.visibleItems().flatMap { it.texts }
        assertFalse(texts.contains("Choose SSH key…"))
        assertTrue(texts.contains("Use SSH instead…"))
        assertEquals(1, m.visibleItems().count { it.id.startsWith("action:git-credentials:") })
        m.isOwner = false
        assertNull(m.gitCredentialsButton(github))
        m.isOwner = true
        assertEquals("Use SSH instead…", m.gitCredentialsButton(github))
        assertNull(m.gitCredentialsButton(other))
    }

    @Test
    fun aStoppedTrackerBannerIsAnActionRowWithItsFullTextAndAnAddress() {
        val b = Banner(
            kind = "tracker", level = "action", text = "mason: the tracker poll stopped: Auth: token is not set",
            detail = "Edit /c/projects/mason.toml and run `mason project reload --project mason`.", target = "mason://landing",
        )
        val m = MonitorModel(MemoryPreferences())
        m.header = HeaderView(banners = listOf(b))
        val shown = m.header!!.banners.filter { it.level != "info" }
        assertEquals(1, shown.size)
        assertEquals("mason://landing", shown[0].target)
        assertTrue(shown[0].detail.contains("mason.toml"))
        m.header = HeaderView(banners = emptyList())
        assertTrue(m.header!!.banners.isEmpty())
    }

    @Test
    fun noLevelReadsAsAWarning() {
        val m = MonitorModel(MemoryPreferences())
        m.header = HeaderView(banners = listOf(banner("x", "", "old daemon")))
        assertEquals("", m.infoSummary)
    }
}
