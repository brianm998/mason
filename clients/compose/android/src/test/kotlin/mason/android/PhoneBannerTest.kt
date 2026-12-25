// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.phoneBannerRows
import mason.monitor.MonitorModel
import mason.monitor.ShownRows
import mason.v1.Banner
import mason.v1.HeaderView
import mason.v1.View
import org.junit.Assert.assertEquals
import org.junit.Test

class PhoneBannerTest {
    private fun note(kind: String, text: String = kind, level: String = "warning", target: String = "") =
        Banner(kind = kind, level = level, text = text, target = target)

    private fun model(vararg banners: Banner) = MonitorModel().also {
        it.connected = true
        it.header = HeaderView(banners = banners.toList())
    }

    private fun keys(m: MonitorModel) = phoneBannerRows(m).map { it.first }

    @Test fun aKeyFollowsTheBannerNotItsText() {
        val before = keys(model(note("a", "back in ~9 s"), note("b")))
        assertEquals(before, keys(model(note("a", "back in ~8 s"), note("b"))))
        assertEquals(before.drop(1), keys(model(note("b"))))
    }

    @Test fun twoAlikeHaveTheirOwnKeysAndInfoHasNoRow() {
        val k = keys(model(note("a"), note("a"), note("c", level = "info")))
        assertEquals(2, k.toSet().size)
    }

    @Test fun disconnectedIsOneRow() {
        val m = model(note("a"))
        m.connected = false
        assertEquals(listOf("connection"), keys(m))
    }

    private fun shown(rows: ShownRows<Int>) = { epoch: Int, animate: Boolean, keys: List<String> ->
        rows.update(keys.map { it to 0 }, epoch, animate).map { Triple(it.key, it.entering, it.leaving) }
    }

    @Test fun aRowThatGoesStaysInItsPlaceUntilDropped() {
        val rows = ShownRows<Int>()
        val show = shown(rows)
        assertEquals(listOf(Triple("a", false, false), Triple("b", false, false)), show(0, true, listOf("a", "b")))
        assertEquals(listOf(Triple("a", false, true), Triple("b", false, false), Triple("c", true, false)), show(0, true, listOf("b", "c")))
        rows.drop("a")
        assertEquals(listOf(Triple("b", false, false), Triple("c", false, false)), show(0, true, listOf("b", "c")))
    }

    @Test fun motionOffAndANewEpochSnap() {
        val show = shown(ShownRows())
        show(0, true, listOf("a"))
        assertEquals(listOf(Triple("b", false, false)), show(0, false, listOf("b")))
        assertEquals(listOf(Triple("c", false, false)), show(1, true, listOf("c")))
    }

    @Test fun theEpochChangesWithTheProjectsFirstView() {
        val m = MonitorModel()
        m.apply(View(header_ = HeaderView()))
        val first = m.headerStamp
        m.project = "p"
        assertEquals(first, m.headerStamp)
        m.apply(View(header_ = HeaderView(project = "p")))
        assertEquals(0 to "p", m.headerStamp)
    }
}
