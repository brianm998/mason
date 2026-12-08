// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ReleaseCounts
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
    enum class Dot { Idle, Running, Failed, Unconfigured }

    data class Gear(val enabled: Boolean, val label: String)
    data class ReleaseNowState(val enabled: Boolean, val reason: String)
    data class CountKind(val kind: String, val title: String, val n: Int)

    /** The trains to draw: the view's own, or one stand-in train carrying the project's setup state when the view has none. */
    fun trains(v: ReleasesView): List<TrainReleases> {
        if (v.trains.isNotEmpty()) return v.trains
        if (v.setup == SetupState.SETUP_CONFIGURED || v.setup == SetupState.SETUP_UNSPECIFIED) return emptyList()
        return listOf(TrainReleases(name = v.project, setup = v.setup, problem = v.problem))
    }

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
        return when (t.phase) {
            "running" -> Dot.Running
            "failed" -> Dot.Failed
            else -> Dot.Idle
        }
    }

    /**
     * The gear: on a configured project it opens the Pipeline editor, on one with no releases it asks whether to
     * start the setup chat (#1692). While a setup is under way the card's Open chat button is the way in.
     */
    fun gear(setup: SetupState): Gear = when (setup) {
        SetupState.SETUP_CONFIGURED -> Gear(true, "Release settings")
        SetupState.SETUP_SETTING_UP -> Gear(false, "Setting up")
        else -> Gear(true, "Set up releases")
    }

    /** The status line of a card that is not configured. */
    fun statusText(setup: SetupState): String = if (setup == SetupState.SETUP_SETTING_UP) "Setting up" else "Not set up"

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
 * The one hook behind every gear: a configured project opens the Pipeline editor; one with no releases asks first
 * (`releaseSetupAsk`, #1692); #1703 replaces the configured state.
 */
fun MonitorModel.openReleaseSetup(setup: SetupState): Boolean {
    if (!Releases.gear(setup).enabled) return false
    if (setup == SetupState.SETUP_CONFIGURED) {
        go(Page.Pipeline)
    } else {
        if (project.isEmpty()) return false
        releaseSetupAsk = project
    }
    return true
}

/** The answer to the confirmation: Yes starts the setup session, No does nothing. */
fun MonitorModel.confirmReleaseSetup(yes: Boolean) {
    val p = releaseSetupAsk ?: return
    releaseSetupAsk = null
    if (!yes) return
    send(mason.v1.Command(release = mason.v1.ReleaseCommand(action = "setup-start", project = p)))
}

/** The card's Open chat button: the project's setup session, when the header lists one. */
fun MonitorModel.openReleaseSetupChat(p: String): Boolean {
    val id = Releases.setupSession(header?.active_sessions ?: emptyList(), p) ?: return false
    openOwnerSession(id)
    return true
}

/** A sidebar row's tap: select its project and show the Releases page. */
fun MonitorModel.openReleases(p: String) {
    if (project != p) project = p
    go(Page.Releases)
}
