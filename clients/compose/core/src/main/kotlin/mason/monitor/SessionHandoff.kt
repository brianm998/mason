// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CommandResult

/** Where an agent session opens: the provider's own app, or MASON's chat. A preference of this monitor. */
enum class SessionTarget(val wire: String, val title: String) {
    NATIVE_APP("app", "Native app"),
    MASON("mason", "MASON");

    companion object {
        fun of(wire: String?): SessionTarget = entries.firstOrNull { it.wire == wire } ?: NATIVE_APP
    }
}

/** The button that was pressed, so what happened is said beside it. */
sealed interface SessionOrigin {
    data class Task(val task: Long) : SessionOrigin
    data object Banner : SessionOrigin
    data object Panel : SessionOrigin
    data object Review : SessionOrigin
    data class Help(val task: Long) : SessionOrigin
    data class Diagnosis(val id: String) : SessionOrigin
    data object History : SessionOrigin
}

/** The one line said after a session was asked for. [briefFile] is set when the app resumed the agent's session, so it was given no prompt. */
data class HandoffNotice(
    val session: Long,
    val origin: SessionOrigin,
    val text: String,
    val briefFile: String? = null,
    val prompt: String = "",
)

/** What `mason session handoff` ended with. */
data class CliResult(val code: Int, val stdout: String = "", val stderr: String = "")

/** What the CLI's `--json` line says of the hand-off. */
data class HandoffAnswer(
    val provider: String,
    val folder: String,
    val session: String?,
    val prompt: String,
    val briefFile: String,
    val resumed: Boolean,
) {
    val app: String get() = when (provider) {
        "claude" -> "Claude"
        "codex" -> "Codex"
        else -> provider.ifEmpty { "provider's" }
    }

    /** The provider's command line in the session's folder, for a terminal; null for another provider. */
    val terminalArgv: List<String>? get() {
        val q = OpenSession::quote
        val command = when (provider) {
            "claude" -> if (session != null) "claude --resume ${q(session)}" else "claude ${q(prompt)}"
            "codex" -> if (session != null) "codex resume ${q(session)}" else "codex ${q(prompt)}"
            else -> return null
        }
        return listOf("/bin/sh", "-c", "cd ${q(folder)} && exec $command")
    }

    companion object {
        fun parse(line: String): HandoffAnswer? {
            val o = Codec.json(line) ?: return null
            return HandoffAnswer(
                provider = o["provider"] as? String ?: return null,
                folder = o["folder"] as? String ?: return null,
                session = o["session"] as? String,
                prompt = o["prompt"] as? String ?: "",
                briefFile = o["brief_file"] as? String ?: "",
                resumed = o["resumed"] as? Boolean ?: false,
            )
        }
    }
}

/** One request to open a session. [startReview]: a review created without a turn, which MASON's chat must start itself. */
internal data class HandoffRequest(
    val session: Long,
    val origin: SessionOrigin,
    val seed: String?,
    val confirm: Boolean,
    val startReview: Boolean,
)

/** Kinds whose agent needs MASON's own tools (the daemon refuses to hand them off). */
private val MASON_ONLY_KINDS = setOf("newproject", "newproject_plan", "release-setup", "ci-setup", "steps")

private const val REVIEW_START_TEXT = "Go ahead with the review above."
private const val OTHER_MACHINE = "The daemon is on another machine, so this is MASON's chat."

/** Can this monitor open a provider's app at all? Not Android, which sets no runner. */
val MonitorModel.canHandOff: Boolean get() = cliRunner != null

/** Would a session asked for now go to the app? */
internal val MonitorModel.opensInNativeApp: Boolean
    get() = sessionTarget == SessionTarget.NATIVE_APP && canHandOff && localDaemon && readOnlyReason == null

/** The app a session is handed off to ("Claude" or "Codex"), or "". The pushed list of open sessions is the newer word. */
fun MonitorModel.handoffApp(session: Long): String =
    header?.active_sessions?.firstOrNull { it.id == session }?.handoff_app
        ?: ownerSession?.takeIf { it.id == session }?.handoffApp
        ?: ""

/**
 * The one place that decides where an agent session opens. [again] is Open again, which asks for
 * the app whatever the setting.
 */
fun MonitorModel.openSession(
    id: Long,
    origin: SessionOrigin,
    kind: String = "",
    seed: String? = null,
    confirm: Boolean = false,
    startReview: Boolean = false,
    again: Boolean = false,
) {
    val h = HandoffRequest(id, origin, seed, confirm, startReview)
    handoffNotice = null
    val wanted = again || sessionTarget == SessionTarget.NATIVE_APP
    val run = cliRunner
    if (!wanted || run == null || readOnlyReason != null || kind in MASON_ONLY_KINDS) return openInMason(h)
    if (!localDaemon) return openInMason(h, OTHER_MACHINE)
    say(h, "Opening the session…")
    // The runner always ends, so a second click waits for it.
    if (handingOff.containsKey(id)) return
    handingOff[id] = h
    val argv = listOf(cliPath, "session", "handoff", id.toString(), "--json") + if (confirm) listOf("--confirm") else emptyList()
    background.execute {
        val result = runCatching { run(argv) }.getOrElse { CliResult(-1, stderr = it.message ?: "mason did not start") }
        ui.execute { cliEnded(h, result) }
    }
}

private fun MonitorModel.say(h: HandoffRequest, text: String, brief: String? = null, prompt: String = "") {
    handoffNotice = HandoffNotice(h.session, h.origin, text, brief, prompt)
}

private fun MonitorModel.openInMason(h: HandoffRequest, why: String? = null) {
    if (h.origin == SessionOrigin.Review) cancelReview()
    openOwnerSession(h.session, h.seed)
    if (h.startReview) sendOwnerMessage(REVIEW_START_TEXT)
    if (why != null) say(h, why)
}

private fun MonitorModel.opened(h: HandoffRequest, text: String, brief: String? = null, prompt: String = "") {
    say(h, text, brief, prompt)
    // The chat of this session, when it is the one on screen, now shows the hand-off.
    if (ownerSessionDialog == h.session) raw("GET", "/sessions/${h.session}", id = "osession:${h.session}")
    if (h.origin == SessionOrigin.Review) reviewPopup = reviewPopup?.copy(handedOff = true, starting = false)
}

/** The daemon refused beside a running step: ask on the task page, else use the chat. */
private fun MonitorModel.stepRunning(h: HandoffRequest) {
    val origin = h.origin
    if (origin is SessionOrigin.Task && !h.confirm) {
        handoffNotice = null
        chatStepRunning = origin.task
    } else {
        openInMason(h, "The task's step is running, so this is MASON's chat.")
    }
}

private fun MonitorModel.cliEnded(h: HandoffRequest, r: CliResult) {
    // Dropped when the monitor was paired with another daemon in the meantime.
    if (handingOff.remove(h.session) !== h) return
    val answer = r.stdout.lines().asReversed().firstNotNullOfOrNull { HandoffAnswer.parse(it) }
    val said = r.stderr.lines().lastOrNull { it.isNotBlank() }?.trim()
    when {
        r.code == 0 -> {
            val app = answer?.app ?: "the app"
            if (answer?.resumed == true) {
                opened(h, "Opened in $app. The session was resumed, so the app was given no prompt.", answer.briefFile, answer.prompt)
            } else {
                opened(h, "Opened in $app.")
            }
        }
        // The CLI's exit code for "no app handles the link".
        r.code == 3 -> openInTerminal(h, answer)
        "needs a confirm" in r.stderr -> stepRunning(h)
        "on another host" in r.stderr -> openInMason(h, OTHER_MACHINE)
        else -> openInMason(h, "The app could not be opened (${said ?: "mason exited ${r.code}"}), so this is MASON's chat.")
    }
}

private fun MonitorModel.openInTerminal(h: HandoffRequest, answer: HandoffAnswer?) {
    val app = answer?.app ?: "provider's"
    val neither = "The $app app and a terminal could not be opened, so this is MASON's chat."
    val argv = answer?.terminalArgv
    val launch = launcher
    if (argv == null || launch == null) return openInMason(h, neither)
    background.execute {
        val ok = runCatching { launch(argv) }.getOrDefault(false)
        ui.execute {
            if (ok) opened(h, "The $app app could not be opened, so this is in a terminal.") else openInMason(h, neither)
        }
    }
}

/** The daemon's answers to Done and Continue in MASON. */
internal fun MonitorModel.handleHandoff(r: CommandResult) {
    val done = r.id.startsWith("handoff-done:")
    if (!done && !r.id.startsWith("handoff-continue:")) return
    val id = r.id.substringAfter(':').toLongOrNull() ?: return
    if (!r.ok) {
        ownerSessionError = r.error
        handoffNotice = HandoffNotice(id, SessionOrigin.Panel, r.error)
        return
    }
    handoffNotice = null
    if (!done) openOwnerSession(id)
    else if (ownerSessionDialog == id) raw("GET", "/sessions/$id", id = "osession:$id")
}

/** Open again, for a handed-off session. */
fun MonitorModel.openAgain(id: Long, origin: SessionOrigin) = openSession(id, origin, again = true)

/** Done: end the hand-off. */
fun MonitorModel.endHandoff(id: Long) {
    raw("POST", "/sessions/$id/done", id = "handoff-done:$id", json = "{}")
}

/** End the hand-off, then open MASON's chat. */
fun MonitorModel.continueInMason(id: Long) {
    raw("POST", "/sessions/$id/done", id = "handoff-continue:$id", json = "{}")
}

/** Copy the brief the app was not given: the file's text, or the prompt that names it. */
fun MonitorModel.copyBrief() {
    val n = handoffNotice ?: return
    val file = n.briefFile ?: return
    background.execute {
        val text = runCatching { java.io.File(file).readText() }.getOrDefault(n.prompt)
        ui.execute { copier?.invoke(text) }
    }
}
