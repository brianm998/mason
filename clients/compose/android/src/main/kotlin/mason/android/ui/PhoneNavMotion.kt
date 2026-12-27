// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.ContentTransform
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.runtime.saveable.SaveableStateHolder
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.LayoutDirection
import mason.monitor.Motion
import mason.monitor.Page
import mason.monitor.PhoneNav
import mason.monitor.PhoneScreen
import mason.monitor.ui.normalSpec

/** Which way a change of screen goes. */
internal enum class PhoneNavDirection {
    /** Deeper: the new page slides in from the end edge. */
    Push,
    /** Shallower: the old page slides out to the end edge. */
    Pop,
    /** Another page at the same depth: neither way, a fade alone. */
    Fade,
}

internal fun phoneNavDirection(from: PhoneNav, to: PhoneNav): PhoneNavDirection = when {
    to.stack.size > from.stack.size -> PhoneNavDirection.Push
    to.stack.size < from.stack.size -> PhoneNavDirection.Pop
    else -> PhoneNavDirection.Fade
}

/** Where the end edge is for a page [width] wide: to the right, or to the left when right-to-left. */
internal fun phoneNavOffset(width: Int, rtl: Boolean): Int = if (rtl) -width else width

/**
 * The stack on screen and how it got there. A new [generation] is a change shown at once: what is drawn
 * for it starts again, so the new screen is a first value and there is no leaving page.
 */
internal data class PhoneShown(
    val nav: PhoneNav = PhoneNav(),
    val project: String = "",
    val generation: Int = 0,
    val direction: PhoneNavDirection = PhoneNavDirection.Fade,
    /** Changes of screen so far; the entering page is drawn above the leaving one, so it takes the taps. */
    val moves: Int = 0,
) {
    /**
     * [next] under [project]. At once with motion off or reduced, on a project change (the leaving
     * page's data is gone) and for a [link] from a notification.
     */
    fun to(next: PhoneNav, project: String, motion: Motion, link: Boolean = false): PhoneShown {
        if (next == nav) return copy(project = project)
        val atOnce = link || project != this.project || motion.normal == 0
        return PhoneShown(next, project, if (atOnce) generation + 1 else generation, phoneNavDirection(nav, next), moves + 1)
    }
}

/** The key one stack's saved state (its scroll positions) is kept under. */
internal fun phoneNavKey(stack: List<Page>): String = stack.joinToString(" ") { it.url }

/**
 * The saved state to forget on going from [from] to [to]: that of the stacks popped or replaced, and of
 * all of them on another project. What stays below keeps its scroll position.
 */
internal fun phoneNavDropped(from: PhoneShown, to: PhoneShown): List<String> {
    fun keys(n: PhoneNav) = (0..n.stack.size).map { phoneNavKey(n.stack.take(it)) }
    val kept = if (from.project == to.project) keys(to.nav).toSet() else emptySet()
    return keys(from.nav).filter { it !in kept }
}

/** Only the entering page takes taps. */
internal fun phoneNavTakesTaps(page: PhoneNav, current: PhoneNav): Boolean = page == current

/** The screen of [shown], sliding from the one before it. */
@Composable
internal fun PhoneNavHost(shown: PhoneShown, saved: SaveableStateHolder, modifier: Modifier, screen: @Composable (PhoneScreen) -> Unit) {
    val motion = LocalMotion.current
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    Box(modifier) {
        key(shown.generation) {
            AnimatedContent(
                targetState = shown,
                modifier = Modifier.fillMaxSize(),
                contentKey = { it.nav.stack },
                label = "phone-nav",
                transitionSpec = {
                    val fadeIn = fadeIn(motion.normalSpec())
                    val fadeOut = fadeOut(motion.normalSpec())
                    val slide = motion.normalSpec<IntOffset>()
                    val direction = targetState.direction
                    ContentTransform(
                        targetContentEnter = if (direction == PhoneNavDirection.Push) slideInHorizontally(slide) { phoneNavOffset(it, rtl) } + fadeIn else fadeIn,
                        initialContentExit = if (direction == PhoneNavDirection.Pop) slideOutHorizontally(slide) { phoneNavOffset(it, rtl) } + fadeOut else fadeOut,
                        targetContentZIndex = targetState.moves.toFloat(),
                        sizeTransform = null,
                    )
                },
            ) { page ->
                Box(Modifier.fillMaxSize().takingTaps(phoneNavTakesTaps(page.nav, shown.nav))) {
                    saved.SaveableStateProvider(phoneNavKey(page.nav.stack)) { screen(page.nav.screen) }
                }
            }
        }
    }
}

/** With [takes] false, every touch is used up before anything below sees it. */
private fun Modifier.takingTaps(takes: Boolean): Modifier = if (takes) this else pointerInput(Unit) {
    awaitPointerEventScope {
        while (true) awaitPointerEvent(PointerEventPass.Initial).changes.forEach { it.consume() }
    }
}
