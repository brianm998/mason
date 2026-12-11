// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

/**
 * Phone-initiated pairing. A phone asks (`POST /pair/request`); the daemon shows a `pair_request`
 * banner on the owner's monitors, whose Owner, Viewer and Deny buttons send the commands below.
 * The banner's `target` is `mason://pair-request/<id>`.
 */
object PairRequest {
    const val KIND = "pair_request"
    const val TARGET_PREFIX = "mason://pair-request/"

    /** The request id in a banner's target; null for any other banner. */
    fun id(target: String): Long? =
        if (target.startsWith(TARGET_PREFIX)) target.removePrefix(TARGET_PREFIX).toLongOrNull() else null

    fun allowPath(id: Long) = "/pair/requests/$id/allow"
    fun denyPath(id: Long) = "/pair/requests/$id/deny"

    /** `role` is `owner` or `viewer`; anything else is a viewer. */
    fun allowBody(role: String) = "{\"role\":\"${if (role == "owner") "owner" else "viewer"}\"}"

    /** The phone's name as plain text: control characters removed, at most 60 characters. */
    fun cleanName(s: String): String {
        val cut = s.filter { !it.isISOControl() }.trim().take(60)
        return cut.ifEmpty { "device" }
    }
}

/** Allow a waiting phone as `owner` or `viewer`; the daemon ends the request, clearing every banner. */
fun MonitorModel.allowPairRequest(id: Long, role: String) =
    raw("POST", PairRequest.allowPath(id), json = PairRequest.allowBody(role))

fun MonitorModel.denyPairRequest(id: Long) = raw("POST", PairRequest.denyPath(id), json = "{}")
