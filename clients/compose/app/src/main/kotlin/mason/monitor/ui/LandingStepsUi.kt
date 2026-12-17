// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.BatchLine

internal fun stepStyleColor(s: StepStyle, theme: Theme): Color = when (s) {
    StepStyle.Stuck -> theme.attention
    StepStyle.Warn -> theme.slow
    StepStyle.Normal -> theme.text
}

/** A rough width of the chip row in dp, to decide between the row and "step 3 of 9". */
internal fun stepRowWidth(chips: List<StepChip>): Int = chips.sumOf { it.name.length * 7 + 22 + (if (it.round != null) 44 else 0) }

/**
 * The landing step strip of one live batch (#2661): done steps with a check, the current one in bold with
 * its progress, pending ones dimmed, a stuck one in the alert colour. Draws nothing for a batch without
 * `steps` (an older daemon).
 */
@Composable
internal fun LandingStepStrip(batch: BatchLine, nowMs: Long, modifier: Modifier = Modifier) {
    val m = LandingSteps.model(batch, nowMs) ?: return
    val tag = Modifier.fillMaxWidth().testTag("landing-step-strip:${batch.id}")
    // The project card sits in an intrinsic-height row, which a BoxWithConstraints cannot be measured in:
    // there the card's own inner width decides.
    val inner = LocalLandingInnerWidth.current
    if (inner != null) {
        Box(modifier.then(tag)) { StepStripBody(batch, m, stepRowWidth(m.chips) > inner) }
    } else {
        BoxWithConstraints(modifier.then(tag)) { StepStripBody(batch, m, stepRowWidth(m.chips) > maxWidth.value) }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun StepStripBody(batch: BatchLine, m: StepStripModel, narrow: Boolean) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        if (narrow) {
            val t = listOfNotNull(m.narrowText, m.currentName).joinToString(" · ")
            Text(t, style = theme.small(FontWeight.SemiBold, stepStyleColor(m.style, theme)), modifier = Modifier.testTag("landing-step-narrow:${batch.id}"))
        } else {
            FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                m.chips.forEach { c -> StepChipView(batch.id, c) }
            }
        }
        m.progressText?.let { p ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically, modifier = Modifier.testTag("landing-step-progress:${batch.id}")) {
                m.progressFraction?.let { Box(Modifier.width(120.dp)) { StepBar(it, theme) } }
                Text(p, style = theme.small(color = theme.muted))
            }
        }
        m.lines.forEachIndexed { n, l ->
            Text(l.text, style = theme.small(color = if (l.style == StepStyle.Normal) theme.muted else stepStyleColor(l.style, theme)),
                modifier = Modifier.testTag("landing-step-line:${batch.id}:$n"))
        }
    }
}

@Composable
private fun StepChipView(batch: Long, c: StepChip) {
    val theme = LocalTheme.current
    val color = if (c.stuck || c.state == StepChipState.Failed) theme.attention else theme.text
    val bg = when {
        c.stuck -> theme.attention.copy(alpha = 0.18f)
        c.state == StepChipState.Current -> theme.accent.copy(alpha = 0.18f)
        else -> Color.Transparent
    }
    Row(
        Modifier.alpha(if (c.state == StepChipState.Pending) 0.5f else 1f)
            .background(bg, RoundedCornerShape(4.dp)).padding(horizontal = 4.dp).testTag("landing-step:$batch:${c.id}"),
        horizontalArrangement = Arrangement.spacedBy(3.dp), verticalAlignment = Alignment.CenterVertically,
    ) {
        when (c.state) {
            StepChipState.Done -> Text("✓", style = theme.small(color = theme.ok))
            StepChipState.Failed -> Text("✗", style = theme.small(color = theme.attention))
            else -> {}
        }
        Text(c.name, style = theme.small(if (c.state == StepChipState.Current) FontWeight.SemiBold else FontWeight.Normal, color))
        c.round?.let { Text(it, style = theme.small(color = theme.muted)) }
    }
}
