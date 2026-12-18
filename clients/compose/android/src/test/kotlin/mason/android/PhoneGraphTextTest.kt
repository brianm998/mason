// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android

import androidx.compose.material3.Typography
import androidx.compose.ui.text.font.FontWeight
import mason.android.ui.phoneCardStyles
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotEquals

/** Task #2835: the phone graph card's text sizes come from the theme's typography, none from the card. */
class PhoneGraphTextTest {
    @Test fun everyCardLineUsesTheThemesBodySize() {
        val t = Typography()
        val s = phoneCardStyles(t)
        for (style in listOf(s.key, s.project, s.title, s.status)) {
            assertEquals(t.bodyMedium.fontSize, style.fontSize)
            assertNotEquals(androidx.compose.ui.unit.TextUnit.Unspecified, style.fontSize)
        }
        assertEquals(FontWeight.SemiBold, s.key.fontWeight)
    }

    @Test fun aLargerThemeSizeCarriesThrough() {
        val t = Typography(bodyMedium = Typography().bodyMedium.copy(fontSize = androidx.compose.ui.unit.TextUnit(21f, androidx.compose.ui.unit.TextUnitType.Sp)))
        assertEquals(t.bodyMedium.fontSize, phoneCardStyles(t).title.fontSize)
    }
}
