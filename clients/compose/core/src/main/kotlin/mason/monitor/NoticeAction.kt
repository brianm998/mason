// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Banner

/** An extension notice's button (s1789): its title and the daemon route it calls. */
data class NoticeButton(val title: String, val path: String)

object NoticeAction {
    /** `/notices/<project>/<name>/act` for an action `notice:<project>/<name>`; null for any other action. */
    fun path(action: String): String? {
        if (!action.startsWith("notice:")) return null
        val rest = action.removePrefix("notice:")
        val parts = rest.split("/")
        if (parts.size != 2 || parts.any { it.isEmpty() }) return null
        return "/notices/$rest/act"
    }

    /** The button a banner gets: only an owner's device for a notice (even without a target), else null. */
    fun button(b: Banner, canAct: Boolean): NoticeButton? {
        val path = path(b.action) ?: return null
        if (!canAct) return null
        return NoticeButton(b.action_label.ifEmpty { "Open" }, path)
    }

    /** The `message` of the answer `{ok, message}`. */
    fun message(json: String): String {
        val m = Codec.json(json)?.get("message") as? String ?: ""
        return m.ifEmpty { "Done." }
    }
}
