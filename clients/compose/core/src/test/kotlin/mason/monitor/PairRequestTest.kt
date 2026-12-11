// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import kotlin.test.*

/** Phone-initiated pairing: the banner's id, the commands it sends, the name cut. */
class PairRequestTest {
    private val banner = Banner(
        kind = "pair_request", level = "action", text = "Allow 'Ann' to pair a phone?",
        target = "mason://pair-request/7",
    )

    @Test fun theIdComesFromTheTarget() {
        assertEquals(7L, PairRequest.id(banner.target))
        assertNull(PairRequest.id("mason://landing"))
        assertNull(PairRequest.id("mason://pair-request/x"))
    }

    @Test fun commandBodies() {
        assertEquals("/pair/requests/7/allow", PairRequest.allowPath(7))
        assertEquals("/pair/requests/7/deny", PairRequest.denyPath(7))
        assertEquals("{\"role\":\"owner\"}", PairRequest.allowBody("owner"))
        assertEquals("{\"role\":\"viewer\"}", PairRequest.allowBody("whatever"))
    }

    @Test fun theButtonsSendRawPosts() {
        val m = MonitorModel(MemoryPreferences())
        m.isOwner = true
        val sent = mutableListOf<Command>()
        m.sender = { sent += it }
        m.allowPairRequest(7, "owner")
        m.denyPairRequest(7)
        assertEquals("POST", sent[0].raw!!.method)
        assertEquals("/pair/requests/7/allow", sent[0].raw!!.path)
        assertEquals("{\"role\":\"owner\"}", sent[0].raw!!.json)
        assertEquals("/pair/requests/7/deny", sent[1].raw!!.path)
    }

    @Test fun theNameIsCutAndCleaned() {
        assertEquals("Ann's phone", PairRequest.cleanName("Ann\u0007\n's phone"))
        assertEquals(60, PairRequest.cleanName("x".repeat(100)).length)
        assertEquals("device", PairRequest.cleanName("\n"))
    }
}
