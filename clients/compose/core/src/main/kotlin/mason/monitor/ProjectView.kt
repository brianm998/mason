// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.CiSetup
import mason.v1.CiSetupCommand
import mason.v1.Command
import mason.v1.PauseWork
import mason.v1.ProjectCard
import mason.v1.ResumeWork

/**
 * How a project card is coloured (decisions 2889 and 3656). Health `error` or `warn`: that colour, active or not.
 * Otherwise green when active and the plain surface when paused or idle. The grey bottom band follows `active`.
 */
enum class ProjectCardTone {
    INACTIVE, OK, WARN, ERROR;

    companion object {
        fun of(c: ProjectCard): ProjectCardTone = of(c.active, c.health?.level ?: "ok")

        fun of(active: Boolean, level: String): ProjectCardTone = when {
            level == "error" -> ERROR
            level == "warn" -> WARN
            !active -> INACTIVE
            else -> OK
        }
    }
}

/**
 * How the CI card inside a project card is coloured (task 3061). Independent of the project card's tone: only
 * RED turns the card's background red, never RERUNNING or UNKNOWN. WARN (only tests of a warning-only group
 * failed) turns it warning yellow.
 */
enum class CiCardTone(val word: String) {
    GREEN("Green"), RUNNING("Running"), RED("Red"), WARN("Warning"), RERUNNING("Rerunning"), UNKNOWN("Unknown"), NONE("No CI configured");

    /** The card's background is red. */
    val redBackground: Boolean get() = this == RED

    companion object {
        fun of(state: String): CiCardTone = when (state) {
            "green" -> GREEN
            "running" -> RUNNING
            "red" -> RED
            "warn" -> WARN
            "rerunning" -> RERUNNING
            "none" -> NONE
            else -> UNKNOWN
        }
    }
}

/** What the CI card shows. [link] is the run's address; null when the daemon sent none and for no CI. */
data class CiCardContent(
    val tone: CiCardTone,
    val word: String,
    /** Seven characters of the commit; empty when not known. */
    val sha: String,
    /** "5 min ago"; empty when not known. */
    val age: String,
    val line: String,
    val link: String?,
    /** "Full CI: red a1ad6d7 2 h ago, 2 behind"; empty when no full run has finished. */
    val fullLine: String = "",
    val fullTone: CiCardTone = CiCardTone.NONE,
    val fullLink: String? = null,
    /** Where the project's CI setup stands; unspecified from an older daemon. */
    val setup: CiSetup = CiSetup.CI_SETUP_UNSPECIFIED,
    /** The base branch has a CI workflow already, connected to MASON or not. */
    val hasWorkflow: Boolean = false,
    /** [word] stands alone and muted, with no status dot. */
    val muted: Boolean = false,
    /** The setup's words under a status row that has a reading to keep; empty otherwise. */
    val note: String = "",
    /** The "Set up CI" button. */
    val setUp: Boolean = false,
    /** The "Open chat" button, for the open setup session. */
    val openChat: Boolean = false,
) {
    companion object {
        const val LINK_TITLE = "Open on GitHub"

        /** What the confirmation before "Set up CI" asks. */
        fun confirmSetupText(project: String, hasWorkflow: Boolean): String =
            (if (hasWorkflow) "$project already has a CI workflow; MASON is not connected to it. " else "") +
                "This will start an LLM session to help set up CI for $project. Continue?"

        fun of(c: mason.v1.CiStatus?, nowMs: Long = System.currentTimeMillis(), canAct: Boolean = false): CiCardContent {
            val tone = CiCardTone.of(c?.state ?: "none")
            val setup = c?.setup ?: CiSetup.CI_SETUP_UNSPECIFIED
            val said = when (setup) {
                CiSetup.CI_SETUP_SETTING_UP -> "Setting up"
                CiSetup.CI_SETUP_WATCH_OFF -> c?.line.orEmpty()
                else -> ""
            }
            // With no reading to show, the setup's words take the status row's place.
            val replaces = said.isNotEmpty() && (tone == CiCardTone.NONE || tone == CiCardTone.UNKNOWN)
            return CiCardContent(
                tone = tone,
                word = if (replaces) said else tone.word,
                setup = setup,
                hasWorkflow = c?.has_workflow == true,
                muted = replaces || tone == CiCardTone.NONE,
                note = if (replaces) "" else said,
                setUp = canAct && (setup == CiSetup.CI_SETUP_NONE || setup == CiSetup.CI_SETUP_WATCH_OFF),
                openChat = canAct && setup == CiSetup.CI_SETUP_SETTING_UP,
                sha = c?.sha.orEmpty().take(7),
                age = if (c == null || c.since_ms == 0L) "" else ago((nowMs - c.since_ms) / 1000),
                line = c?.line.orEmpty(),
                link = c?.url?.takeIf { it.isNotEmpty() && tone != CiCardTone.NONE },
                fullLine = (listOf(fullLine(c, nowMs)) + c?.full_nights.orEmpty()).filter { it.isNotEmpty() }.joinToString("\n"),
                fullTone = CiCardTone.of(c?.full_state.orEmpty()),
                fullLink = c?.full_url?.takeIf { it.isNotEmpty() },
            )
        }

        private fun fullLine(c: mason.v1.CiStatus?, nowMs: Long): String {
            if (c != null && c.full_line.isNotEmpty()) {
                // A warning is never shown by colour alone.
                val unsaid = c.full_state == "warn" && !c.full_line.contains("warn", ignoreCase = true)
                return if (unsaid) "${c.full_line} (warning)" else c.full_line
            }
            if (c == null || c.full_state.isEmpty()) return ""
            val state = if (c.full_state == "warn") "warning" else c.full_state
            var t = "Full CI: $state ${c.full_sha.take(7)}"
            if (c.full_since_ms != 0L) t += " " + ago((nowMs - c.full_since_ms) / 1000)
            if (c.full_behind > 0) t += ", ${c.full_behind} behind"
            if (c.full_running) t += ", another running"
            return t
        }

        fun ago(seconds: Long): String {
            val s = maxOf(0L, seconds)
            return when {
                s < 60 -> "$s s ago"
                s < 3600 -> "${s / 60} min ago"
                s < 86400 -> "${s / 3600} h ago"
                else -> "${s / 86400} d ago"
            }
        }
    }
}

/** One state tile of a project card. */
data class ProjectTile(val state: String, val count: Int, val label: String, val wantsYou: Boolean)

/** What a project card shows, worked out from the daemon's card and the device. A view only draws it. */
data class ProjectCardContent(
    val project: String,
    val isSelf: Boolean,
    /** "MASON" marks the self project, unless it is named mason; null otherwise. */
    val selfLabel: String?,
    val tone: ProjectCardTone,
    /** Only for warn and error; empty otherwise. */
    val healthLine: String,
    val healthLevel: String,
    val healthOpen: String,
    /** Only states with a count above zero. */
    val tiles: List<ProjectTile>,
    val releasesConfigured: Boolean,
    /** "train · version · step" while a release build runs; empty otherwise. */
    val releaseProgress: String,
    val releaseLatest: String,
    /** The daemon has not read the project's release state yet: "Loading…", no setup offer. */
    val releasesLoading: Boolean = false,
    /** "Set up releases": only when the state is known and not configured. */
    val setUpReleases: Boolean,
    val showExpress: Boolean,
    val expressLabel: String,
    val showPause: Boolean,
    val pauseLabel: String,
    val paused: Boolean,
    val ci: CiCardContent = CiCardContent.of(null),
    /** One row per red problem, worst first; empty means the card draws the single [healthLine] as before (task 3294). */
    val problems: List<ProjectProblemRow> = emptyList(),
    /** The flaky tests left on the base (decision 4575); null when none. It never changes [tone] or [ci]. */
    val flaky: FlakyList? = null,
    /** "Main tests green", said only beside [flaky] and a green CI. */
    val mainGreen: String? = null,
    /** The fixed tests still being confirmed; null when none. */
    val confirming: String? = null,
    /** Not paused, and work or a release build is in flight: the band is grey otherwise. */
    val active: Boolean = true,
) {
    /** The one-line confirm before Pause / Resume. */
    val pauseConfirm: String
        get() = if (paused) "Resume work on $project?" else "Pause all work on $project for 8 hours? Running steps stop at their next boundary."

    companion object {
        const val BUTTON_HINT = "Project view: every project as a card, with its task counts, releases, health and controls"
        const val BUTTON_TAG = "nav:projects"
        const val PAUSE_SECONDS = 8L * 3600

        fun of(c: ProjectCard, canAct: Boolean, nowMs: Long = System.currentTimeMillis()): ProjectCardContent {
            val level = c.health?.level ?: "ok"
            val shows = level == "warn" || level == "error"
            val r = c.release
            val pause = c.testing_pause?.takeIf { it.active }
            val ci = CiCardContent.of(c.ci, nowMs, canAct)
            val flaky = FlakyText.of(c.develop_flaky, nowMs)
            return ProjectCardContent(
                project = c.project,
                isSelf = c.is_self,
                selfLabel = if (c.is_self && !c.project.equals("mason", ignoreCase = true)) "MASON" else null,
                tone = ProjectCardTone.of(c),
                active = c.active,
                healthLine = if (shows) c.health?.line.orEmpty() else "",
                healthLevel = level,
                healthOpen = if (shows) c.health?.open_.orEmpty() else "",
                tiles = c.counts.filter { it.count > 0 }.map { ProjectTile(it.state, it.count, it.label.ifEmpty { it.state }, it.wants_you) },
                releasesConfigured = r?.configured ?: false,
                releaseProgress = if (r?.in_progress == true) listOf(r.train, r.version, r.step).filter { it.isNotEmpty() }.joinToString(" · ") else "",
                releaseLatest = r?.latest.orEmpty(),
                releasesLoading = r == null || !r.known,
                setUpReleases = r != null && r.known && !r.configured,
                showExpress = canAct,
                expressLabel = if (pause != null) TestingPauseText.RESUME_BUTTON else "Express",
                showPause = canAct,
                pauseLabel = if (c.paused) "Resume" else "Pause",
                paused = c.paused,
                ci = ci,
                flaky = flaky,
                mainGreen = FlakyText.MAIN_GREEN.takeIf { flaky != null && ci.tone == CiCardTone.GREEN },
                confirming = c.develop_confirming.ifEmpty { null },
                problems = if (shows) c.health?.problems.orEmpty().map { ProjectProblemRow.of(it, nowMs) } else emptyList(),
            )
        }
    }
}

/** The cards, self project first, each worked out for this device. */
val MonitorModel.projectCardContents: List<ProjectCardContent>
    get() = projectCards?.cards.orEmpty().map { ProjectCardContent.of(it, canAct) }

/** A card's title: filter to the project and go Home. */
fun MonitorModel.showProject(p: String) {
    project = p
    go(Page.Home)
}

/** A state tile: that state's page, filtered to the project. */
fun MonitorModel.openProjectState(p: String, state: String) {
    project = p
    go(Page.sectionPage(state) ?: Page.Home)
}

/** "Releases": the Releases page for the project. */
fun MonitorModel.openProjectReleases(p: String) {
    project = p
    go(Page.Releases)
}

/** The health line's link, when it is a `mason://` address. */
fun MonitorModel.openHealth(address: String) {
    Page.from(address)?.let { go(it) }
}

/** The "Set up CI" confirmation that is showing. */
data class CiSetupAsk(val project: String, val hasWorkflow: Boolean)

/** "Set up CI": ask first. */
fun MonitorModel.askCiSetup(p: String, hasWorkflow: Boolean) {
    ciSetupAsk = CiSetupAsk(p, hasWorkflow)
}

/** The answer to the confirmation: Yes starts the setup session, No does nothing. */
fun MonitorModel.confirmCiSetup(yes: Boolean) {
    val ask = ciSetupAsk ?: return
    ciSetupAsk = null
    if (yes) send(Command(ci_setup = CiSetupCommand(action = "start", project = ask.project)))
}

/** The card's Open chat button: the project's CI setup session, when the header lists one. */
fun MonitorModel.openCiSetupChat(p: String): Boolean {
    val s = header?.active_sessions.orEmpty().firstOrNull { it.kind == "ci-setup" && it.label == "CI setup: $p" } ?: return false
    openOwnerSession(s.id)
    return true
}

/** Pause or resume one project: `PauseWork` for all work, `ResumeWork` for every mode. */
fun MonitorModel.togglePause(p: String, paused: Boolean) {
    if (paused) send(Command(resume = ResumeWork(project = p)))
    else send(Command(pause = PauseWork(project = p, mode = "all", for_seconds = ProjectCardContent.PAUSE_SECONDS)))
}

/**
 * The Express dialog for a project card. The landing view may not hold this project's card (the filter is on another
 * project), so the dialog then opens with no Land now rows: the Testing pause choice still works.
 */
fun MonitorModel.askExpress(c: ProjectCard) {
    expressAsk = expressDialog(c.project)
        ?: ExpressDialog(c.project, rows = emptyList(), runningBatch = 0, batchTasks = emptyList(), pauseActive = c.testing_pause?.active == true)
}
