// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import mason.monitor.GithubLink
import mason.monitor.GithubLinks
import mason.v1.BatchLine

/** One GitHub address as a link; the click opens it in the browser. Tagged "<tag>:<kind>:<title>". */
@Composable
internal fun GithubWebLink(link: GithubLink, tag: String = "github", small: Boolean = false) {
    val uri = LocalUriHandler.current
    val theme = LocalTheme.current
    Link(link.title, style = if (small) theme.small() else null,
        modifier = Modifier.testTag("$tag:${link.kind}:${link.title}")) { runCatching { uri.openUri(link.url) } }
}

/** Every link on one line. */
@Composable
internal fun GithubLinkList(links: List<GithubLink>, tag: String = "github") {
    val theme = LocalTheme.current
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
        links.forEach { GithubWebLink(it, tag) }
    }
}

/** A batch's links (suites, CI, PR, or the daemon's `github_links`); nothing without any. */
@Composable
internal fun BatchGithubLinks(b: BatchLine, tag: String = "github") {
    val l = GithubLinks.batch(b)
    if (l.isNotEmpty()) GithubLinkList(l, tag)
}

/** Home's one compact "GitHub" link, with a menu of the rest when there are several. */
@Composable
internal fun GithubHeaderLink(b: BatchLine, tag: String = "github:header") {
    val (first, rest) = GithubLinks.header(b) ?: return
    val uri = LocalUriHandler.current
    val theme = LocalTheme.current
    var open by remember { mutableStateOf(false) }
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically) {
        Link("GitHub", style = theme.small(), modifier = Modifier.testTag("$tag:${b.id}").semantics { contentDescription = "GitHub: ${first.title}" }) {
            runCatching { uri.openUri(first.url) }
        }
        if (rest.isNotEmpty()) {
            Text("+${rest.size}", style = theme.small(color = theme.link).copy(textDecoration = TextDecoration.Underline),
                modifier = Modifier.clickable { open = true }.testTag("$tag:${b.id}:more"))
            DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                (listOf(first) + rest).forEach { l ->
                    DropdownMenuItem(text = { Text(l.title, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                        onClick = { open = false; runCatching { uri.openUri(l.url) } })
                }
            }
        }
    }
}
