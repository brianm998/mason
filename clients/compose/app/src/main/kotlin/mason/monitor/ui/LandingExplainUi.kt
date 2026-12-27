// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.LandingExplain
import mason.v1.BatchSuiteRun
import mason.v1.RedTest

/** The batch page's "Red tests" section; nothing when the daemon sent none (an older daemon). */
@Composable
internal fun RedTestsSection(tests: List<RedTest>) {
    if (tests.isEmpty()) return
    val theme = LocalTheme.current
    Section("Red tests") {
        LandingExplain.ordered(tests).forEachIndexed { i, t ->
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("batch:red:$i")) {
                Text(LandingExplain.title(t), style = theme.body(FontWeight.SemiBold))
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                    LandingExplain.chips(t).forEach { c ->
                        val color = when (c.tone) { "bad" -> theme.attention; "warn" -> theme.slow; "good" -> theme.ok; else -> theme.muted }
                        Text(c.text, style = theme.small(FontWeight.SemiBold, color), modifier = Modifier.testTag("batch:red:$i:chip"))
                    }
                }
                if (t.first_failure_line.isNotEmpty()) Text(t.first_failure_line, style = theme.small())
                LandingExplain.suspects(t).takeIf { it.isNotEmpty() }?.let { Text("Suspects: $it", style = theme.small()) }
                LandingExplain.outcome(t).takeIf { it.isNotEmpty() }?.let { Text("Outcome: $it", style = if (LandingExplain.isWarning(t)) theme.small(FontWeight.SemiBold, theme.slow) else theme.small(), modifier = Modifier.testTag("batch:red:$i:outcome")) }
                LandingExplain.reproducers(t).takeIf { it.isNotEmpty() }?.let { Text("Reproduced in ${it.joinToString(", ")}", style = theme.small()) }
            }
        }
    }
}

/** The batch page's "Suite runs" section: scope, placement and a wait/run bar per run. */
@Composable
internal fun SuiteRunsSection(runs: List<BatchSuiteRun>) {
    if (runs.isEmpty()) return
    val theme = LocalTheme.current
    Section("Suite runs") {
        runs.forEachIndexed { i, r ->
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("batch:run:$i")) {
                Text(LandingExplain.suiteHead(r), style = theme.body(FontWeight.SemiBold, if (r.result == "red") theme.attention else if (LandingExplain.isWarning(r)) theme.slow else theme.text))
                LandingExplain.scope(r).takeIf { it.isNotEmpty() }?.let { Text(it, style = theme.small()) }
                LandingExplain.placement(r).takeIf { it.isNotEmpty() }?.let { Text(it, style = theme.small()) }
                val (wait, run) = LandingExplain.barShares(r)
                if (wait + run > 0.0) {
                    Row(Modifier.fillMaxWidth().height(6.dp).testTag("batch:run:$i:bar"), verticalAlignment = Alignment.CenterVertically) {
                        if (wait > 0) Box(Modifier.weight(wait.toFloat()).fillMaxHeight().background(theme.slow))
                        if (run > 0) Box(Modifier.weight(run.toFloat()).fillMaxHeight().background(theme.accent))
                    }
                    Text(LandingExplain.barText(r), style = theme.small())
                }
            }
        }
    }
}
