// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.AnimationVector4D
import androidx.compose.animation.core.FiniteAnimationSpec
import androidx.compose.animation.core.VectorConverter
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateMapOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.onPlaced
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.SemanticsPropertyKey
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.toSize
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.BatchLine
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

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
 *
 * With motion on (#3772) one highlight glides to the current step. A caller whose data can be replaced whole
 * (a new connection) puts its own `key` around the strip, so that nothing animates then.
 */
@Composable
internal fun LandingStepStrip(batch: BatchLine, nowMs: Long, modifier: Modifier = Modifier) {
    val m = LandingSteps.model(batch, nowMs) ?: return
    val tag = Modifier.fillMaxWidth().testTag("landing-step-strip:${batch.id}")
    // The project card sits in an intrinsic-height row, which a BoxWithConstraints cannot be measured in:
    // there the card's own inner width decides.
    val inner = LocalLandingInnerWidth.current
    if (inner != null) {
        Box(modifier.then(tag)) { key(batch.id) { StepStripBody(batch, m, stepRowWidth(m.chips) > inner) } }
    } else {
        BoxWithConstraints(modifier.then(tag)) { key(batch.id) { StepStripBody(batch, m, stepRowWidth(m.chips) > maxWidth.value) } }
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
            StepChipRow(batch.id, m.chips)
        }
        m.progressText?.let { p ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically, modifier = Modifier.testTag("landing-step-progress:${batch.id}")) {
                // Another step's bar is another bar: its first value does not animate.
                m.progressFraction?.let { f -> key(m.currentName) { Box(Modifier.width(120.dp)) { MovingStepBar(f, theme) } } }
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
private fun MovingStepBar(fraction: Double, theme: Theme) {
    val motion = LocalMotion.current
    val shown = if (motion.normal == 0) null else animateFloatAsState(fraction.toFloat(), motion.normalSpec(), label = "step-bar")
    StepBar(shown?.value?.toDouble() ?: fraction, theme)
}

/** Where the highlight is drawn, in the chip row's pixels; null without a current step. For tests. */
internal val StepHighlightBounds = SemanticsPropertyKey<() -> Rect?>("StepHighlightBounds")

/**
 * The highlight behind the current step's chip. It glides when another chip becomes current, and goes there
 * at once the first time, when the strip wraps differently, or when the same chip only changes its size.
 */
private class StepHighlight {
    private var id: String? = null
    private var target: Rect? = null
    private var lines: Map<String, Int> = emptyMap()
    private var anim: Animatable<Rect, AnimationVector4D>? = null

    val shown: Rect? get() = anim?.value

    fun hide() {
        anim = null
    }

    fun place(chip: String, to: Rect, wrap: Map<String, Int>, glide: Boolean, scope: CoroutineScope, spec: FiniteAnimationSpec<Rect>): Rect {
        val rewrapped = wrap.any { (k, line) -> lines[k].let { it != null && it != line } }
        var a = anim
        if (a == null || !glide || rewrapped || (chip == id && to != target)) {
            a = Animatable(to, Rect.VectorConverter)
            anim = a
        } else if (chip != id) {
            val moving = a
            scope.launch { moving.animateTo(to, spec) }
        }
        id = chip
        target = to
        lines = wrap
        return a.value
    }
}

/** The line of the wrapped row each placed chip is on. */
private fun chipLines(chips: List<StepChip>, bounds: Map<String, Rect>): Map<String, Int> {
    val tops = chips.mapNotNull { bounds[it.id]?.top }.distinct().sorted()
    return chips.mapNotNull { c -> bounds[c.id]?.let { c.id to tops.indexOf(it.top) } }.toMap()
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun StepChipRow(batch: Long, chips: List<StepChip>) {
    val theme = LocalTheme.current
    val motion = LocalMotion.current
    val scope = rememberCoroutineScope()
    val bounds = remember { mutableStateMapOf<String, Rect>() }
    val highlight = remember { StepHighlight() }
    val current = chips.firstOrNull { it.state == StepChipState.Current }
    val fill = (if (current?.stuck == true) theme.attention else theme.accent).copy(alpha = 0.18f)
    val fading = if (motion.fast == 0) null else animateColorAsState(fill, motion.fastSpec(), label = "step-highlight")
    FlowRow(
        Modifier.testTag("landing-step-chips:$batch")
            .semantics { this[StepHighlightBounds] = { highlight.shown } }
            // Read in the draw phase, after every chip is placed: a glide does not recompose the strip.
            .drawBehind {
                val to = current?.let { bounds[it.id] }
                if (current == null || to == null) {
                    highlight.hide()
                    return@drawBehind
                }
                val r = highlight.place(current.id, to, chipLines(chips, bounds), motion.move > 0, scope, motion.moveSpec())
                drawRoundRect(fading?.value ?: fill, r.topLeft, r.size, CornerRadius(4.dp.toPx()))
            },
        horizontalArrangement = Arrangement.spacedBy(theme.spacing),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        chips.forEach { c ->
            key(c.id) {
                StepChipView(batch, c, highlighted = c.id == current?.id, Modifier.onPlaced { bounds[c.id] = Rect(it.positionInParent(), it.size.toSize()) })
            }
        }
    }
}

@Composable
private fun StepChipView(batch: Long, c: StepChip, highlighted: Boolean, modifier: Modifier) {
    val theme = LocalTheme.current
    val motion = LocalMotion.current
    val color = if (c.stuck || c.state == StepChipState.Failed) theme.attention else theme.text
    // A stuck step that is not the current one keeps a fill of its own.
    val bg = if (c.stuck && !highlighted) theme.attention.copy(alpha = 0.18f) else Color.Transparent
    val dim = if (c.state == StepChipState.Pending) 0.5f else 1f
    val dimming = if (motion.fast == 0) null else animateFloatAsState(dim, motion.fastSpec(), label = "step-dim")
    val ink = if (motion.fast == 0) null else animateColorAsState(color, motion.fastSpec(), label = "step-ink")
    Row(
        modifier.testTag("landing-step:$batch:${c.id}").graphicsLayer { alpha = dimming?.value ?: dim }
            .background(bg, RoundedCornerShape(4.dp)).padding(horizontal = 4.dp),
        horizontalArrangement = Arrangement.spacedBy(3.dp), verticalAlignment = Alignment.CenterVertically,
    ) {
        when (c.state) {
            StepChipState.Done -> Text("✓", style = theme.small(color = theme.ok))
            StepChipState.Failed -> Text("✗", style = theme.small(color = theme.attention))
            else -> {}
        }
        Text(c.name, style = theme.small(if (c.state == StepChipState.Current) FontWeight.SemiBold else FontWeight.Normal, ink?.value ?: color))
        c.round?.let { Text(it, style = theme.small(color = theme.muted)) }
    }
}
