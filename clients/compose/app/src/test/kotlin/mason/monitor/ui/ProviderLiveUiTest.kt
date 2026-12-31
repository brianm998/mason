// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.width
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshots.Snapshot
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.platform.WindowInfo
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.unit.dp
import mason.monitor.MonitorModel
import mason.v1.CommandResult
import mason.v1.ProviderStatus
import mason.v1.ServerMessage
import mason.v1.UsageView
import kotlinx.coroutines.channels.Channel
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertTrue

/** A local model's card shows the live view, which is asked for only while the page is in front. Offscreen. */
@OptIn(ExperimentalTestApi::class)
class ProviderLiveUiTest {
    private class Focus : WindowInfo {
        override var isWindowFocused by mutableStateOf(true)
    }

    private val answer = """{"providers":[
        {"name":"qwen","up":true,"atMs":"600000","hasRequestsRunning":true,"requestsRunning":1,
         "hasGpu":true,"gpuPercent":70,"hasMachineGpu":true,"machineGpuPercent":72,
         "points":[{"atMs":"600000","hasGpu":true,"gpuPercent":70}]},
        {"name":"marmot","up":false,"downReason":"connection refused","notMeasuredReason":"on marmot, not measured from here"}]}"""

    @Test fun localCardsShowLiveFiguresAndThePageStopsAskingWhenItLeaves() = runComposeUiTest {
        val m = MonitorModel()
        m.connected = true
        m.isOwner = true
        // The test ends each pause itself. A rendezvous: a tick is taken only by a page that is waiting.
        val ticks = Channel<Unit>()
        m.providerLivePause = { ticks.receive() }
        var asked = 0
        m.sender = { c -> if (c.raw?.path == "/providers/live") asked++ }
        m.usage = UsageView(providers = listOf(
            ProviderStatus(name = "claude", level = "ok", availability = "accepting", sessions_limit = 2),
            ProviderStatus(name = "qwen", level = "ok", availability = "accepting", sessions_limit = 1, location = "local"),
            ProviderStatus(name = "marmot", level = "down", availability = "down", sessions_limit = 1, location = "local"),
        ))
        val focus = Focus()
        var shown by mutableStateOf(true)
        setContent {
            CompositionLocalProvider(LocalTheme provides Theme(dark = false, scale = 1.0), LocalWindowInfo provides focus) {
                Box(Modifier.width(1100.dp)) { if (shown) ProvidersPage(m) }
            }
        }
        fun change(write: () -> Unit) {
            runOnUiThread { write(); Snapshot.sendApplyNotifications() }
            waitForIdle()
        }
        /** Ends the page's pause, if it is in one, and says whether it was. */
        fun tick(): Boolean = ticks.trySend(Unit).isSuccess.also { waitForIdle() }
        waitForIdle()
        assertEquals(1, asked, "asked at once")
        assertTrue(tick())
        assertEquals(2, asked, "and again after the pause")
        change { m.apply(ServerMessage(result = CommandResult(id = "prov-live", ok = true, json = answer))) }

        onNodeWithTag("providers:live-state:qwen", useUnmergedTree = true).assertTextEquals("running, 1 request")
        onNodeWithTag("providers:gpu-graph:qwen", useUnmergedTree = true).assertExists()
        onNodeWithTag("providers:live-gpu:qwen", useUnmergedTree = true).assertTextEquals("GPU 70% · whole Mac 72%")
        onNodeWithTag("providers:live-cpu:qwen", useUnmergedTree = true).assertDoesNotExist()
        onNodeWithTag("providers:live-state:marmot", useUnmergedTree = true)
            .assertTextEquals("model server not answering: connection refused")
        onNodeWithTag("providers:live-not-measured:marmot", useUnmergedTree = true).assertExists()
        onNodeWithTag("providers:gpu-graph:marmot", useUnmergedTree = true).assertDoesNotExist()
        onNodeWithTag("providers:live-state:claude", useUnmergedTree = true).assertDoesNotExist()

        change { focus.isWindowFocused = false }
        var before = asked
        assertFalse(tick(), "a window that is not in front waits for nothing")
        assertEquals(before, asked)
        change { focus.isWindowFocused = true }
        assertTrue(asked > before)

        change { shown = false }
        before = asked
        assertFalse(tick(), "a page that has gone stops asking")
        assertEquals(before, asked)
    }
}
