// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import mason.monitor.FlakyList
import mason.monitor.MonitorModel
import mason.monitor.Page

/** The flaky line in the warning colour; a click opens a popup with one entry per test. */
@Composable
internal fun FlakyLine(model: MonitorModel, flaky: FlakyList, tag: String, maxLines: Int = Int.MAX_VALUE) {
    val theme = LocalTheme.current
    var open by remember { mutableStateOf(false) }
    Box {
        Text(
            flaky.line, style = theme.body(color = theme.slow), maxLines = maxLines, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.pointingHand().clickable { open = true }.testTag(tag),
        )
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            Column(
                Modifier.widthIn(max = 480.dp).padding(horizontal = theme.spacingLarge).testTag("flaky:list"),
                verticalArrangement = Arrangement.spacedBy(theme.spacing),
            ) {
                flaky.rows.forEach { r ->
                    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                        Text(r.test, style = theme.body(FontWeight.SemiBold))
                        Text(r.suite, style = theme.small(color = theme.muted))
                        Text(listOf(r.flaked, r.lastSeen).filter { it.isNotEmpty() }.joinToString(" · "), style = theme.small())
                        if (r.fixTask > 0) {
                            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                                Link("#${r.fixTask}", theme.small(), Modifier.testTag("flaky:fix:${r.fixTask}")) {
                                    open = false
                                    model.go(Page.Task(r.fixTask))
                                }
                                Text(r.fixText, style = theme.small())
                            }
                        } else {
                            Text(r.fixText, style = theme.small())
                        }
                        Text(r.cause, style = theme.small())
                        if (r.quarantined.isNotEmpty()) Text(r.quarantined, style = theme.small(color = theme.muted))
                    }
                }
            }
        }
    }
}
