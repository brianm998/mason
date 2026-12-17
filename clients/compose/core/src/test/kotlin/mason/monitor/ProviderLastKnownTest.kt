// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.time.Instant
import java.time.ZoneId
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue
import mason.v1.UsageWindow

class ProviderLastKnownTest {
    @Test fun lastKnownWindowShowsPercentResetAndAge() {
        val w = UsageWindow(id = "five_hour", label = "5-hour", reported = true, has_percent = true, percent = 100.0,
            has_reset = true, resets_at = 2_000_000_000L, state = "blocked", last_known = true, age = "last reading 2 h 0 m ago")
        val l = ProviderUsage.window(w, Instant.ofEpochSecond(1_999_990_000L), ZoneId.of("UTC"))
        assertTrue(l.lastKnown)
        assertEquals("100% used", l.used)
        assertTrue(l.reset.startsWith("resets in"))
        assertEquals("last reading 2 h 0 m ago", l.age)
    }
}
