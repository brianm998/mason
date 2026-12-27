// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.expandHorizontally
import androidx.compose.animation.shrinkHorizontally
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.ui.layout.ContentScale
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.*
import androidx.compose.material3.HorizontalDivider
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.Modifier
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInParent
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.unit.dp
import mason.MasonTokens
import mason.monitor.MonitorModel

/**
 * The window (Part 17): the top bar, the banners (only while true), then the sidebar and
 * the main view, which show exactly one thing at a time.
 */
@Composable
fun RootView(model: MonitorModel, dark: Boolean = isSystemInDarkTheme()) {
    val theme = Theme(dark, model.textScale)
    CompositionLocalProvider(LocalTheme provides theme) {
        if (model.header == null) {
            StartView(model)
            return@CompositionLocalProvider
        }
        Column(Modifier.fillMaxSize().background(theme.background)) {
            Box(Modifier.testTag("top-bar")) { TopBar(model) }
            HorizontalDivider(color = theme.border)
            BannersView(model)
            BoxWithConstraints(Modifier.fillMaxSize()) {
                val factor = MonitorModel.sidebarFactor(model.textScale)
                val width = MonitorModel.fit(model.panelWidth(model.textScale), maxWidth.value.toDouble(), model.textScale)
                Row(Modifier.fillMaxSize()) {
                    SlidingSidebar(!model.sidebarHidden) {
                        SidebarPane(model, width.dp)
                        SidebarHandle(model, factor)
                    }
                    MainPane(model, Modifier.fillMaxSize().testTag("main-pane"))
                }
            }
        }
        model.addProject?.let { AddProjectDialog(model, it) }
        // Once for the window: a task's Land now is pressed on pages that have no host of their own.
        LandNowHost(model)
        ExpressHost(model)
    }
}

/**
 * The sidebar and its handle, sliding in and out from the leading edge. The content keeps its
 * width while it slides, so its text does not rewrap; a hidden one is not composed at all.
 */
@Composable
private fun SlidingSidebar(shown: Boolean, content: @Composable RowScope.() -> Unit) {
    val motion = LocalMotion.current
    if (motion.normal == 0) {
        if (shown) Row(Modifier.fillMaxHeight(), content = content)
        return
    }
    AnimatedVisibility(
        shown,
        enter = expandHorizontally(motion.normalSpec(), expandFrom = Alignment.End),
        exit = shrinkHorizontally(motion.normalSpec(), shrinkTowards = Alignment.End),
    ) { Row(Modifier.fillMaxHeight(), content = content) }
}

/** What the start view says, from the connection alone (never an estimate of progress). */
internal fun startStatus(connected: Boolean, reconnecting: Boolean): String =
    if (connected) "Connecting…" else if (reconnecting) "Daemon restarting, reconnecting…" else "Looking for the daemon…"

/**
 * Shown instead of the window until the first header arrives. The image is decorative and whole
 * (the robot is left, the word right: a crop would lose both); there is no progress bar.
 */
@Composable
private fun StartView(model: MonitorModel) {
    val theme = LocalTheme.current
    val image = remember { Mascot.brand("start_image") }
    Column(
        Modifier.fillMaxSize().background(theme.background).padding((MasonTokens.sizeSpacingLarge * theme.scale).dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        if (image != null) {
            Image(
                bitmap = image,
                contentDescription = null,
                contentScale = ContentScale.Fit,
                modifier = Modifier.widthIn(max = (MasonTokens.sizeMascotStartWidth * theme.scale).dp).fillMaxWidth(),
            )
            Spacer(Modifier.height((MasonTokens.sizeSpacingLarge * theme.scale).dp))
        }
        androidx.compose.material3.Text(startStatus(model.connected, model.reconnecting), style = theme.body())
    }
}

/**
 * The draggable divider: a hit area `sizeSidebarHandle` wide drawn as the usual thin line, with
 * a horizontal-resize cursor on hover. The pointer is read in the row's coordinates (the
 * handle's own offset is added), so the panel follows it without drift while it resizes.
 */
@Composable
private fun SidebarHandle(model: MonitorModel, factor: Double) {
    val theme = LocalTheme.current
    var left by remember { mutableStateOf(0f) }
    val density = LocalDensity.current
    val handle = MasonTokens.sizeSidebarHandle.dp
    Box(
        Modifier.fillMaxHeight().width(handle)
            .onGloballyPositioned { left = it.positionInParent().x }
            .pointerHoverIcon(PointerIcon(java.awt.Cursor(java.awt.Cursor.E_RESIZE_CURSOR)))
            .pointerInput(factor) {
                detectDragGestures { change, _ ->
                    change.consume()
                    // The line sits at the middle of the handle.
                    val x = (left + change.position.x) / density.density - MasonTokens.sizeSidebarHandle / 2.0
                    model.setSidebarWidth(x / factor)
                }
            },
        contentAlignment = Alignment.Center,
    ) {
        Box(Modifier.fillMaxHeight().width(androidx.compose.ui.unit.Dp.Hairline).background(theme.border))
    }
}
