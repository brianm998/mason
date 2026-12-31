// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ReleaseCounts
import mason.v1.ReleaseFailure
import mason.v1.ReleaseRef
import mason.v1.ReleasesView
import mason.v1.SetupState
import mason.v1.TrainReleases

/**
 * The pure rules of the Releases block and page (#1691): what each line says, whether the gear and
 * Release now are enabled, and what the gear opens. The daemon computes the numbers; nothing here
 * re-derives a pipeline rule. The Swift core has the same rules in `Releases.swift`.
 */
object Releases {
    // The Tonight card (task 4299): the daemon decides every value; these only word and name them.
    const val TONIGHT_CARD_ID = "releases-tonight"
    const val TONIGHT_ANSWER_ID = "releases-tonight:answer"
    /** The command id of First tonight, Skip tonight and Undo, whose answer the card shows. */
    const val NIGHT_COMMAND_ID = "release-night"

    /** [what]: `first`, `skip` or `clear`. */
    fun nightButtonId(what: String, project: String) = "releases-tonight:$what:$project"

    fun nightRowId(r: mason.v1.ReleaseNightRow) = "releases-tonight:row:${r.project}/${r.train}"

    /** "1. star · 3 tickets · waiting". */
    fun nightRowText(r: mason.v1.ReleaseNightRow): String {
        val tickets = if (r.tickets == 1L) "1 ticket" else "${r.tickets} tickets"
        val asked = if (r.request == "first") " · asked first" else ""
        return "${r.position}. ${r.name} · $tickets · ${r.state}$asked"
    }

    /** What to show of the daemon's answer to a request: its notes, or why it refused. */
    fun nightAnswer(ok: Boolean, json: String, error: String): String {
        if (!ok) return error
        val notes = (Codec.json(json)?.get("notes") as? List<*>).orEmpty()
        return notes.filterIsInstance<String>().joinToString("\n")
    }

    enum class Dot { Idle, Running, Failed, Unconfirmed, Unconfigured }

    data class Gear(val enabled: Boolean, val label: String)
    data class ReleaseNowState(val enabled: Boolean, val reason: String)
    data class CountKind(val kind: String, val title: String, val n: Int)

    /** The trains to draw: the view's own, or one stand-in train carrying the project's setup state when the view has none. */
    fun trains(v: ReleasesView): List<TrainReleases> {
        // A project with a GitHub repo and no (finished) release setup still shows its downloads (#2483).
        val d = v.downloads
        if (v.trains.isNotEmpty()) {
            if (d == null) return v.trains
            return v.trains.map { if (it.setup != SetupState.SETUP_CONFIGURED && it.downloads == null) it.copy(downloads = d) else it }
        }
        if (v.setup == SetupState.SETUP_CONFIGURED || v.setup == SetupState.SETUP_UNSPECIFIED) return emptyList()
        return listOf(TrainReleases(name = v.project, setup = v.setup, problem = v.problem, downloads = d))
    }

    /**
     * One project's view per entry: with no project selected the daemon's per-project entries (`projects`); a
     * selected project gets its own single view (which has no entries), and an entry named [selected] narrows a
     * full view to it.
     */
    fun projectViews(v: ReleasesView?, selected: String): List<ReleasesView> {
        if (v == null) return emptyList()
        // A view with no entries is the daemon's answer for the selected project alone: it is its own entry.
        if (v.projects.isEmpty()) return listOf(v)
        return if (selected.isEmpty()) v.projects else v.projects.filter { it.project == selected }
    }

    data class Card(val project: String, val train: TrainReleases)

    /** The cards of the page: one per train of every project whose setup is configured. */
    fun cards(views: List<ReleasesView>): List<Card> =
        views.flatMap { v -> trains(v).filter { it.setup == SetupState.SETUP_CONFIGURED }.map { Card(v.project, it) } }

    /** The final "Not set up" card's entries: each project with no release train (none, or being set up). */
    fun unconfigured(views: List<ReleasesView>): List<Card> = views.mapNotNull { v ->
        val ts = trains(v)
        if (ts.isEmpty() || ts.any { it.setup == SetupState.SETUP_CONFIGURED }) null else Card(v.project, ts[0])
    }

    data class SidebarRow(val project: String, val train: TrainReleases, val count: Int)

    /** The sidebar block's rows: every configured train of every project, or all trains of the selected project. */
    fun sidebarRows(v: ReleasesView?, selected: String): List<SidebarRow> =
        projectViews(v, selected).flatMap { pv ->
            val ts = trains(pv).filter { selected.isNotEmpty() || it.setup == SetupState.SETUP_CONFIGURED }
            ts.map { SidebarRow(pv.project, it, ts.size) }
        }

    const val UNCONFIGURED_CARD_ID = "releases-unconfigured"
    const val UNCONFIGURED_TITLE = "Not set up"
    fun setupButtonId(project: String) = "releases-setup-button:$project"

    /** "1.0.0 (b1)". */
    fun buildText(r: ReleaseRef): String = "${r.version} (b${r.build})"

    /** The project alone when it has one train, "project/train" otherwise. */
    fun label(project: String, train: TrainReleases, trainCount: Int): String =
        if (trainCount > 1) "$project/${train.name}" else project

    /** "public 0.4.2 (b17)", or "no public release". */
    fun publicText(t: TrainReleases): String = t.last_public?.let { "public ${buildText(it)}" } ?: "no public release"

    /** "2 drafts", "1 draft", or null when there are none. */
    fun draftsText(t: TrainReleases): String? {
        val n = t.drafts?.count ?: 0
        return if (n == 0) null else "$n draft${if (n == 1) "" else "s"}"
    }

    /** The count parts, zero ones left out. */
    fun countParts(c: ReleaseCounts): List<String> = buildList {
        if (c.since_public > 0) add("${c.since_public} new since public")
        if (c.since_build > 0) add("${c.since_build} since last build")
        if (c.in_flight > 0) add("${c.in_flight} in flight")
        if (c.waiting > 0) add("${c.waiting} waiting on you")
    }

    /** "building 1.1.0 (b3): build 14 of 22 steps" while a build runs, else null. The view has steps, not minutes (decision 1857). */
    fun buildingLine(t: TrainReleases): String? {
        if (t.phase != "running") return null
        val next = t.next
        var s = "building ${next?.default_version.orEmpty()} (b${next?.build ?: 0})"
        val plan = t.plan
        if (plan != null && plan.total > 0) s += ": build ${plan.done} of ${plan.total} steps"
        return s
    }

    /** One sidebar row's text, or the building line while a build runs. */
    fun sidebarLine(project: String, train: TrainReleases, trainCount: Int = 1): String {
        val name = label(project, train, trainCount)
        when (train.setup) {
            SetupState.SETUP_NONE -> return "$name · not set up"
            SetupState.SETUP_SETTING_UP -> return "$name · setting up"
            else -> {}
        }
        buildingLine(train)?.let { return "$name · $it" }
        val parts = mutableListOf(name, publicText(train))
        draftsText(train)?.let { parts += it }
        train.counts?.let { parts += countParts(it) }
        return parts.joinToString(" · ")
    }

    fun statusDot(t: TrainReleases): Dot {
        if (t.setup != SetupState.SETUP_CONFIGURED) return Dot.Unconfigured
        // An open failure shows while a newer build runs (#3758).
        t.failure?.let { return if (isWarning(it)) Dot.Unconfirmed else Dot.Failed }
        return when (t.phase) {
            "running" -> Dot.Running
            "failed" -> Dot.Failed
            else -> Dot.Idle
        }
    }

    /** An unconfirmed build is drawn in the warning colour, a failed one in the error colour. */
    fun isWarning(f: ReleaseFailure): Boolean = f.outcome == "unconfirmed"

    /** What the failed build shipped. Only a destination job that succeeded is called uploaded. */
    fun shippedText(f: ReleaseFailure): String {
        val parts = listOf("Uploaded" to f.uploaded, "Not uploaded" to f.not_uploaded, "Not known" to f.not_known)
            .filter { it.second.isNotEmpty() }
            .map { "${it.first}: ${it.second.joinToString(", ")}." }
        if (parts.isNotEmpty()) return parts.joinToString(" ")
        return if (f.outcome == "failed-before-upload") "Nothing was uploaded." else "What was uploaded is not known."
    }

    fun failureId(project: String) = "releases:failure:$project"

    /**
     * The gear: on a configured project it opens the Pipeline editor, on one with no releases it asks whether to
     * start the setup chat (#1692). While a setup is under way the card's Open chat button is the way in.
     */
    fun gear(setup: SetupState): Gear = when (setup) {
        SetupState.SETUP_CONFIGURED -> Gear(true, "Release settings")
        SetupState.SETUP_SETTING_UP -> Gear(false, "Setting up")
        SetupState.SETUP_UNSPECIFIED -> Gear(false, "Loading")
        else -> Gear(true, "Set up releases")
    }

    /** The status line of a card that is not configured. */
    fun statusText(setup: SetupState): String = when (setup) {
        SetupState.SETUP_SETTING_UP -> "Setting up"
        SetupState.SETUP_UNSPECIFIED -> "Loading…"
        else -> "Not set up"
    }

    /** What the confirmation asks (#1692). */
    fun confirmSetupText(project: String): String =
        "This will start an LLM session to help set up releases for $project. Continue?"

    /** The setup steps of a card being set up with their states, from the daemon's `outlook` line. */
    fun setupProgress(t: TrainReleases): List<Pair<String, String>> {
        if (t.setup != SetupState.SETUP_SETTING_UP) return emptyList()
        return t.outlook.split(" · ").mapNotNull { part ->
            val kv = part.split(": ")
            if (kv.size == 2) kv[0] to kv[1] else null
        }
    }

    /** The open release-setup session of [project], from the header's active sessions. */
    fun setupSession(sessions: List<mason.v1.ActiveSession>, project: String): Long? =
        sessions.firstOrNull { it.kind == "release-setup" && it.label == "Release setup: $project" }?.id

    fun setupOpenId(project: String) = "releases-setup-open:$project"
    fun setupProgressId(project: String) = "releases-setup-progress:$project"

    /** Release now: on only when the daemon says so, else its reason. */
    fun releaseNow(t: TrainReleases): ReleaseNowState {
        val r = t.release_now
        val on = r?.enabled ?: false
        return ReleaseNowState(on, if (on) "" else r?.reason.orEmpty())
    }

    /** "next 1.1.0 (b3)", empty when the view has none. */
    fun nextText(t: TrainReleases): String {
        val n = t.next ?: return ""
        return if (n.default_version.isEmpty()) "" else "next ${n.default_version} (b${n.build})"
    }

    /** The count kinds on the page, in order. */
    fun countKinds(c: ReleaseCounts): List<CountKind> = listOf(
        CountKind("since-public", "landed since public", c.since_public),
        CountKind("since-build", "landed since last build", c.since_build),
        CountKind("in-flight", "in flight", c.in_flight),
        CountKind("waiting", "waiting on you", c.waiting),
    )

    fun sidebarId(project: String) = "sidebar:releases:$project"
    fun countsId(kind: String, project: String) = "releases:counts:$kind:$project"
    fun gearId(project: String) = "releases-gear:$project"
    fun cardId(project: String) = "releases-card:$project"
}

/**
 * The one hook behind every gear: a configured project opens the release settings sheet; one with no releases asks
 * first (`releaseSetupAsk`, #1692).
 */
fun MonitorModel.openReleaseSetup(setup: SetupState, p: String = project): Boolean {
    if (!Releases.gear(setup).enabled) return false
    if (setup == SetupState.SETUP_CONFIGURED) {
        if (p.isNotEmpty() && project != p) project = p
        releaseTriggerDiff = null
        releaseTriggerNotice = null
        releaseSettingsOpen = true
    } else {
        if (p.isEmpty()) return false
        releaseSetupAsk = p
    }
    return true
}

/** The "Set up release" button of a project with no release train: ask for that project. */
fun MonitorModel.openReleaseSetupFor(p: String): Boolean = openReleaseSetup(SetupState.SETUP_NONE, p)

/** The answer to the confirmation: Yes starts the setup session, No does nothing. */
fun MonitorModel.confirmReleaseSetup(yes: Boolean) {
    val p = releaseSetupAsk ?: return
    releaseSetupAsk = null
    if (!yes) return
    send(mason.v1.Command(release = mason.v1.ReleaseCommand(action = "setup-start", project = p)))
}

/** First tonight (`first`), Skip tonight (`skip`) or Undo (`clear`) on a row of the Tonight card. */
fun MonitorModel.askTonight(what: String, p: String) {
    if (!canAct) return
    releaseNightAnswer = null
    send(mason.v1.Command(id = Releases.NIGHT_COMMAND_ID, release = mason.v1.ReleaseCommand(action = "night-$what", projects = listOf(p))))
}

/** The card's Open chat button: the project's setup session, when the header lists one. */
fun MonitorModel.openReleaseSetupChat(p: String): Boolean {
    val id = Releases.setupSession(header?.active_sessions ?: emptyList(), p) ?: return false
    openOwnerSession(id)
    return true
}

/** The sheet's link: close it and open the Pipeline editor on its Release tab. */
fun MonitorModel.openReleaseTab() {
    releaseSettingsOpen = false
    editorTabRequest = "Release"
    go(Page.Pipeline)
}

/** Ask what a trigger change would write, without writing it. */
fun MonitorModel.previewReleaseTriggers(t: ReleaseSettings.Triggers) =
    raw("POST", SettingsPayload.path(editorProject), id = "release-trigger-preview", json = ReleaseSettings.body(t, preview = true))

/** Write a trigger change the owner has seen the preview of. */
fun MonitorModel.saveReleaseTriggers(t: ReleaseSettings.Triggers) =
    raw("POST", SettingsPayload.path(editorProject), id = "release-trigger-save", json = ReleaseSettings.body(t, preview = false))

/**
 * The "when" half of the release settings: registration keys of a `kind = "release"` schedule. The
 * daemon catalogues them; a change is previewed, then confirmed, and makes no commit.
 */
object ReleaseSettings {
    data class Triggers(
        val train: String = "",
        /** "02:30", or empty for no nightly build. */
        val at: String = "",
        val whenDrained: Boolean = false,
        /** A duration like "10m"; empty leaves the default. */
        val settle: String = "",
        val minGap: String = "",
    )

    fun rowName(train: String) = "release-${train.ifEmpty { "main" }}"

    /** The body of `POST /projects/<p>/settings` for [t]: the row is made and each trigger set, or unset when empty. */
    fun body(t: Triggers, preview: Boolean): String {
        val n = "schedule.${rowName(t.train)}"
        val set = mapOf(
            "$n.kind" to "release",
            "$n.train" to t.train.ifEmpty { null },
            "$n.at" to t.at.ifEmpty { null },
            "$n.when_drained" to t.whenDrained,
            "$n.settle" to t.settle.ifEmpty { null },
            "$n.min_gap" to t.minGap.ifEmpty { null },
        )
        return EditorJson.text(if (preview) mapOf("set" to set, "preview" to true) else mapOf("set" to set, "confirm" to true))
    }

    /** The diff of a preview answer. */
    fun diff(json: String): String? = EditorJson.parse(json).optString("diff", "").ifEmpty { null }

    /** A schedule needs a nightly time or the on-drain trigger, so Save is off without either. */
    fun canSave(t: Triggers) = t.at.isNotEmpty() || t.whenDrained
}

/** A sidebar row's tap: select its project and show the Releases page. */
fun MonitorModel.openReleases(p: String) {
    if (project != p) project = p
    go(Page.Releases)
}
