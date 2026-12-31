// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.platform.LocalWindowInfo
import mason.monitor.MonitorModel

/**
 * Asks for the live view of the local model accounts while this is composed and [inFront]: at once,
 * then every `providerLiveIntervalMs`. Leaving the page, or the window or app, stops it.
 */
@Composable
fun FollowProviderLive(model: MonitorModel, inFront: Boolean = LocalWindowInfo.current.isWindowFocused) {
    LaunchedEffect(model, inFront) { if (inFront) model.followProviderLive() }
}
