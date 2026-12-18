// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.Command
import mason.v1.PauseWork
import mason.v1.ProjectCard
import mason.v1.ResumeWork

/**
 * How a project card is coloured (decision 2889). Not active (paused or idle): the plain surface with a grey
 * bottom band. Active: the whole card takes the colour of its health.
 */
enum class ProjectCardTone {
    INACTIVE, OK, WARN, ERROR;

    companion object {
        fun of(c: ProjectCard): ProjectCardTone = of(c.active, c.health?.level ?: "ok")

        fun of(active: Boolean, level: String): ProjectCardTone = when {
            !active -> INACTIVE
            level == "error" -> ERROR
            level == "warn" -> WARN
            else -> OK
        }
    }
}

/** One state tile of a project card. */
data class ProjectTile(val state: String, val count: Int, val label: String, val wantsYou: Boolean)

/** What a project card shows, worked out from the daemon's card and the device. A view only draws it. */
data class ProjectCardContent(
    val project: String,
    val isSelf: Boolean,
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
    val setUpReleases: Boolean,
    val showExpress: Boolean,
    val expressLabel: String,
    val showPause: Boolean,
    val pauseLabel: String,
    val paused: Boolean,
) {
    /** The one-line confirm before Pause / Resume. */
    val pauseConfirm: String
        get() = if (paused) "Resume work on $project?" else "Pause all work on $project for 8 hours? Running steps stop at their next boundary."

    companion object {
        const val BUTTON_HINT = "Project view: every project as a card, with its task counts, releases, health and controls"
        const val BUTTON_TAG = "nav:projects"
        const val PAUSE_SECONDS = 8L * 3600

        fun of(c: ProjectCard, canAct: Boolean): ProjectCardContent {
            val level = c.health?.level ?: "ok"
            val shows = level == "warn" || level == "error"
            val r = c.release
            val pause = c.testing_pause?.takeIf { it.active }
            return ProjectCardContent(
                project = c.project,
                isSelf = c.is_self,
                tone = ProjectCardTone.of(c),
                healthLine = if (shows) c.health?.line.orEmpty() else "",
                healthLevel = level,
                healthOpen = if (shows) c.health?.open_.orEmpty() else "",
                tiles = c.counts.filter { it.count > 0 }.map { ProjectTile(it.state, it.count, it.label.ifEmpty { it.state }, it.wants_you) },
                releasesConfigured = r?.configured ?: false,
                releaseProgress = if (r?.in_progress == true) listOf(r.train, r.version, r.step).filter { it.isNotEmpty() }.joinToString(" · ") else "",
                releaseLatest = r?.latest.orEmpty(),
                setUpReleases = !(r?.configured ?: false),
                showExpress = canAct,
                expressLabel = if (pause != null) "Testing paused: ${pause.landed} of ${pause.set_size} landed" else "Express",
                showPause = canAct,
                pauseLabel = if (c.paused) "Resume" else "Pause",
                paused = c.paused,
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
    subscribe?.invoke()
    go(Page.Home)
}

/** A state tile: that state's page, filtered to the project. */
fun MonitorModel.openProjectState(p: String, state: String) {
    project = p
    subscribe?.invoke()
    go(Page.sectionPage(state) ?: Page.Home)
}

/** "Releases": the Releases page for the project. */
fun MonitorModel.openProjectReleases(p: String) {
    project = p
    subscribe?.invoke()
    go(Page.Releases)
}

/** The health line's link, when it is a `mason://` address. */
fun MonitorModel.openHealth(address: String) {
    Page.from(address)?.let { go(it) }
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
