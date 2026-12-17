// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Row
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.runComposeUiTest
import androidx.compose.ui.graphics.toPixelMap
import mason.monitor.*
import mason.v1.*
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertTrue

/** Task #3057: a waiting and a ready queued card side by side, rendered offscreen. */
@OptIn(ExperimentalTestApi::class)
class CardWaitingFadeUiTest {
    private val theme = Theme(dark = false, scale = 1.0)

    private fun content(id: Long, waitingOn: String) =
        TaskCardContent.of(TaskRow(id = id, key = "#$id", title = "T", state = "queued", waiting_on = waitingOn))

    @Test fun aWaitingCardIsLessSaturatedThanAReadyOne() = runComposeUiTest {
        mainClock.autoAdvance = false
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                Row {
                    TaskCard(content(1, ""), TaskCardSize.M)
                    TaskCard(content(2, "landing"), TaskCardSize.M)
                }
            }
        }
        mainClock.advanceTimeByFrame()
        fun sat(tag: String): Double {
            val img = onNodeWithTag(tag).captureToImage().toPixelMap()
            val p = img[img.width - 4, img.height / 2]
            return CardFade.hsl(p.red.toDouble(), p.green.toDouble(), p.blue.toDouble()).second
        }
        assertTrue(sat("graph:card:2") < sat("graph:card:1"))
    }

    @Test fun thePhraseIsInTheSpokenText() {
        assertEquals("waiting: for another task to land", content(2, "landing").waitingPhrase)
        assertEquals("", content(1, "").waitingPhrase)
    }
}
