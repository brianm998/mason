// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.v1.*
import kotlin.test.Test

/** Home's Hosts section as cards (#1156): a card per host, a task card per task, plain cards for runs no task owns. */
@OptIn(ExperimentalTestApi::class)
class HostsSectionTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun run(id: Long, kind: String, name: String, since: Long) = HostRun(
        task = TaskRow(id = id, key = "mason #$id", title = "Task $id", project = "mason", state = "developing"),
        kind = kind, name = name, host = "node:marmot", since_ms = since,
    )

    private fun model(vararg hosts: HostView) = MonitorModel().apply {
        connected = true
        home = HomeView(status = "Working", hosts = hosts.toList())
    }

    @Test fun aHostWithTwoTasksDrawsTwoTaskCardsAndAnIdleHostSaysIdle() = runComposeUiTest {
        val m = model(
            HostView(kind = "local", name = "this Mac", status = "accepting"),
            HostView(kind = "node", name = "marmot", status = "2 of 4 jobs",
                runs = listOf(run(7, "agent", "develop", 1000), run(9, "check", "unit", 2000))),
        )
        setContent { CompositionLocalProvider(LocalTheme provides theme) { HostsSection(m) } }
        onNodeWithTag("hosts:node:marmot").assertExists()
        onNodeWithTag("hosts:card:marmot:7").assertExists()
        onNodeWithTag("hosts:card:marmot:9").assertExists()
        onNodeWithTag("hosts:idle:this Mac").assertExists()
        onNodeWithText("idle").assertExists()
    }

    @Test fun aBatchRunIsAPlainCard() = runComposeUiTest {
        val m = model(HostView(kind = "node", name = "marmot", runs = listOf(HostRun(kind = "batch", name = "b12", host = "node:marmot"))))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { HostsSection(m) } }
        onNodeWithTag("hosts:run:marmot:0").assertExists()
        onNodeWithText("batch b12").assertExists()
    }

    @Test fun theSectionIsAbsentWhenNothingIsVisible() = runComposeUiTest {
        val m = model(HostView(kind = "local", name = "this Mac"))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { HostsSection(m) } }
        onNodeWithTag("hosts").assertDoesNotExist()
        onNodeWithTag("hosts:local:this Mac").assertDoesNotExist()
    }
}
