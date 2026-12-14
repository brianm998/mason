// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

/**
 * Phone-initiated pairing. A phone asks (`POST /pair/request`); the daemon shows a `pair_request`
 * banner on the owner's monitors, whose Owner, Viewer, Deny and Mute buttons send the commands below.
 * Allow is a doorbell: the daemon sends the phone no code, and the monitor that clicked it opens the
 * "Pair a device" dialog for the phone to scan.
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
    const val MUTE_PATH = "/pair/requests/mute"
    const val MUTE_MINUTES = 60
    const val MUTED_NOTICE = "Pairing requests are paused for 1 hour."
    fun muteBody(minutes: Int) = "{\"minutes\":${maxOf(0, minutes)}}"

    /** The command id of an Allow, so the monitor that clicked it opens the dialog. */
    fun allowCommandId(role: String) = "pair-allow:${if (role == "owner") "owner" else "viewer"}"

    /** What the phone shows once the owner allowed the request: the code is on the Mac's screen. */
    const val ALLOWED_TEXT = "Allowed. Scan the QR code now showing on your Mac."

    /** What the phone shows when an older daemon answers with a code: it is never used. */
    const val UPDATE_TEXT = "Update MASON on the Mac, then scan the QR code from Settings > Devices > Pair a device…"

    /** What a held request's 200 answer means; a `code` anywhere wins over `allowed` and is never used. */
    sealed interface Answer {
        data class Allowed(val role: String) : Answer
        data object UpdateNeeded : Answer
    }

    fun answer(json: String): Answer? {
        val o = Codec.json(json) ?: return null
        if (o.containsKey("code")) return Answer.UpdateNeeded
        if (o["allowed"] != true || o["scan"] != true) return null
        return Answer.Allowed(o["role"] as? String ?: "viewer")
    }

    fun allowBody(role: String) = "{\"role\":\"${if (role == "owner") "owner" else "viewer"}\"}"

    /** The phone's name as plain text: control characters removed, at most 60 characters. */
    fun cleanName(s: String): String {
        val cut = s.filter { !it.isISOControl() }.trim().take(60)
        return cut.ifEmpty { "device" }
    }
}

/** Allow a waiting phone as `owner` or `viewer`; the daemon ends the request, clearing every banner. */
fun MonitorModel.allowPairRequest(id: Long, role: String) =
    raw("POST", PairRequest.allowPath(id), id = PairRequest.allowCommandId(role), json = PairRequest.allowBody(role))

/** "Mute 1 h": the daemon refuses new pairing requests for an hour. */
fun MonitorModel.mutePairRequests() =
    raw("POST", PairRequest.MUTE_PATH, id = "pair-mute", json = PairRequest.muteBody(PairRequest.MUTE_MINUTES))

fun MonitorModel.denyPairRequest(id: Long) = raw("POST", PairRequest.denyPath(id), json = "{}")
