// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.MasonTokens

/**
 * The one switch for motion, and its durations in milliseconds; 0 means the change happens at once.
 * Motion is off unless a shipped app turns it on, so a view a test composes changes at once. The
 * same rules as the Swift `Motion`.
 */
data class Motion(
    /** An app asked for motion. */
    val enabled: Boolean = false,
    /** The system asks for reduced motion. */
    val reduced: Boolean = false,
) {
    /** A change of state in place (a hover, a highlight). */
    val fast: Int get() = duration(MasonTokens.motionFast)

    /** Something appearing, leaving or changing size. */
    val normal: Int get() = duration(MasonTokens.motionNormal)

    /** Items changing place. */
    val move: Int get() = duration(MasonTokens.motionMove)

    /** [move], or 0 when [count] items changing place are too many to animate. */
    fun move(count: Int): Int = if (count > MOVE_LIMIT) 0 else move

    private fun duration(milliseconds: Int): Int = if (enabled && !reduced) milliseconds else 0

    companion object {
        /** More items than this changing place at once move without animation. */
        const val MOVE_LIMIT = 150
    }
}
