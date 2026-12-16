// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.PlannedGroup

/** A Close window the owner pressed: the project and how many tasks its next group holds. */
data class CloseWindowAsk(val project: String, val tasks: Int) {
    /** The one-line confirm. Unlike Land now, the group keeps its tests: nothing is skipped, no debt is left. */
    val confirmText: String
        get() = "Start landing ${if (tasks == 1) "this task" else "these $tasks tasks"} now, with ${if (tasks == 1) "its" else "their"} tests, without waiting for the window?"
}

/** Close window is the owner's, on a device that can act (the rule of Land now), and only where the daemon offers it on the group. */
fun MonitorModel.canCloseWindow(g: PlannedGroup): Boolean = canAct && g.can_close_window

/** What the button says while its command is pending; null when none is. */
fun MonitorModel.closeWindowLabel(project: String): String? = pendingLabel("close_window", project)

fun MonitorModel.askCloseWindow(project: String, tasks: Int) { closeWindowAsk = CloseWindowAsk(project, tasks) }

fun MonitorModel.cancelCloseWindow() { closeWindowAsk = null }

fun MonitorModel.confirmCloseWindow() {
    val a = closeWindowAsk ?: return
    closeWindowAsk = null
    closeWindow(a.project)
}
