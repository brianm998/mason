// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.ActiveModel
import mason.v1.BatchCi
import mason.v1.BatchLine
import mason.v1.BatchSuiteProgress
import mason.v1.CiLink
import mason.v1.TaskRow

/** One clickable GitHub address with the words it shows. [kind]: "run", "job", "actions", "runners", "pull_request", "suite". */
data class GithubLink(val title: String, val url: String, val kind: String = "")

/**
 * The GitHub links of a landing batch, a suite, a task card and an active agent, the same rules and words as
 * `GithubLinks.swift`. Pure: no daemon field is required, so an older daemon (none of the new fields) gives today's display.
 */
object GithubLinks {
    /** The address, only if it is http or https. */
    fun web(s: String): String? = s.takeIf { Linkify.isWebUrl(it) }

    /** The BatchCi link's words by `url_kind`; an older daemon sends no kind, then "CI run". */
    fun ciTitle(kind: String): String = when (kind) {
        "job" -> "CI job"
        "actions" -> "CI queued (Actions)"
        "runners" -> "Runners"
        else -> "CI run"
    }

    /** The CI link, present whenever the address is set. */
    fun ci(ci: BatchCi): GithubLink? = web(ci.url)?.let { GithubLink(ciTitle(ci.url_kind), it, ci.url_kind) }

    /** A suite's own page, only for a suite placed on GitHub. Titled with `url_label` when sent, else "GitHub". */
    fun suite(s: BatchSuiteProgress): GithubLink? {
        if (!(s.place.lowercase() == "github" || s.url.isNotEmpty())) return null
        return web(s.url)?.let { GithubLink(s.url_label.ifEmpty { "GitHub" }, it, "suite") }
    }

    /** The pull request of a PR-mode batch. */
    fun pullRequest(b: BatchLine): GithubLink? = web(b.pr_url)?.let { GithubLink("PR", it, "pull_request") }

    /** Every live GitHub piece the daemon listed (labelled), in its order. */
    fun all(links: List<CiLink>): List<GithubLink> =
        links.mapNotNull { l -> web(l.url)?.let { GithubLink(l.label.ifEmpty { "GitHub" }, it, l.kind) } }

    /** The links of a batch line: `github_links` when sent, else what the older fields offer. */
    fun batch(b: BatchLine): List<GithubLink> {
        val listed = all(b.github_links)
        if (listed.isNotEmpty()) return listed
        val out = mutableListOf<GithubLink>()
        b.suites.mapNotNullTo(out) { suite(it) }
        b.ci?.let { c -> ci(c)?.let { out += it } }
        pullRequest(b)?.let { out += it }
        return out
    }

    /** Home's one compact link and the menu of the rest; null with no link. */
    fun header(b: BatchLine): Pair<GithubLink, List<GithubLink>>? {
        val l = batch(b)
        return if (l.isEmpty()) null else l.first() to l.drop(1)
    }

    /** The task card's chip word: "run", "job", "queued" or "runners". */
    fun chipWord(l: CiLink): String = when (l.kind) {
        "run" -> "run"
        "job" -> "job"
        "actions" -> "queued"
        "runners" -> "runners"
        else -> l.label.ifEmpty { "GitHub" }
    }

    /** The chips of a task row; none without `active_github`. */
    fun chips(r: TaskRow): List<GithubLink> =
        r.active_github.mapNotNull { l -> web(l.url)?.let { GithubLink(chipWord(l), it, l.kind) } }

    /** An agent waiting on a GitHub check: its run, or the page that stands in for it. */
    fun session(a: ActiveModel): GithubLink? {
        if (a.place != "github") return null
        return web(a.run_url)?.let { GithubLink(if (a.runs_on.isEmpty()) "GitHub run" else "GitHub run (${a.runs_on})", it, "run") }
    }
}
