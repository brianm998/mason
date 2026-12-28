// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.text
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import mason.monitor.Motion
import mason.monitor.chevronDegrees

/** Off by default; see [Motion]. */
internal val LocalMotion = compositionLocalOf { Motion() }

/** Turns motion on below, honouring [LocalReduceMotion]. For the app's window roots only, not `RootView`, which tests compose. */
@Composable
internal fun MotionEnabled(content: @Composable () -> Unit) {
    CompositionLocalProvider(LocalMotion provides Motion(enabled = true, reduced = LocalReduceMotion.current), content = content)
}

/**
 * A section that opens in place: it grows down and fades in, and leaves the same way. Closed
 * content is not composed once it has closed. The first value never animates, and with no motion
 * the change is a plain `if`. The content is one column, [spacing] apart, so give it the parent's.
 */
@Composable
internal fun Disclosure(open: Boolean, spacing: Dp = 0.dp, modifier: Modifier = Modifier, content: @Composable ColumnScope.() -> Unit) {
    val motion = LocalMotion.current
    val body: @Composable () -> Unit = { Column(modifier, Arrangement.spacedBy(spacing), content = content) }
    if (motion.normal == 0) {
        if (open) body()
    } else {
        AnimatedVisibility(
            open,
            enter = expandVertically(motion.normalSpec(), expandFrom = Alignment.Top) + fadeIn(motion.normalSpec()),
            exit = shrinkVertically(motion.normalSpec(), shrinkTowards = Alignment.Top) + fadeOut(motion.normalSpec()),
        ) { body() }
    }
}

/** [Disclosure] for one of several children of a row: it grows sideways, and the row wraps as before at the end. */
@Composable
internal fun RowDisclosure(open: Boolean, content: @Composable () -> Unit) {
    val motion = LocalMotion.current
    if (motion.normal == 0) {
        if (open) content()
    } else {
        AnimatedVisibility(
            open,
            enter = expandHorizontally(motion.normalSpec(), expandFrom = Alignment.Start) + fadeIn(motion.normalSpec()),
            exit = shrinkHorizontally(motion.normalSpec(), shrinkTowards = Alignment.Start) + fadeOut(motion.normalSpec()),
        ) { content() }
    }
}

/** One chevron, turned down when its section is open; to a reader it is the two characters it always was. */
@Composable
internal fun TurningChevron(open: Boolean, style: TextStyle) {
    val motion = LocalMotion.current
    val target = chevronDegrees(open)
    val turning = if (motion.normal == 0) null else animateFloatAsState(target, motion.normalSpec(), label = "chevron")
    Text("›", style = style, modifier = Modifier
        // Read in the draw phase: a turn does not recompose the row.
        .graphicsLayer { rotationZ = turning?.value ?: target }
        .clearAndSetSemantics { text = AnnotatedString(if (open) "⌄" else "›") })
}

/**
 * [animatePlacement] with the desktop's spring. [enabled] is false for the dragged card, which
 * follows the pointer.
 */
internal fun Modifier.animatePlacement(enabled: Boolean): Modifier =
    animatePlacement(enabled) { spring(stiffness = Spring.StiffnessMediumLow) }
