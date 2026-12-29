// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import androidx.compose.runtime.snapshots.Snapshot
import mason.v1.ViewKind

/** Task #4214, decision 4027: a view that a change of project empties, and that the pages wait for. */
enum class AwaitedView(
    /** The name the loading line uses; the sidebar holds the tasks. */
    val title: String,
    /** The `loading:<id>` tag of the line. */
    val id: String,
    private val kind: ViewKind,
) {
    Sidebar("Tasks", "sidebar", ViewKind.SIDEBAR),
    Home("Home", "home", ViewKind.HOME),
    Landing("Landing", "landing", ViewKind.LANDING),
    Landed("Landed", "landed", ViewKind.LANDED),
    Timeline("Timeline", "timeline", ViewKind.TIMELINE),
    Releases("Releases", "releases", ViewKind.RELEASES),
    Downloads("Downloads", "downloads", ViewKind.DOWNLOADS),
    TaskGraph("Task graph", "task_graph", ViewKind.TASK_GRAPH);

    companion object {
        fun of(kind: ViewKind): AwaitedView? = entries.firstOrNull { it.kind == kind }
    }
}

/** How long a view has been missing, in the steps the screen shows. */
enum class ViewLoadState {
    /** Under 1 s: draw nothing, so a quick answer does not flash. */
    Hidden,
    /** From 1 s: the spinner. */
    Loading,
    /** From 10 s, while connected: also the elapsed time and that masond is slow. */
    Slow,
}

const val LOADING_AFTER_MS = 1_000L
const val SLOW_AFTER_MS = 10_000L

internal fun MonitorModel.isMissing(v: AwaitedView): Boolean = when (v) {
    AwaitedView.Sidebar -> sidebar == null
    AwaitedView.Home -> home == null
    AwaitedView.Landing -> landing == null
    AwaitedView.Landed -> landed == null
    AwaitedView.Timeline -> timeline == null
    AwaitedView.Releases -> releases == null
    AwaitedView.Downloads -> downloads == null
    AwaitedView.TaskGraph -> taskGraph == null
}

/**
 * Note which of the subscribed views are not held, and since when. A view already awaited keeps its
 * time; one no longer asked for is forgotten.
 *
 * Nothing read here is observed: a model may be made or changed inside a composition, and a
 * composition that observed these reads would be run again by the next write to them, without end.
 */
internal fun MonitorModel.noteAwaited() = Snapshot.withoutReadObservation {
    val at = now()
    val next = buildMap {
        for (kind in MonitorConnection.subscribedViews(page)) {
            val v = AwaitedView.of(kind) ?: continue
            if (isMissing(v)) put(v, awaitedSince[v] ?: at)
        }
    }
    if (next != awaitedSince) awaitedSince = next
}

/** Forget the views that have arrived. */
internal fun MonitorModel.noteArrived() = Snapshot.withoutReadObservation {
    if (awaitedSince.keys.any { !isMissing(it) }) awaitedSince = awaitedSince.filterKeys { isMissing(it) }
}

/** Null when the view is held or was not asked for. Disconnected, it is never `Slow`: the connection banner already says why. */
fun MonitorModel.loadState(v: AwaitedView): ViewLoadState? {
    val since = awaitedSince[v] ?: return null
    if (!isMissing(v)) return null
    val waited = now() - since
    return when {
        waited < LOADING_AFTER_MS -> ViewLoadState.Hidden
        waited < SLOW_AFTER_MS || !connected -> ViewLoadState.Loading
        else -> ViewLoadState.Slow
    }
}

/** "Loading Landing for disk_free…" */
fun MonitorModel.loadingText(v: AwaitedView, name: String? = null): String =
    "Loading ${name ?: v.title} for ${project.ifEmpty { "all projects" }}…"

/** The second line of a slow view, null before that. */
fun MonitorModel.slowText(v: AwaitedView): String? {
    if (loadState(v) != ViewLoadState.Slow) return null
    val since = awaitedSince[v] ?: return null
    return "${Format.duration(now() - since)}, masond is slow to answer"
}
