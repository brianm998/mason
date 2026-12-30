// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

/** One desktop window: its own model (page, history, project filter, sidebar, subscription). */
class MonitorWindow(val id: Int, val model: MonitorModel)

/**
 * The open windows of the desktop monitor (task 3058). The factory builds each window's model on
 * per-window preferences, and decides which window speaks: the oldest open one, the primary.
 * A secondary window gets a silent sink, no attention sound and no claim to speak, so nothing is
 * said or shown twice. When the primary closes, the oldest remaining window takes over.
 */
class WindowRegistry(
    val shared: Preferences = MemoryPreferences(),
    /** What the primary speaks with, and its attention sound. */
    var voice: SpeechSink = SilentSink(),
    var chime: (() -> Unit)? = null,
) {
    /** Hooks for every window (copier, launcher, URL opener, background pool, ...), called once per new model. */
    var configure: ((MonitorModel) -> Unit)? = null
    /** Called when a window becomes or stops being the primary (e.g. the update installer). */
    var roleChanged: ((MonitorModel, Boolean) -> Unit)? = null

    private val open = mutableListOf<MonitorWindow>()
    private val focusOrder = mutableListOf<Int>()
    private var nextId = 1
    private var lastPrimary: MonitorWindow? = null

    /** Open windows, oldest first. */
    val windows: List<MonitorWindow> get() = open.toList()
    val primary: MonitorWindow? get() = open.firstOrNull()
    fun isPrimary(w: MonitorWindow) = open.firstOrNull() === w

    /** The window that had the focus last; the oldest one when none was ever focused. */
    val lastFocused: MonitorWindow?
        get() = focusOrder.asReversed().firstNotNullOfOrNull { id -> open.firstOrNull { it.id == id } } ?: open.firstOrNull()

    /** A new window. It opens on [opener]'s page and project filter, then goes its own way. */
    fun open(opener: MonitorModel? = null): MonitorWindow {
        val model = MonitorModel(WindowPreferences(shared, primary = open.isEmpty()))
        configure?.invoke(model)
        model.sessionTargetChanged = { open.forEach { it.model.reloadSessionTarget() } }
        val w = MonitorWindow(nextId++, model)
        open += w
        if (opener != null) model.adoptPlace(opener)
        applyRoles()
        return w
    }

    /** The window is gone; the next oldest becomes primary when it was. */
    fun close(w: MonitorWindow) {
        if (!open.remove(w)) return
        focusOrder.remove(w.id)
        applyRoles()
    }

    fun focus(w: MonitorWindow) {
        focusOrder.remove(w.id)
        focusOrder += w.id
    }

    private fun applyRoles() {
        val now = open.firstOrNull()
        for (w in open) {
            val isPrimary = w === now
            val m = w.model
            m.announcer.sink = if (isPrimary) voice else SilentSink()
            m.onAttention = if (isPrimary) chime else null
            m.claimsToSpeak = isPrimary
            if (isPrimary && lastPrimary !== w) {
                // Mute is the user's and app-wide: a window that takes over starts from the stored choice.
                shared.bool(MonitorModel.KEY_MUTE)?.let { if (m.muted != it) m.adoptMute(it) }
            }
        }
        val old = lastPrimary
        if (old != null && old !== now) roleChanged?.invoke(old.model, false)
        if (now != null && lastPrimary !== now) roleChanged?.invoke(now.model, true)
        lastPrimary = now
    }
}

/** A menu command (View, Go, Add Project). It acts on the focused window's model; with none it does nothing and is disabled. */
enum class WindowCommand {
    Back, Forward, Home, ToggleSidebar, ZoomIn, ZoomOut, ZoomReset, AddProject;

    fun isEnabled(model: MonitorModel?): Boolean = when {
        model == null -> false
        this == Back -> model.canGoBack
        this == Forward -> model.canGoForward
        this == AddProject -> model.canAct
        else -> true
    }

    fun perform(model: MonitorModel?) {
        if (model == null) return
        when (this) {
            Back -> model.goBack()
            Forward -> model.goForward()
            Home -> model.goHome()
            ToggleSidebar -> model.toggleSidebar()
            ZoomIn -> model.zoomIn()
            ZoomOut -> model.zoomOut()
            ZoomReset -> model.zoomReset()
            AddProject -> model.openAddProject()
        }
    }
}
