// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import mason.MasonTokens as T

fun hex(s: String): Color {
    val v = s.trim('#').toLong(16)
    return Color(
        red = ((v shr 16) and 0xFF) / 255f,
        green = ((v shr 8) and 0xFF) / 255f,
        blue = (v and 0xFF) / 255f,
    )
}

/**
 * Colours and sizes from the one token file (`clients/tokens.toml`), light or dark,
 * and text sized by the user's scale. Text reflows with the scale: it is real text
 * at a larger size, never a zoomed picture.
 */
@Immutable
class Theme(val dark: Boolean, val scale: Double) {
    private fun c(light: String, dark: String) = hex(if (this.dark) dark else light)

    val background get() = c(T.colorLightBackground, T.colorDarkBackground)
    val surface get() = c(T.colorLightSurface, T.colorDarkSurface)
    val text get() = c(T.colorLightText, T.colorDarkText)
    val muted get() = c(T.colorLightTextMuted, T.colorDarkTextMuted)
    val accent get() = c(T.colorLightAccent, T.colorDarkAccent)
    /** A link: a task or issue reference that opens a page. Not the accent, which also tints selected rows. */
    val link get() = c(T.colorLightLink, T.colorDarkLink)
    val attention get() = c(T.colorLightAttention, T.colorDarkAttention)
    val attentionTint get() = c(T.colorLightAttentionTint, T.colorDarkAttentionTint)
    val slow get() = c(T.colorLightSlow, T.colorDarkSlow)
    val ok get() = c(T.colorLightOk, T.colorDarkOk)
    val projectOk get() = c(T.colorLightProjectOk, T.colorDarkProjectOk)
    val projectWarn get() = c(T.colorLightProjectWarn, T.colorDarkProjectWarn)
    val projectError get() = c(T.colorLightProjectError, T.colorDarkProjectError)
    val projectInactive get() = c(T.colorLightProjectInactive, T.colorDarkProjectInactive)
    val ciGreen get() = c(T.colorLightCiGreen, T.colorDarkCiGreen)
    val ciRunning get() = c(T.colorLightCiRunning, T.colorDarkCiRunning)
    val ciRed get() = c(T.colorLightCiRed, T.colorDarkCiRed)
    val ciMuted get() = c(T.colorLightCiMuted, T.colorDarkCiMuted)
    val ciRedBackground get() = c(T.colorLightCiRedBackground, T.colorDarkCiRedBackground)
    fun ciDot(t: mason.monitor.CiCardTone): Color = when (t) {
        mason.monitor.CiCardTone.GREEN -> ciGreen
        mason.monitor.CiCardTone.RUNNING, mason.monitor.CiCardTone.RERUNNING -> ciRunning
        mason.monitor.CiCardTone.RED -> ciRed
        mason.monitor.CiCardTone.WARN -> slow
        mason.monitor.CiCardTone.UNKNOWN, mason.monitor.CiCardTone.NONE -> ciMuted
    }
    val border get() = c(T.colorLightBorder, T.colorDarkBorder)

    /** A CPU share's colour by `CpuRow.color`: "1".."10" for tasks, or "masond", "monitor", "sccache", "other". */
    fun cpu(key: String): Color = when (key) {
        "1" -> c(T.colorLightCpu1, T.colorDarkCpu1)
        "2" -> c(T.colorLightCpu2, T.colorDarkCpu2)
        "3" -> c(T.colorLightCpu3, T.colorDarkCpu3)
        "4" -> c(T.colorLightCpu4, T.colorDarkCpu4)
        "5" -> c(T.colorLightCpu5, T.colorDarkCpu5)
        "6" -> c(T.colorLightCpu6, T.colorDarkCpu6)
        "7" -> c(T.colorLightCpu7, T.colorDarkCpu7)
        "8" -> c(T.colorLightCpu8, T.colorDarkCpu8)
        "9" -> c(T.colorLightCpu9, T.colorDarkCpu9)
        "10" -> c(T.colorLightCpu10, T.colorDarkCpu10)
        "masond" -> c(T.colorLightCpuMasond, T.colorDarkCpuMasond)
        "monitor" -> c(T.colorLightCpuMonitor, T.colorDarkCpuMonitor)
        "sccache" -> c(T.colorLightCpuSccache, T.colorDarkCpuSccache)
        else -> c(T.colorLightCpuOther, T.colorDarkCpuOther)
    }
    /** A task state's bar colour on the Timeline page (`state_*` tokens); unknown states are grey. */
    fun stateColor(state: String): Color = when (state) {
        "queued" -> c(T.colorLightStateQueued, T.colorDarkStateQueued)
        "exploring" -> c(T.colorLightStateExploring, T.colorDarkStateExploring)
        "developing" -> c(T.colorLightStateDeveloping, T.colorDarkStateDeveloping)
        "testing" -> c(T.colorLightStateTesting, T.colorDarkStateTesting)
        "review" -> c(T.colorLightStateReview, T.colorDarkStateReview)
        "landing" -> c(T.colorLightStateLanding, T.colorDarkStateLanding)
        "needs_attention" -> c(T.colorLightStateNeedsAttention, T.colorDarkStateNeedsAttention)
        "failed" -> c(T.colorLightStateFailed, T.colorDarkStateFailed)
        "proposed" -> c(T.colorLightStateProposed, T.colorDarkStateProposed)
        "deferred" -> c(T.colorLightStateDeferred, T.colorDarkStateDeferred)
        else -> muted
    }
    val cpuIdle get() = c(T.colorLightCpuIdle, T.colorDarkCpuIdle)

    private fun s(n: Int): Dp = (n * scale).dp
    val tileMinWidth get() = s(T.sizeTileMinWidth)
    val tileHeight get() = s(T.sizeTileHeight)
    val spacing get() = s(T.sizeSpacing)
    val spacingSmall get() = s(T.sizeSpacingSmall)
    val spacingLarge get() = s(T.sizeSpacingLarge)
    val radius get() = T.sizeCornerRadius.dp
    val cell get() = s(T.sizeProgressCell)
    val mascotStatus get() = s(T.sizeMascotStatus)
    val mascotEmpty get() = s(T.sizeMascotEmpty)
    val mascotBannerIcon get() = s(T.sizeMascotBannerIcon)
    val illustration get() = s(T.sizeMascotIllustration)
    val mascotIconSmall get() = s(T.sizeMascotIconSmall)
    val mascotIcon get() = s(T.sizeMascotIcon)

    private fun style(size: Int, weight: FontWeight, color: Color, family: FontFamily? = null) =
        TextStyle(fontSize = (size * scale).sp, fontWeight = weight, color = color, fontFamily = family)

    fun body(w: FontWeight = FontWeight.Normal, color: Color = text) = style(T.sizeTextBody, w, color)
    fun small(w: FontWeight = FontWeight.Normal, color: Color = muted) = style(T.sizeTextSmall, w, color)
    fun title(w: FontWeight = FontWeight.SemiBold, color: Color = text) = style(T.sizeTextTitle, w, color)
    fun count(color: Color = text) = style(T.sizeTextCount, FontWeight.SemiBold, color)
    /** The large pairing code (`text_display`). */
    fun display(color: Color = text) = style(T.sizeTextDisplay, FontWeight.Bold, color, FontFamily.Monospace)
    fun mono(color: Color = muted) = style(T.sizeTextSmall, FontWeight.Normal, color, FontFamily.Monospace)
}

val LocalTheme = compositionLocalOf { Theme(dark = false, scale = 1.0) }
