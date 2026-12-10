// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** Task 2194: the routing mode names, help and request body. */
class ProviderRoutingTest {
    @Test fun namesAndHeader() {
        assertEquals(listOf("preferred-always", "preferred-normally", "preferred", "balanced"), ProviderRouting.modes)
        assertEquals("Routing: Preferred always", ProviderRouting.header("preferred-always"))
        assertEquals("Routing: Balanced", ProviderRouting.header("balanced"))
        assertTrue(ProviderRouting.isKnown("preferred"))
        assertFalse(ProviderRouting.isKnown("random"))
    }

    @Test fun everyModeHasHelpNamingFiscalRestraint() {
        for (m in ProviderRouting.modes) {
            val h = ProviderRouting.help(m)
            assertTrue(h.startsWith(ProviderRouting.title(m)), m)
            assertTrue(h.contains("fiscal restraint"), m)
        }
        assertEquals(4, ProviderRouting.modes.map { ProviderRouting.help(it) }.toSet().size)
    }

    @Test fun bodyNamesTheMode() {
        assertEquals("""{"routing":"balanced"}""", ProviderRouting.body("balanced"))
    }

    @Test fun policyHelpNamesTheRoutingMode() {
        assertTrue(ProviderPolicy.help("speed").contains("routing mode"))
        assertTrue(ProviderPolicy.help("fiscal-restraint").contains("routing mode"))
    }
}
