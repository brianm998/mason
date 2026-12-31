// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import mason.monitor.FlakyList
import mason.monitor.Page

/** The flaky line: dark text on the warning yellow; a tap opens [PhoneFlakySheet]. */
@Composable
internal fun PhoneFlakyLine(line: String, tag: String, maxLines: Int = Int.MAX_VALUE, onClick: () -> Unit) {
    Text(
        line,
        Modifier.clickable(onClick = onClick).background(Color(0xFFFFF3C4)).padding(4.dp).testTag(tag),
        style = MaterialTheme.typography.bodySmall, color = Color(0xFF14171A), maxLines = maxLines, overflow = TextOverflow.Ellipsis,
    )
}

/** One entry per flaky test; a fix task opens its page. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun PhoneFlakySheet(flaky: FlakyList, onDismiss: () -> Unit, open: (Page) -> Unit) {
    ModalBottomSheet(onDismissRequest = onDismiss) {
        Column(
            Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 24.dp).testTag("flaky:list"),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            for (r in flaky.rows) {
                Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(r.test, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.Bold)
                    Text(r.suite, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                    Text(listOf(r.flaked, r.lastSeen).filter { it.isNotEmpty() }.joinToString(" · "), style = MaterialTheme.typography.bodySmall)
                    if (r.fixTask > 0) {
                        Text(
                            "Fix #${r.fixTask} · ${r.fixText}",
                            Modifier.clickable { onDismiss(); open(Page.Task(r.fixTask)) }.padding(vertical = 4.dp).testTag("flaky:fix:${r.fixTask}"),
                            style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.primary,
                        )
                    } else {
                        Text(r.fixText, style = MaterialTheme.typography.bodySmall)
                    }
                    Text(r.cause, style = MaterialTheme.typography.bodySmall)
                    if (r.quarantined.isNotEmpty()) Text(r.quarantined, style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
            Spacer(Modifier.height(24.dp))
        }
    }
}
