// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.util.prefs.Preferences as JavaPrefs

/** Per-device memory: collapsed sidebar sections, text scale, mute. */
interface Preferences {
    fun bool(key: String): Boolean?
    fun setBool(key: String, value: Boolean)
    fun double(key: String): Double?
    fun setDouble(key: String, value: Double)
    fun string(key: String): String?
    fun setString(key: String, value: String)
}

class MemoryPreferences : Preferences {
    private val values = mutableMapOf<String, Any>()
    override fun bool(key: String) = values[key] as? Boolean
    override fun setBool(key: String, value: Boolean) { values[key] = value }
    override fun double(key: String) = values[key] as? Double
    override fun setDouble(key: String, value: Double) { values[key] = value }
    override fun string(key: String) = values[key] as? String
    override fun setString(key: String, value: String) { values[key] = value }
}

/** The user's own preferences store (the registry on Windows, plists on macOS, files on Linux). */
class SystemPreferences(node: String = "org/mason/monitor") : Preferences {
    private val p = JavaPrefs.userRoot().node(node)
    override fun bool(key: String) = p.get(key, null)?.toBooleanStrictOrNull()
    override fun setBool(key: String, value: Boolean) = p.put(key, value.toString())
    override fun double(key: String) = p.get(key, null)?.toDoubleOrNull()
    override fun setDouble(key: String, value: Double) = p.put(key, value.toString())
    override fun string(key: String): String? = p.get(key, null)
    override fun setString(key: String, value: String) = p.put(key, value)
}

/**
 * The preferences one window sees (task 3058). The primary window reads and writes the shared
 * store as before. A secondary window keeps what is its own (sidebar width and visibility, card
 * widths and sizes) in memory, starting from the shared values, so two windows never overwrite
 * each other's choices; text scale, mute, voice and the rest stay shared.
 */
class WindowPreferences(
    private val shared: Preferences,
    primary: Boolean,
    private val perWindow: (String) -> Boolean = { MonitorModel.isPerWindow(it) },
) : Preferences {
    private val own: MemoryPreferences? = if (primary) null else MemoryPreferences()
    private fun store(key: String): Preferences? = if (perWindow(key)) own else null
    override fun bool(key: String) = store(key)?.bool(key) ?: shared.bool(key)
    override fun setBool(key: String, value: Boolean) = (store(key) ?: shared).setBool(key, value)
    override fun double(key: String) = store(key)?.double(key) ?: shared.double(key)
    override fun setDouble(key: String, value: Double) = (store(key) ?: shared).setDouble(key, value)
    override fun string(key: String) = store(key)?.string(key) ?: shared.string(key)
    override fun setString(key: String, value: String) = (store(key) ?: shared).setString(key, value)
}
