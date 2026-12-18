// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

/** The icon buttons after Home in the top bar (#3056): one click to a page people open often. */
data class TopBarShortcut(val tag: String, val symbol: String, val help: String, val page: Page) {
    /** How the needs-you button looks: red with the count as a badge while anything needs the owner, plain otherwise. */
    data class NeedsYouLook(val useAttentionColour: Boolean, val badge: String?)

    /** Whether the button shows as selected while [current] is shown. */
    fun isSelected(current: Page): Boolean = current == page

    companion object {
        /** In order: needs you, task graph, timeline, projects, hosts. */
        val all = listOf(
            TopBarShortcut("nav:needs-you", "exclamationmark.bubble", "Tasks that need you", Page.Section("needs_attention")),
            TopBarShortcut("nav:graph", "point.3.connected.trianglepath.dotted", "Task graph", Page.Graph),
            TopBarShortcut("nav:timeline", "chart.bar.xaxis", "Task timeline", Page.Timeline),
            TopBarShortcut("nav:projects", "square.grid.2x2", "Project view", Page.Projects),
            TopBarShortcut("nav:hosts", "server.rack", "Hosts: nodes, machines, CPU and disk", Page.Hosts),
        )

        fun needsYouLook(attention: Int): NeedsYouLook =
            if (attention > 0) NeedsYouLook(true, attention.toString()) else NeedsYouLook(false, null)
    }
}
