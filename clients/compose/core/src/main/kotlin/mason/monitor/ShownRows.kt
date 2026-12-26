// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import mason.v1.Banner

/** A banner's identity across updates: what it is about, never its text (a changed countdown is the same banner). */
fun bannerKey(b: Banner): String = listOf(b.kind, b.project, b.mode, b.session.toString(), b.action, b.target).joinToString(":")

/** [rows] with a repeated key told apart by how often it came before. */
fun <T> distinctRows(rows: List<Pair<String, T>>): List<Pair<String, T>> {
    val seen = HashMap<String, Int>()
    return rows.map { (k, v) -> val n = seen[k] ?: 0; seen[k] = n + 1; (if (n == 0) k else "$k#$n") to v }
}

/**
 * A row of a stack that animates its rows. [entering] is a row that was not there before; a
 * [leaving] row is gone from the data and keeps its last [value] until its exit ends.
 */
data class ShownRow<T>(val key: String, val value: T, val entering: Boolean = false, val leaving: Boolean = false)

/**
 * The rows of [now], in order, and with [animate] also those of [last] that are gone, each marked
 * leaving and left after the row it followed. Without [animate] the result is [now] alone.
 */
fun <T> mergeRows(last: List<ShownRow<T>>, now: List<Pair<String, T>>, animate: Boolean): List<ShownRow<T>> {
    val before = last.mapTo(HashSet()) { it.key }
    val out = now.mapTo(ArrayList()) { (k, v) -> ShownRow(k, v, entering = animate && k !in before) }
    if (!animate) return out
    var at = 0
    for (row in last) {
        val i = out.indexOfFirst { it.key == row.key }
        if (i >= 0) at = i + 1 else out.add(at++, row.copy(entering = false, leaving = true))
    }
    return out
}

/**
 * What a stack shows from one composition to the next. Nothing animates on the first value, or
 * when [update]'s `epoch` changes (another project's view, or a new connection's).
 */
class ShownRows<T> {
    private var rows: List<ShownRow<T>> = emptyList()
    private var epoch: Any? = null
    private var started = false
    private var dropped by mutableStateOf(0)

    /** Counts the updates that replaced everything at once: a row's animation state must not outlive one. */
    var generation = 0
        private set

    fun update(now: List<Pair<String, T>>, epoch: Any?, animate: Boolean): List<ShownRow<T>> {
        dropped // read: a row that has left is dropped from the composition
        val snap = !started || epoch != this.epoch
        if (snap) generation++
        started = true
        this.epoch = epoch
        rows = mergeRows(rows, now, animate && !snap)
        return rows
    }

    /** The exit of [key] has ended. */
    fun drop(key: String) {
        if (rows.none { it.key == key && it.leaving }) return
        rows = rows.filterNot { it.key == key }
        dropped++
    }
}
