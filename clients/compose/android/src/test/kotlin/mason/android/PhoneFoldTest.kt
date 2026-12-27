// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import mason.android.ui.tapWhileOpen
import org.junit.Assert.assertEquals
import org.junit.Test

class PhoneFoldTest {
    private fun taps(open: Boolean): Int {
        var n = 0
        tapWhileOpen(open) { n++ }
        return n
    }

    @Test fun anOpenButtonActs() = assertEquals(1, taps(true))

    @Test fun aClosingButtonTakesNoTap() = assertEquals(0, taps(false))
}
