// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.compose.ui.test.runComposeUiTest
import java.awt.datatransfer.DataFlavor
import java.awt.datatransfer.StringSelection
import java.awt.datatransfer.Transferable
import java.io.File
import java.util.concurrent.Executor
import mason.monitor.*
import mason.v1.DecisionCard
import mason.v1.CardOption
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Attached files on the question card and the task page, offscreen. */
@OptIn(ExperimentalTestApi::class)
class AttachmentUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun model() = MonitorModel().also {
        it.isOwner = true
        it.attachments.io = Executor { r -> r.run() }
        it.attachments.transport = AttachmentTransport { r ->
            val json = when (r.method) {
                "GET" -> "{\"attachments\":[{\"name\":\"log.txt\",\"bytes\":12}]}"
                else -> "{\"attachment\":{\"name\":\"log.txt\",\"bytes\":12}}"
            }
            AttachmentResponse(200, json.toByteArray())
        }
    }

    @Test fun theCardListsAFileAttachedFromIt() = runComposeUiTest {
        val m = model()
        val file = File.createTempFile("log", ".txt").apply { writeText("hello"); deleteOnExit() }
        val card = DecisionCard(ask = "Which?", options = listOf(CardOption(label = "a"), CardOption(label = "b")))
        setContent {
            CompositionLocalProvider(LocalTheme provides theme, LocalFileChooser provides { listOf(file) }) {
                DecisionCardView(m, 5, card)
            }
        }
        onNodeWithTag("card:5:attach").performClick()
        onNodeWithTag("attachment:5:log.txt").assertExists()
        onNodeWithTag("attachment:5:remove:log.txt").assertExists()
        onNodeWithText("12 B").assertExists()
    }

    @Test fun theTaskPageListsTheTasksFiles() = runComposeUiTest {
        val m = model()
        m.connected = true
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskAttachmentsSection(m, 5, "landed") } }
        waitForIdle()
        onNodeWithText("Attachments").assertExists()
        onNodeWithTag("attachment:5:log.txt").assertExists()
        // A finished task's files can be opened, not changed.
        onNodeWithTag("attachment:5:open:log.txt").assertExists()
        onNodeWithTag("attachment:5:remove:log.txt").assertDoesNotExist()
    }

    @Test fun onlyAClipboardWithoutTextGivesFiles() {
        assertTrue(pasteContent(StringSelection("hello")).attachments.isEmpty())
        val image = object : Transferable {
            override fun getTransferDataFlavors() = arrayOf(DataFlavor.imageFlavor)
            override fun isDataFlavorSupported(f: DataFlavor) = f == DataFlavor.imageFlavor
            override fun getTransferData(f: DataFlavor): Any = java.awt.image.BufferedImage(2, 2, java.awt.image.BufferedImage.TYPE_INT_ARGB)
        }
        assertEquals("pasted image.png", pasteContent(image).attachments.single().name)
    }
}
