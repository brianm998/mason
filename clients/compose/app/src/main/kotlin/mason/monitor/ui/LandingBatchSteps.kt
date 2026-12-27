// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import mason.monitor.LandingBatchSteps
import mason.v1.BatchStep

/** The batch page's "Steps" section: what the batch went through, earliest first (#2988). */
@Composable
internal fun BatchStepsSection(steps: List<BatchStep>, nowMs: Long) {
    val theme = LocalTheme.current
    val rows = LandingBatchSteps.rows(steps, nowMs)
    if (rows.isEmpty()) return
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("batch:steps")) {
        Text("Steps", style = theme.body(FontWeight.SemiBold))
        rows.forEachIndexed { i, r ->
            val color = when (r.tone) { "good" -> theme.ok; "bad" -> theme.attention; "warn" -> theme.slow; else -> theme.text }
            Row(Modifier.fillMaxWidth().testTag("batch:step:$i"), horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                Text(r.start, style = theme.small(color = theme.muted))
                Text(listOfNotNull(r.label, r.round).joinToString(" · "), style = theme.body(), modifier = Modifier.weight(1f))
                Text(r.duration, style = theme.small(color = theme.muted))
                Text(r.outcome, style = theme.small(color = color))
            }
        }
    }
}
