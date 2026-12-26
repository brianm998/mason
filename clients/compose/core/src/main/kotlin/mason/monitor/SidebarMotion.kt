// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

/**
 * The sidebar list's motion rules (task #3768), shared by the desktop sidebar and the phone's first screen.
 *
 * A list belongs to one of these: a list for another one starts again, so nothing moves or fades on the first
 * view, on a project change, on the first view after a reconnect or while the search changes.
 */
data class SidebarListEpoch(
    val project: String,
    val sidebarFrom: Int,
    val releasesFrom: Int,
    val hasSidebar: Boolean,
    val hasReleases: Boolean,
    val search: SearchState,
)

fun MonitorModel.sidebarListEpoch() =
    SidebarListEpoch(project, sidebarFrom, releasesFrom, sidebar != null, releases != null, search)

/** Whether the list's items move and fade: not with motion off or reduced, and not while search text is active. */
fun sidebarListAnimates(motion: Motion, search: SearchState): Boolean = motion.normal > 0 && !search.isActive

/** How far the one chevron, which points right, is turned: down for an open section. */
fun chevronDegrees(open: Boolean): Float = if (open) 90f else 0f

/**
 * Whether the task row at [index] of [before] went somewhere else in [after]: it kept neither neighbour. A lazy
 * list follows its first visible key, so for such a row the list must be told to stay where it is.
 */
fun rowMovedAway(before: List<String>, after: List<String>, index: Int): Boolean {
    val key = before.getOrNull(index)?.takeIf { it.startsWith("r:") } ?: return false
    val now = after.indexOf(key)
    if (now < 0) return false
    fun kept(step: Int): Boolean {
        val neighbour = before.getOrNull(index + step) ?: return false
        return after.getOrNull(now + step) == neighbour
    }
    return !kept(-1) && !kept(1)
}
