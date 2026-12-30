// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

/**
 * The wand's Review tab (#2083, as `ReviewPopup.swift`): the prompt `GET /sessions/review/draft`
 * gave, the owner's edits and choice of account, model and effort, and what `POST /sessions/review`
 * is sent. Nothing is created until the owner presses Start.
 */
data class ReviewPopup(
    val prompt: String = "",
    val account: String = "",
    /** "" is the account's default model / effort. */
    val model: String = "",
    val effort: String = "",
    /** The id of a review chat that is already open (the tab offers to open it). */
    val openSession: Long? = null,
    /** The draft has arrived (or failed to). */
    val loaded: Boolean = false,
    val starting: Boolean = false,
    /** The session went to the provider's app: the popup only says so. */
    val handedOff: Boolean = false,
    /** A refusal or a failed draft; the edited text stays. */
    val error: String? = null,
) {
    /** Fill from the draft. Text the owner already typed is kept. */
    fun applyDraft(json: String): ReviewPopup {
        val o = Codec.json(json) ?: return copy(loaded = true)
        val d = o["default"] as? Map<*, *>
        return copy(
            loaded = true,
            prompt = prompt.ifEmpty { o["prompt"] as? String ?: "" },
            account = d?.get("account") as? String ?: account,
            model = d?.get("model") as? String ?: model,
            effort = d?.get("effort") as? String ?: effort,
            openSession = (o["open_session"] as? Number)?.toLong(),
        )
    }

    val canStart: Boolean get() = !starting && !handedOff && openSession == null && prompt.isNotBlank()

    /** Effort is offered only where the account's adapter takes some. */
    fun showsEffort(choices: ChatChoices?): Boolean = (choices?.effortLevels(account)?.size ?: 0) > 1

    /** A new account: a model or effort it does not offer goes back to its default. */
    fun choose(account: String, choices: ChatChoices?): ReviewPopup = copy(
        account = account,
        model = if (choices?.models(account)?.contains(model) == true) model else "",
        effort = if (choices?.effortLevels(account)?.contains(effort) == true) effort else "",
    )

    /** The body of `POST /sessions/review`: the prompt as edited, and the choice. */
    val body: String get() = body(start = true)

    /** With [start] false the daemon stores the prompt and starts no turn. */
    fun body(start: Boolean): String {
        val o = sortedMapOf<String, Any?>("prompt" to prompt)
        if (!start) o["start"] = false
        if (account.isNotEmpty()) o["account"] = account
        if (model.isNotEmpty()) o["model"] = model
        if (effort.isNotEmpty()) o["effort"] = effort
        return Codec.body(o)
    }

    /** "work (claude) · opus · medium": what Start would use. */
    fun choiceLine(c: ChatChoices): String {
        val parts = arrayListOf(c.account(account)?.label ?: account)
        parts.add(ChatChoices.modelLabel(model, c.account(account)?.defaultModel ?: ""))
        if (showsEffort(c)) parts.add(effort.ifEmpty { "default effort" })
        return parts.joinToString(" · ")
    }
}
