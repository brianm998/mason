// SPDX-License-Identifier: GPL-3.0-or-later

package mason.monitor

/**
 * Restarting a running step throws its work away, so the monitor asks first (decision 1447):
 * there is no one-click Retry on a task in a step.
 */
data class RestartAsk(val task: Long, val state: String, val seen: Long) {
    /** What the dialog says will be thrown away. */
    val confirmText: String
        get() = "#$task is $state. Restarting throws away the running step: the agent's session and its progress, and any tests that are running. Commits on the task's branch are kept."

    companion object {
        const val TITLE = "Restart this task?"

        /** The states in which a retry is a restart. */
        private val runningStates = setOf("exploring", "developing", "testing", "review", "landing")

        fun needed(state: String) = state in runningStates
    }
}
