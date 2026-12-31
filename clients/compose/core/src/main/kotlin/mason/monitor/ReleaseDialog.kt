// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Command
import mason.v1.CommandResult
import mason.v1.ReleaseCommand
import mason.v1.ReleaseCounts
import mason.v1.TrainReleases
import org.json.JSONArray
import org.json.JSONObject

/** The daemon's verdict on a typed version (`GET /releases/version?check=`). */
data class VersionVerdict(val ok: Boolean, val rule: String = "", val message: String = "") {
    companion object {
        /** The `check` object of the answer; null when it has none. */
        fun parse(json: String): VersionVerdict? {
            val c = runCatching { JSONObject(json).optJSONObject("check") }.getOrNull() ?: return null
            if (!c.has("ok")) return null
            return VersionVerdict(c.getBoolean("ok"), c.optString("rule"), c.optString("message"))
        }
    }
}

/** The landed and in-flight lists of one train (`GET /releases/accounting`). */
data class ReleaseAccounting(
    val sincePublic: List<Long> = emptyList(),
    val sincePublicCount: Int = 0,
    val sinceBuild: List<Long> = emptyList(),
    val sinceBuildCount: Int = 0,
    val inFlight: List<Long> = emptyList(),
) {
    companion object {
        private fun ids(a: JSONArray?): List<Long> = if (a == null) emptyList() else (0 until a.length()).map { a.getLong(it) }

        fun parse(json: String, train: String): ReleaseAccounting? {
            val ts = runCatching { JSONObject(json).optJSONArray("trains") }.getOrNull() ?: return null
            val all = (0 until ts.length()).map { ts.getJSONObject(it) }
            val t = all.firstOrNull { it.optString("train") == train } ?: all.singleOrNull() ?: return null
            val pub = t.optJSONObject("since_public")
            val build = t.optJSONObject("since_build")
            return ReleaseAccounting(
                sincePublic = ids(pub?.optJSONArray("tasks")), sincePublicCount = pub?.optInt("count") ?: 0,
                sinceBuild = ids(build?.optJSONArray("tasks")), sinceBuildCount = build?.optInt("count") ?: 0,
                inFlight = ids(t.optJSONArray("in_flight")),
            )
        }
    }
}

/** What the Release now dialog holds while it is open. */
data class ReleaseDialogState(
    val project: String,
    val train: String,
    /** The Version field, as typed. */
    val version: String,
    /** The build number, read-only. */
    val build: Long,
    val counts: ReleaseCounts = ReleaseCounts(),
    val verdict: VersionVerdict? = null,
    /** The text [verdict] answers; a verdict for older text is never kept. */
    val verdictFor: String? = null,
    val accounting: ReleaseAccounting? = null,
    val confirmEmpty: Boolean = false,
    val report: String? = null,
    val error: String? = null,
    val busy: Boolean = false,
) {
    companion object {
        fun of(project: String, t: TrainReleases) = ReleaseDialogState(
            project, t.name, t.next?.default_version ?: "", t.next?.build ?: 0, t.counts ?: ReleaseCounts(),
        )
    }
}

/**
 * The pure rules of the Release now dialog (#1701). The daemon decides what a version may be;
 * nothing here re-derives its rules. The Swift core has the same rules in `ReleaseDialog.swift`.
 */
object ReleaseDialog {
    const val START_ID = "release-start"
    const val DRY_RUN_ID = "release-dry-run"
    const val ACCOUNTING_ID = "release-accounting"
    const val EMPTY_CONFIRM = "Nothing has landed since the last build. Build anyway?"

    fun checkId(text: String) = "release-check:$text"

    /** What the button does. */
    fun sentence(destinations: List<String>): String {
        val d = if (destinations.isEmpty()) "the configured destinations" else destinations.joinToString(", ")
        return "This makes a private build: $d and a draft on GitHub. Making it public stays with you, on GitHub."
    }

    /** The red line under the Version field: the daemon's own message; null while the text is fine or no answer for exactly this text has come. */
    fun refusalLine(s: ReleaseDialogState): String? {
        val v = s.verdict ?: return null
        if (s.verdictFor != s.version || v.ok) return null
        return v.message.ifEmpty { "The daemon refuses this version." }
    }

    /** Build is on for the owner when the version is non-empty and the daemon did not refuse it. */
    fun canBuild(s: ReleaseDialogState, canAct: Boolean) =
        canAct && !s.busy && s.version.isNotBlank() && refusalLine(s) == null

    fun disabledReason(canAct: Boolean): String? = if (canAct) null else "Only the owner on a connected monitor can make a build."

    /** Nothing has landed since the last build: the build needs a second click. */
    fun isEmptyBuild(s: ReleaseDialogState) = (s.accounting?.sinceBuildCount ?: s.counts.since_build) == 0

    fun landedLine(title: String, ids: List<Long>, count: Int): String {
        if (count == 0) return "Nothing landed since $title"
        val list = if (ids.isEmpty()) "" else ": " + ids.joinToString(", ") { "#$it" }
        return "Landed since $title ($count)$list"
    }

    /** The in-flight tasks that miss this build and the count waiting on a person; null when neither. */
    fun missLine(s: ReleaseDialogState): String? {
        val ids = s.accounting?.inFlight ?: emptyList()
        val n = if (s.accounting != null) ids.size else s.counts.in_flight
        val parts = mutableListOf<String>()
        if (n > 0) {
            val names = if (ids.isEmpty()) "" else " (" + ids.joinToString(", ") { "#$it" } + ")"
            parts += "$n in-flight task${if (n == 1) "" else "s"}$names will miss this build"
        }
        if (s.counts.waiting > 0) parts += "${s.counts.waiting} waiting on a person"
        return if (parts.isEmpty()) null else parts.joinToString("; ")
    }

    /** The dry run's report, from `CommandResult.json` (the keys the CLI's `format_start` reads). */
    fun dryRunReport(json: String): String {
        val o = runCatching { JSONObject(json) }.getOrNull() ?: return "The dry run gave no report."
        val lines = mutableListOf("Dry run: ${o.optString("train")} ${o.optString("version")} (build ${o.opt("build") ?: "?"}), tag ${o.optString("tag")}")
        o.optJSONArray("gates")?.let { g ->
            for (i in 0 until g.length()) {
                val x = g.getJSONObject(i)
                lines += if (x.optBoolean("ok")) "ok: ${x.optString("gate")}" else "REFUSED ${x.optString("gate")}: ${x.optString("reason")}"
            }
        }
        o.optJSONArray("would_run")?.let { for (i in 0 until it.length()) lines += "would run: ${it.get(i)}" }
        o.optJSONArray("missing")?.let { for (i in 0 until it.length()) lines += "missing: ${it.get(i)}" }
        o.optString("note").takeIf { it.isNotEmpty() }?.let { lines += it }
        return lines.joinToString("\n")
    }

    fun checkPath(project: String, train: String, text: String): String {
        fun enc(s: String) = java.net.URLEncoder.encode(s, "UTF-8").replace("+", "%20")
        return "/releases/version?project=${enc(project)}&train=${enc(train)}&check=${enc(text)}"
    }
}

/** Open the dialog for a train of the selected project. */
fun MonitorModel.openReleaseDialog(train: TrainReleases) {
    if (project.isEmpty()) return
    releaseDialog = ReleaseDialogState.of(project, train)
    if (!canAct) return
    raw("GET", "/releases/accounting?project=$project&train=${train.name}", id = ReleaseDialog.ACCOUNTING_ID)
    checkReleaseVersion()
}

fun MonitorModel.closeReleaseDialog() { releaseDialog = null }

/** The Version field changed; the view asks for the verdict after its debounce. */
fun MonitorModel.setReleaseVersion(text: String) {
    val d = releaseDialog ?: return
    releaseDialog = d.copy(version = text, confirmEmpty = false, error = null)
}

fun MonitorModel.checkReleaseVersion() {
    val d = releaseDialog ?: return
    if (!canAct || d.version.isEmpty()) return
    raw("GET", ReleaseDialog.checkPath(d.project, d.train, d.version), id = ReleaseDialog.checkId(d.version))
}

private fun MonitorModel.releaseStart(d: ReleaseDialogState, dryRun: Boolean, allowEmpty: Boolean) {
    releaseDialog = d.copy(busy = true, error = null)
    send(Command(
        id = if (dryRun) ReleaseDialog.DRY_RUN_ID else ReleaseDialog.START_ID,
        release = ReleaseCommand(action = "start", project = d.project, train = d.train, version = d.version, dry_run = dryRun, allow_empty = allowEmpty),
    ))
}

/** Build: an empty build asks first; the second press sends `allow_empty`. */
fun MonitorModel.buildRelease() {
    val d = releaseDialog ?: return
    if (!ReleaseDialog.canBuild(d, canAct)) return
    if (ReleaseDialog.isEmptyBuild(d) && !d.confirmEmpty) {
        releaseDialog = d.copy(confirmEmpty = true)
        return
    }
    releaseStart(d, dryRun = false, allowEmpty = d.confirmEmpty)
}

/** Dry run: the report only; never a real start. */
fun MonitorModel.dryRunRelease() {
    val d = releaseDialog ?: return
    if (!ReleaseDialog.canBuild(d, canAct)) return
    releaseStart(d, dryRun = true, allowEmpty = ReleaseDialog.isEmptyBuild(d))
}

/** The answers of the dialog's and the picker's commands; ignores every other id. */
fun MonitorModel.handleReleases(r: CommandResult) {
    val d = releaseDialog
    when {
        r.id.startsWith("release-check:") -> {
            val text = r.id.removePrefix("release-check:")
            // An answer for older text is dropped.
            if (d == null || d.version != text) return
            releaseDialog = d.copy(
                verdict = if (r.ok) VersionVerdict.parse(r.json) else VersionVerdict(false, message = r.error),
                verdictFor = text,
            )
        }
        r.id == Releases.NIGHT_COMMAND_ID -> releaseNightAnswer = Releases.nightAnswer(r.ok, r.json, r.error)
        r.id == ReleaseDialog.ACCOUNTING_ID -> if (d != null && r.ok) releaseDialog = d.copy(accounting = ReleaseAccounting.parse(r.json, d.train))
        r.id == ReleaseDialog.START_ID -> if (d != null) releaseDialog = if (r.ok) null else d.copy(busy = false, error = r.error)
        r.id == ReleaseDialog.DRY_RUN_ID -> if (d != null) {
            releaseDialog = if (r.ok) d.copy(busy = false, report = ReleaseDialog.dryRunReport(r.json)) else d.copy(busy = false, error = r.error)
        }
        r.id == ReleasePlans.LIST_ID -> releasePlan?.let { if (r.ok) releasePlan = it.copy(plans = ReleasePlans.planLines(r.json)) }
        r.id == ReleasePlans.CREATE_ID -> releasePlan?.let { releasePlan = if (r.ok) null else it.copy(busy = false, error = r.error) }
    }
}
