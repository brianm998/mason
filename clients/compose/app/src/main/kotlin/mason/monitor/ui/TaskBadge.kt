// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.width
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import mason.monitor.BarTip
import mason.monitor.TaskBadgeStyle

/** True when the system asks for no motion; the live tip then does not flash. Tests provide it. */
internal val LocalReduceMotion = compositionLocalOf { systemReducesMotion() }

/** Desktop has no portable setting: `MASON_REDUCE_MOTION=1` (or `-Dmason.reduceMotion=true`) stands in for it. */
internal fun systemReducesMotion(): Boolean =
    System.getProperty("mason.reduceMotion") == "true" || System.getenv("MASON_REDUCE_MOTION") == "1"

/** The fill of a badge: amber warns, red asks for action, gray informs (held is never amber). */
@Composable
internal fun TaskBadgeStyle.Level.color(): Color {
    val theme = LocalTheme.current
    return when (this) {
        TaskBadgeStyle.Level.WARN -> theme.slow
        TaskBadgeStyle.Level.ACT -> theme.attention
        TaskBadgeStyle.Level.INFO -> theme.muted
    }
}

/**
 * The task health badge: a circle ringed in the canvas colour, an icon per kind, or the number of
 * problems when there is more than one. Hidden from accessibility: the card's label carries [TaskBadgeStyle.spoken].
 */
@Composable
internal fun TaskBadgeView(style: TaskBadgeStyle, diameter: Dp, modifier: Modifier = Modifier, tag: String = "badge", label: String? = null) {
    val theme = LocalTheme.current
    val fill = style.level.color()
    Box(modifier.size(diameter).clip(CircleShape).background(theme.background).testTag(tag).clearAndSetSemantics { if (label != null) contentDescription = label }, contentAlignment = Alignment.Center) {
        Box(Modifier.size(diameter * 0.76f).clip(CircleShape).background(fill), contentAlignment = Alignment.Center) {
            val n = style.count
            if (n != null) {
                Text(n.toString(), style = TextStyle(color = Color.White, fontSize = (diameter.value * 0.5f).sp, fontWeight = FontWeight.Bold))
            } else {
                BadgeIcon(style.icon, diameter * 0.5f)
            }
        }
    }
}

@Composable
private fun BadgeIcon(icon: TaskBadgeStyle.Icon, size: Dp) {
    val glyph = when (icon) {
        TaskBadgeStyle.Icon.ZZZ -> "z"
        TaskBadgeStyle.Icon.QUESTION -> "?"
        TaskBadgeStyle.Icon.EXCLAMATION -> "!"
        else -> null
    }
    if (glyph != null) {
        Text(glyph, style = TextStyle(color = Color.White, fontSize = (size.value * 1.1f).sp, fontWeight = FontWeight.Bold))
        return
    }
    Canvas(Modifier.size(size)) {
        val w = size.toPx() * 0.16f
        val s = this.size
        val st = Stroke(w)
        when (icon) {
            TaskBadgeStyle.Icon.PAUSE -> {
                drawRect(Color.White, Offset(s.width * 0.18f, s.height * 0.1f), Size(s.width * 0.24f, s.height * 0.8f))
                drawRect(Color.White, Offset(s.width * 0.58f, s.height * 0.1f), Size(s.width * 0.24f, s.height * 0.8f))
            }
            TaskBadgeStyle.Icon.CLOCK -> {
                drawCircle(Color.White, s.minDimension / 2 - w / 2, style = st)
                drawLine(Color.White, center, Offset(center.x, s.height * 0.22f), strokeWidth = w)
                drawLine(Color.White, center, Offset(s.width * 0.72f, center.y), strokeWidth = w)
            }
            TaskBadgeStyle.Icon.HOURGLASS -> {
                val p = Path().apply {
                    moveTo(s.width * 0.15f, 0f); lineTo(s.width * 0.85f, 0f); lineTo(s.width * 0.15f, s.height); lineTo(s.width * 0.85f, s.height); close()
                }
                drawPath(p, Color.White)
            }
            else -> drawArc(Color.White, 40f, 280f, false, Offset(w, w), Size(s.width - 2 * w, s.height - 2 * w), style = st)
        }
    }
}

/**
 * The bright tip at the edge of a running segment's fill: flashes when the step updates and fades
 * over its stale-after time. Under reduced motion it does not flash, and its opacity still follows
 * the fade. Hidden from accessibility.
 */
@Composable
internal fun GraphTipView(tip: BarTip, segmentWidth: Dp, modifier: Modifier = Modifier, position: () -> Float = { tip.position }) {
    val reduce = LocalReduceMotion.current
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(tip) {
        while (true) { now = System.currentTimeMillis(); delay(500) }
    }
    val o = tip.opacity(now)
    if (o <= 0f) return
    val flash = tip.flashing(now, reduce)
    val w = if (flash) 3.dp else 2.dp
    // Read in the layout phase: a tip that moves with its fill does not recompose.
    val at = Modifier.offset { IntOffset((segmentWidth * position() - 2.dp).coerceIn(0.dp, maxOf(0.dp, segmentWidth - 2.dp)).roundToPx(), 0) }
    Box(modifier.then(at).width(w).fillMaxHeight().background(Color.White.copy(alpha = if (flash) 1f else o)).testTag("graph:tip").clearAndSetSemantics { })
}
