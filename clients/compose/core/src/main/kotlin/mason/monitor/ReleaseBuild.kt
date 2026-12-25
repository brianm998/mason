// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.BuildDownloads
import mason.v1.Command
import mason.v1.DownloadAsset
import mason.v1.ReleaseCommand
import mason.v1.ReleaseRunView
import mason.v1.ReleaseStepView
import mason.v1.ReleaseView

/**
 * The pure rules of the release build page (#1702): which buttons are safe, what the failure box
 * says, how a step line reads, how the history groups, and the commands the buttons send. The
 * daemon decides the outcome and the next safe action in words (`ReleaseErrors.next_action`);
 * nothing here re-derives a pipeline rule. The Swift core has the same rules in `ReleaseBuild.swift`.
 * There is no Publish action: publishing a draft is the owner's step on GitHub (decision 1880).
 */
object ReleaseBuild {
    /** A button the page may offer. [command] is the daemon's release command (#1698). */
    enum class Action(val id: String, val label: String, val command: String) {
        RerunFailedJobs("rerun-failed-jobs", "Re-run failed jobs", "retry"),
        Retry("retry", "Retry", "retry"),
        Watch("watch", "Watch", "watch"),
        ClearFailed("clear-failed", "Clear failed", "clear-failed"),
    }

    /** The buttons that are safe for this outcome and visibility, in order. */
    fun buttons(outcome: String, visibility: String): List<Action> = when (outcome) {
        "failed-before-upload" -> listOf(Action.Retry)
        // The kept draft is what Re-run failed jobs works on and Clear failed deletes.
        "failed-after-upload" ->
            if (visibility == "discarded") listOf(Action.Watch) else listOf(Action.RerunFailedJobs, Action.Watch, Action.ClearFailed)
        "unconfirmed" -> listOf(Action.Watch)
        else -> emptyList()
    }

    fun buttons(v: ReleaseView): List<Action> = buttons(v.outcome, v.visibility)

    /** A build that has not ended: no outcome yet. */
    fun isRunning(v: ReleaseView): Boolean = v.found && v.outcome.isEmpty()

    fun headline(v: ReleaseView): String = "${v.project} ${v.version} (b${v.build})" + if (v.tag.isEmpty()) "" else " · ${v.tag}"

    /** "1.2s", "45s", "3m 05s". */
    fun duration(ms: Long): String {
        if (ms < 1000) return "$ms ms"
        if (ms < 10_000) return "${ms / 1000}.${(ms % 1000) / 100}s"
        val s = ms / 1000
        if (s < 60) return "${s}s"
        return "${s / 60}m ${(s % 60).toString().padStart(2, '0')}s"
    }

    /** "build: failed, 10s of typical 8s": "of typical X" only when the daemon has a typical time. */
    fun stepLine(s: ReleaseStepView): String {
        var t = "${s.name}: ${s.state}"
        if (s.state != "skipped" || s.elapsed_ms > 0) t += ", ${duration(s.elapsed_ms)}"
        if (s.typical_ms > 0) t += " of typical ${duration(s.typical_ms)}"
        if (s.reason.isNotEmpty()) t += " (${s.reason})"
        return t
    }

    fun failedStep(v: ReleaseView): ReleaseStepView? = v.steps.firstOrNull { it.state == "failed" }

    /** The most log lines the failure box shows. */
    const val FAILURE_LINES = 40

    fun lastLines(v: ReleaseView): List<String> = v.log_tail.takeLast(FAILURE_LINES)

    class Failure(val step: String, val lines: List<String>, val messages: List<String>, val nextAction: String)

    /** The failure box: null unless the build ended with something to say. The text is the daemon's next action, verbatim. */
    fun failure(v: ReleaseView): Failure? {
        val next = v.errors?.next_action.orEmpty()
        if (v.outcome.isEmpty() || next.isEmpty()) return null
        return Failure(failedStep(v)?.name.orEmpty(), lastLines(v), v.errors?.messages.orEmpty(), next)
    }

    const val DRAFT_LABEL = "Open on GitHub to publish"
    const val DRAFT_MISSING = "The draft's link is not in the view yet."
    const val JOBS_MISSING = "The jobs of each run are not in the view yet."

    /** The draft's link, or null when the view has none. */
    fun draftLink(v: ReleaseView): String? = v.draft_url.ifEmpty { null }

    fun visibilityText(v: ReleaseView): String = v.visibility.ifEmpty { "unknown" }

    class HistoryBuild(val text: String, val isPublic: Boolean, val id: Long)
    class HistoryGroup(val version: String, val builds: List<HistoryBuild>)

    /** The train's builds grouped by version, the public build marked. Superseded drafts cannot be greyed yet: the view's builds carry no visibility (decision 1880). */
    fun history(v: ReleaseView): List<HistoryGroup> = v.history.map { row ->
        HistoryGroup(row.version, row.builds.map { b ->
            val pub = row.public_build != 0L && b.build == row.public_build
            HistoryBuild("b${b.build}" + if (pub) " (public)" else "", pub, b.id)
        })
    }

    fun runText(r: ReleaseRunView): String = "${r.step}: ${r.provider} run ${r.run_id}"

    // ---- commands ----

    private fun cmd(v: ReleaseView, action: String, answer: String = "", planAction: String = "") =
        Command(release = ReleaseCommand(action = action, project = v.project, train = v.train, id = v.id.toString(), answer = answer, plan_action = planAction))

    /** The command a button sends. Re-run failed jobs is the retry command. */
    fun command(a: Action, v: ReleaseView): Command = cmd(v, a.command)

    /** Notes: Edit sends the text in `answer`. */
    fun notesEdit(v: ReleaseView, text: String): Command = cmd(v, "notes-edit", answer = text)

    /** Notes: Regenerate; `force` (after the owner confirmed replacing edits) is `plan_action = "force"`. */
    fun notesRegenerate(v: ReleaseView, force: Boolean): Command = cmd(v, "notes-regenerate", planAction = if (force) "force" else "")

    /** Regenerating over edited notes needs the owner's confirmation first. */
    fun regenerateNeedsConfirm(v: ReleaseView): Boolean = v.notes_edited

    // ---- cleanup of superseded drafts (#1696) ----

    const val CLEANUP_PATH = "/releases/cleanup"
    const val LIST_ID = "release-cleanup-list"
    const val RUN_ID = "release-cleanup-run"

    private fun q(s: String) = "\"" + s.replace("\\", "\\\\").replace("\"", "\\\"") + "\""

    /** The body of the cleanup call: the list (no `confirm`) first, then `confirm: true` once the owner has seen the list. */
    fun cleanupBody(project: String, train: String, confirm: Boolean): String =
        "{" + (if (confirm) "\"confirm\":true," else "") + "\"project\":${q(project)},\"train\":${q(train)}}"

    /** "b3 v1.1.0-3" for each draft the list call would delete. */
    fun cleanupDrafts(json: String): List<String> {
        val rows = Codec.json(json)?.get("would_delete") as? List<*> ?: return emptyList()
        return rows.mapNotNull { r ->
            val m = r as? Map<*, *> ?: return@mapNotNull null
            "b${(m["build"] as? Number)?.toLong() ?: 0} ${m["tag"] as? String ?: ""}"
        }
    }

    /**
     * The daemon's answer to Re-run failed jobs or Retry, and the build that was pressed: the
     * reply's note (rerun, or the new build and why), or why it was refused. Null for any other result.
     */
    fun retryReply(r: mason.v1.CommandResult): Pair<Long, String>? {
        val prefix = "act:release_retry:"
        if (!r.id.startsWith(prefix)) return null
        val build = r.id.removePrefix(prefix).substringAfterLast('/').substringBefore(':').toLongOrNull() ?: return null
        if (!r.ok) return build to r.error
        return build to (Codec.json(r.json)?.get("note") as? String ?: "")
    }

    // ---- downloads (D7) ----

    /** What the Downloads block of the page shows. */
    sealed class DownloadsState {
        /** No block: no GitHub repo, a failed build, or nothing known. */
        object Hidden : DownloadsState()
        /** A draft: only the owner's own fetches count, so no counts are shown. */
        object NotPublic : DownloadsState()
        /** Counts shown; greyed for a superseded or discarded build. */
        data class Shown(val greyed: Boolean) : DownloadsState()
    }

    const val NOT_PUBLIC_TEXT = "Not public yet"

    fun downloadsState(visibility: String, hasDownloads: Boolean): DownloadsState = when {
        !hasDownloads -> DownloadsState.Hidden
        visibility == "draft" -> DownloadsState.NotPublic
        visibility == "public" -> DownloadsState.Shown(false)
        visibility == "superseded" || visibility == "discarded" -> DownloadsState.Shown(true)
        else -> DownloadsState.Hidden
    }

    fun downloadsState(v: ReleaseView): DownloadsState = downloadsState(v.visibility, v.downloads != null)

    /** "146 downloads", "1 download", "no downloads yet". */
    fun downloadsLine(d: BuildDownloads): String = when (d.total) {
        0L -> "no downloads yet"
        1L -> "1 download"
        else -> "${d.total} downloads"
    }

    /** "app.pkg · macos · 106". */
    fun assetLine(a: DownloadAsset): String = "${a.name} · ${a.platform} · ${a.total}"

    /** The Day / Week / Month bars: no platform split, a build has none per period. */
    fun downloadBars(d: BuildDownloads): List<DownloadsRules.Bar> {
        val rows = listOf("Day" to d.day_total, "Week" to d.week_total, "Month" to d.month_total)
        val top = rows.maxOf { it.second }.toDouble()
        return rows.map { (name, n) ->
            DownloadsRules.Bar(name, 0.0, 0.0, 0.0, 0.0, if (top > 0) n / top else 0.0, "$name: $n ${if (n == 1L) "download" else "downloads"}")
        }
    }

    fun downloadsLinkText(v: ReleaseView): String = "Downloads for ${v.project}"

    fun id(name: String) = "release-build:$name"
}

/** Press a button of the release page. */
fun MonitorModel.pressRelease(a: ReleaseBuild.Action, v: ReleaseView): Boolean {
    if (a.command == "retry") releaseRetryReplies = releaseRetryReplies - v.id
    return send(ReleaseBuild.command(a, v))
}

/** Keeps the answer to a retry for the build's page. */
internal fun MonitorModel.handleReleaseRetry(r: mason.v1.CommandResult) {
    ReleaseBuild.retryReply(r)?.let { releaseRetryReplies = releaseRetryReplies + it }
}

/** Delete superseded drafts, step one: ask the daemon what it would delete. Owner only. */
fun MonitorModel.listSupersededDrafts(v: ReleaseView) {
    if (!canAct) return
    raw("POST", ReleaseBuild.CLEANUP_PATH, id = ReleaseBuild.LIST_ID, json = ReleaseBuild.cleanupBody(v.project, v.train, false))
}

/** Step two, after the owner saw the list and confirmed. */
fun MonitorModel.deleteSupersededDrafts(v: ReleaseView) {
    if (!canAct) return
    raw("POST", ReleaseBuild.CLEANUP_PATH, id = ReleaseBuild.RUN_ID, json = ReleaseBuild.cleanupBody(v.project, v.train, true))
}

/** The answer to a cleanup call. */
internal fun MonitorModel.handleReleaseCleanup(r: mason.v1.CommandResult) {
    when (r.id) {
        ReleaseBuild.LIST_ID ->
            if (r.ok) {
                val l = ReleaseBuild.cleanupDrafts(r.json)
                releaseCleanupList = l
                releaseCleanupResult = if (l.isEmpty()) "No superseded drafts to delete." else null
            } else {
                releaseCleanupList = null
                releaseCleanupResult = r.error
            }
        ReleaseBuild.RUN_ID -> {
            releaseCleanupList = null
            releaseCleanupResult = if (r.ok) "Deleted the superseded drafts." else r.error
        }
    }
}
