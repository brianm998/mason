// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

/**
 * What typing a number into a monitor control means: the text is trimmed, read as a whole number
 * and kept only inside the control's range. Anything else is not sent.
 */
object NumberEntryRule {
    sealed class Outcome {
        data class Value(val n: Int) : Outcome()
        /** Not sent; [hint] is the line shown under the field ("1 to 200"). */
        data class Invalid(val hint: String) : Outcome()
    }

    /** The hint shown for a range: "1 to 200". */
    fun hint(range: IntRange): String = "${range.first} to ${range.last}"

    fun parse(text: String, range: IntRange): Outcome {
        val n = text.trim().toIntOrNull()
        return if (n != null && n in range) Outcome.Value(n) else Outcome.Invalid(hint(range))
    }
}
