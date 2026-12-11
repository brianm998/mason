// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.MonitorModel
import mason.v1.OwnerActionBlock
import mason.v1.OwnerActionItem
import mason.v1.TaskDetailView
import kotlin.test.Test
import kotlin.test.assertEquals

/** #2330, offscreen: the owner-action cards, their copy icons and Done/Undo. */
@OptIn(ExperimentalTestApi::class)
class OwnerActionCardUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun detail() = TaskDetailView(owner_action = listOf(
        OwnerActionItem(
            name = "KEY", scope = "repo", status = "missing", verify = "Run `mason ok`",
            blocks = listOf(
                OwnerActionBlock(kind = "text", text = "Add the `KEY` secret"),
                OwnerActionBlock(kind = "command", run = "gh secret set KEY"),
                OwnerActionBlock(kind = "edit", file_ = "/etc/mason.toml", text = "a = 1", action = "add"),
                OwnerActionBlock(kind = "content", label = "the key", text = "-----BEGIN-----"),
            ),
        ),
        OwnerActionItem(
            name = "TEAM", scope = "var", status = "ticked", ticked = true, can_untick = true,
            blocks = listOf(OwnerActionBlock(kind = "command", run = "never shown")),
        ),
    ))

    private fun model(copied: MutableList<String>) = MonitorModel().also { it.isOwner = true; it.copier = { t -> copied += t } }

    @Test fun cardsDrawAllFourBlockKindsWithACopyButtonPerBox() = runComposeUiTest {
        val copied = mutableListOf<String>()
        val m = model(copied)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { OwnerActionChecklist(m, 5, detail()) } }
        for (t in listOf("owner-action:card:KEY", "owner-action:card:TEAM", "owner-action:done:KEY", "owner-action:undo:TEAM",
            "owner-action:copy:KEY:1", "owner-action:copy:KEY:2", "owner-action:copy:KEY:3",
            "owner-action:copy-file:KEY:2", "owner-action:chip-copy:KEY:0:1", "owner-action:chip-copy:KEY:1000:1")) {
            onNodeWithTag(t).assertExists()
        }
        // The done card is collapsed to its header.
        assertEquals(0, onAllNodesWithTag("owner-action:copy:TEAM:0").fetchSemanticsNodes().size)
        onNodeWithTag("owner-action:header:TEAM").performClick()
        onNodeWithTag("owner-action:copy:TEAM:0").assertExists()
    }

    @Test fun copyButtonsPassTheBoxTextToTheCopier() = runComposeUiTest {
        val copied = mutableListOf<String>()
        val m = model(copied)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { OwnerActionChecklist(m, 5, detail()) } }
        onNodeWithTag("owner-action:copy:KEY:1").performClick()
        onNodeWithTag("owner-action:copy:KEY:2").performClick()
        onNodeWithTag("owner-action:copy:KEY:3").performClick()
        onNodeWithTag("owner-action:chip-copy:KEY:0:1").performClick()
        assertEquals(listOf("gh secret set KEY", "a = 1", "-----BEGIN-----", "KEY"), copied)
    }
}
