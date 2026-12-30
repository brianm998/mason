// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.net.URI

/** What the main view shows: exactly one of these at a time. */
sealed class Page {
    data object Home : Page()
    data class Task(val id: Long) : Page()
    data object Landing : Page()
    /** The landed tasks, one column per project (LANDED). */
    data object Landed : Page()
    /** The release trains of the current project (#1691). */
    data object Releases : Page()
    /** One release build (#1702), by its record id. */
    data class Release(val id: Long) : Page()
    /** The downloads of the current project's releases (D6). */
    data object Downloads : Page()
    data object Usage : Page()
    data object Pipeline : Page()
    data object Health : Page()
    data object Settings : Page()
    /** The task dependency graph (#2093). */
    data object Graph : Page()
    /** Each selected task's state history as bars over time (TIMELINE, #2622). */
    data object Timeline : Page()
    /** Every project as a card, with its counts, releases, health and controls (decision 2889). */
    data object Projects : Page()
    /** Nodes, machines, CPU and disk, the same views Home shows (#3056). */
    data object Hosts : Page()
    /** One diagnosis session (`mason://diagnosis/<id>`, task 3291): live transcript, card, Talk to it. [id] is a number or a `live-..` key. */
    data class Diagnosis(val id: String) : Page()
    /** A detail page for one section of home: see [sectionNames]. */
    data class Section(val name: String) : Page()

    /** The `mason://` address of a page, for deep links from notifications. */
    val url: String
        get() = when (this) {
            Home -> "mason://home"
            is Task -> "mason://task/$id"
            Landing -> "mason://landing"
            Landed -> "mason://landed"
            Releases -> "mason://releases"
            is Release -> "mason://release/$id"
            Downloads -> "mason://downloads"
            Usage -> "mason://usage"
            Pipeline -> "mason://pipeline"
            Health -> "mason://health"
            Settings -> "mason://settings"
            Graph -> "mason://graph"
            Timeline -> "mason://timeline"
            Projects -> "mason://projects"
            Hosts -> "mason://hosts"
            is Section -> when (val r = LandingPages.route(name)) {
                // The queue page has an address of its own (#4286); a project name is escaped as a path needs.
                is LandingRoute.Queue -> URI("mason", "landing", "/queue/${r.project}", null).toASCIIString()
                else -> "mason://section/$name"
            }
            is Diagnosis -> "mason://diagnosis/$id"
        }

    companion object {
        /** The sections that have a page of their own (`mason://section/<name>`). */
        val sectionNames = listOf("landing", "landed", "queued", "cpu", "disk", "compilation",
            "exploring", "developing", "testing", "review", "needs_attention", "proposed", "failed", "intake")

        /** The page for a section of home; `landing` is the existing Landing page. */
        fun sectionPage(name: String): Page? = when {
            name !in sectionNames -> null
            name == "landing" -> Landing
            name == "landed" -> Landed
            else -> Section(name)
        }

        /** `mason://task/12`, `mason://landing`, ... `null` for anything else. */
        fun from(url: String): Page? {
            val u = runCatching { URI(url) }.getOrNull() ?: return null
            if (u.scheme != "mason") return null
            val host = u.host ?: return null
            val rest = (u.path ?: "").split('/').filter { it.isNotEmpty() }
            return when (host) {
                "home" -> if (rest.isEmpty()) Home else null
                "task" -> rest.singleOrNull()?.toLongOrNull()?.takeIf { it >= 0 }?.let(::Task)
                "landing" -> when {
                    rest.isEmpty() -> Landing
                    rest.size == 2 && rest[0] == "queue" -> LandingPages.queueRoute(rest[1])
                    else -> null
                }
                "landed" -> if (rest.isEmpty()) Landed else null
                "releases" -> if (rest.isEmpty()) Releases else null
                "release" -> rest.singleOrNull()?.toLongOrNull()?.takeIf { it >= 0 }?.let(::Release)
                "downloads" -> if (rest.isEmpty()) Downloads else null
                "usage" -> if (rest.isEmpty()) Usage else null
                "pipeline" -> if (rest.isEmpty()) Pipeline else null
                "health" -> if (rest.isEmpty()) Health else null
                "settings" -> if (rest.isEmpty()) Settings else null
                "graph" -> if (rest.isEmpty()) Graph else null
                "timeline" -> if (rest.isEmpty()) Timeline else null
                "projects" -> if (rest.isEmpty()) Projects else null
                "hosts" -> if (rest.isEmpty()) Hosts else null
                "diagnosis" -> rest.singleOrNull()?.let(::Diagnosis)
                "section" -> rest.singleOrNull()?.let(::sectionPage)
                else -> null
            }
        }
    }
}

/**
 * Browser-style history: back, forward, home. Selecting anything replaces what
 * was shown and clears what could be gone forward to. Each entry carries the
 * vertical scroll position it was left at, so back and forward put a page where
 * it was (the same page twice in the stack keeps two positions).
 */
data class NavHistory(
    val current: Page = Page.Home,
    val back: List<Page> = emptyList(),
    val forward: List<Page> = emptyList(),
    /** Saved positions, in step with [back] and [forward]. */
    val backScroll: List<Int> = emptyList(),
    val forwardScroll: List<Int> = emptyList(),
    /** Where the current entry should open: what was saved when it was left, 0 after [go]. */
    val restore: Int = 0,
    /** Counts arrivals, so a view can tell one visit from the next. */
    val visit: Int = 0,
) {
    val canGoBack get() = back.isNotEmpty()
    val canGoForward get() = forward.isNotEmpty()

    /** [scroll] is where the current page is scrolled now; it is saved on its entry as it is left. */
    fun go(p: Page, scroll: Int = 0): NavHistory =
        if (p == current) this else copy(
            current = p, back = back + current, backScroll = backScroll + scroll,
            forward = emptyList(), forwardScroll = emptyList(), restore = 0, visit = visit + 1,
        )

    fun goBack(scroll: Int = 0): NavHistory =
        if (back.isEmpty()) this else copy(
            current = back.last(), back = back.dropLast(1), restore = backScroll.last(),
            backScroll = backScroll.dropLast(1), forward = forward + current,
            forwardScroll = forwardScroll + scroll, visit = visit + 1,
        )

    fun goForward(scroll: Int = 0): NavHistory =
        if (forward.isEmpty()) this else copy(
            current = forward.last(), forward = forward.dropLast(1), restore = forwardScroll.last(),
            forwardScroll = forwardScroll.dropLast(1), back = back + current,
            backScroll = backScroll + scroll, visit = visit + 1,
        )

    /** Home clears the selection, and is itself a step in the history. */
    fun goHome(scroll: Int = 0): NavHistory = go(Page.Home, scroll)
}
