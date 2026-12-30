// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.remember
import androidx.compose.ui.input.key.*
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.MenuBar
import androidx.compose.ui.window.Window
import androidx.compose.ui.window.application
import androidx.compose.ui.window.rememberWindowState
import androidx.compose.ui.graphics.painter.BitmapPainter
import androidx.compose.ui.graphics.toAwtImage
import mason.monitor.ui.Mascot
import mason.monitor.ui.MotionEnabled
import mason.monitor.ui.RootView

private val isMac = System.getProperty("os.name").lowercase().contains("mac")

/** One open window: its model, and its own connection to `masond` (each is one more subscriber). */
private class WindowHandle(val window: MonitorWindow) {
    var connection: MonitorConnection? = null
    var awt: java.awt.Window? = null
    fun stop() { connection?.stop(); connection = null }
}

/** The monitor. Run with `./gradlew :app:monitor` (optionally `--args="--data-dir D"`). File > New Window opens another, independent one. */
fun main(args: Array<String>) = application {
    val registry = remember {
        val beepOrSink = SystemSink()
        // Sounds and sentences come from the daemon's announcements, spoken by this sink when this
        // window is the one that speaks. The beep stays for a daemon that sends none.
        WindowRegistry(SystemPreferences(), voice = beepOrSink, chime = { java.awt.Toolkit.getDefaultToolkit().beep() }).also { r ->
            val pool = java.util.concurrent.Executors.newCachedThreadPool { run -> Thread(run, "monitor-bg").also { t -> t.isDaemon = true } }
            r.configure = { m ->
                m.copier = { text -> mason.monitor.ui.copyToClipboard(text) }
                m.launcher = { argv -> openTerminal(argv) }
                m.cliRunner = { argv -> runCli(argv) }
                m.background = pool
                m.ui = java.util.concurrent.Executor { run -> javax.swing.SwingUtilities.invokeLater(run) }
                m.onOpenUrl = { u -> runCatching { java.awt.Desktop.getDesktop().browse(java.net.URI(u)) } }
                // Progress bursts are applied once a frame (about 30 ms), on the UI thread.
                m.scheduleProgressFlush = { flush -> javax.swing.Timer(33) { flush() }.apply { isRepeats = false; start() } }
            }
            // Only the primary window installs a new monitor; every window would start one otherwise.
            r.roleChanged = { m, primary -> m.onInstall = if (primary) ({ path: String -> installMonitor(m, path) }) else null }
        }
    }
    val handles = remember { mutableStateListOf<WindowHandle>() }
    fun openWindow(opener: MonitorModel?) {
        handles += WindowHandle(registry.open(opener))
    }
    fun closeWindow(h: WindowHandle) {
        h.stop()
        registry.close(h.window)
        handles.remove(h)
        if (handles.isEmpty()) exitApplication()
    }
    remember { openWindow(null); 0 }
    remember {
        UiWatchdog({ job -> javax.swing.SwingUtilities.invokeLater(Runnable { job() }) })
            .also { it.start(); UiLateness.recent = it::recent; UiLateness.recentBackground = it::recentBackground }
        0
    }
    remember {
        UiLateness.appState = {
            val shown = handles.mapNotNull { it.awt }.filter { w ->
                w.isShowing && ((w as? java.awt.Frame)?.extendedState ?: 0) and java.awt.Frame.ICONIFIED == 0
            }
            when {
                shown.isEmpty() -> mason.monitor.AppVisibility.HIDDEN
                shown.any { it.isFocused } -> mason.monitor.AppVisibility.FRONTMOST
                else -> mason.monitor.AppVisibility.VISIBLE
            }
        }
        0
    }
    LaunchedEffect(Unit) {
        while (true) {
            kotlinx.coroutines.delay(1000)
            for (w in registry.windows) w.model.pulse()
        }
    }
    remember { setDockIcon(); 0 }
    val icon = remember { Mascot.appIcon()?.let { BitmapPainter(it) } }
    for (h in handles.toList()) key(h.window.id) {
        val model = h.window.model
        val state = rememberWindowState(width = 1360.dp, height = 860.dp)
        LaunchedEffect(h) {
            // The daemon may not be up yet: look for it until it is.
            while (true) {
                // daemon.json is read on an IO thread, not the UI's.
                val found = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { Discovery.info(args.toList()) }
                if (found != null) {
                    // A daemon found through its own daemon.json is on this machine, so a folder picker can name its paths.
                    if (found.pid != null) model.chooseDirectory = { chooseLocalDirectory() }
                    h.connection = MonitorConnection(model, { Discovery.info(args.toList()) }, ui = java.util.concurrent.Executor { javax.swing.SwingUtilities.invokeLater(it) }).also { it.start() }
                    break
                }
                kotlinx.coroutines.delay(1000)
            }
        }
        Window(
            onCloseRequest = { closeWindow(h) },
            title = "MASON",
            icon = icon,
            state = state,
            onPreviewKeyEvent = { e -> shortcut(model, e, onNewWindow = { openWindow(model) }) },
        ) {
            DisposableEffect(window) {
                h.awt = window
                val l = object : java.awt.event.WindowAdapter() {
                    override fun windowGainedFocus(e: java.awt.event.WindowEvent?) { registry.focus(h.window) }
                }
                window.addWindowFocusListener(l)
                if (window.isFocused) registry.focus(h.window)
                onDispose { window.removeWindowFocusListener(l); h.awt = null }
            }
            // The menus act on this window's model: each window has its own MenuBar.
            MenuBar {
                Menu("View") {
                    Item(
                        model.sidebarToggleTitle,
                        shortcut = if (isMac) KeyShortcut(Key.S, meta = true, ctrl = true) else KeyShortcut(Key.B, ctrl = true),
                        onClick = { WindowCommand.ToggleSidebar.perform(model) },
                    )
                }
                Menu("File") {
                    Item(
                        "New Window",
                        shortcut = KeyShortcut(Key.N, meta = isMac, ctrl = !isMac),
                        onClick = { openWindow(model) },
                    )
                    Item(
                        "Add Project…",
                        shortcut = KeyShortcut(Key.N, meta = isMac, ctrl = !isMac, shift = true),
                        enabled = WindowCommand.AddProject.isEnabled(model),
                        onClick = { WindowCommand.AddProject.perform(model) },
                    )
                    Item(
                        NewProjectWords.menuItem,
                        enabled = model.canStartNewProject,
                        onClick = { model.openNewProjectWindow() },
                    )
                }
            }
            MotionEnabled { RootView(model) }
        }
        // The New Project wizard is a window of its own; closing it keeps the session open.
        if (model.newProjectWindow) {
            Window(
                onCloseRequest = { model.closeNewProjectWindow() },
                title = NewProjectWords.title,
                state = rememberWindowState(width = 1180.dp, height = 780.dp),
            ) {
                androidx.compose.runtime.CompositionLocalProvider(
                    mason.monitor.ui.LocalTheme provides mason.monitor.ui.Theme(androidx.compose.foundation.isSystemInDarkTheme(), model.textScale),
                ) { MotionEnabled { mason.monitor.ui.NewProjectWindow(model) } }
            }
        }
    }
}

/** A directory picker (JFileChooser); null when cancelled. Runs on the UI thread, from a click. */
internal fun chooseLocalDirectory(): String? {
    val c = javax.swing.JFileChooser().apply {
        fileSelectionMode = javax.swing.JFileChooser.DIRECTORIES_ONLY
        dialogTitle = "Choose a git repository"
    }
    return if (c.showOpenDialog(null) == javax.swing.JFileChooser.APPROVE_OPTION) c.selectedFile.absolutePath else null
}

/** Put the MASON icon in the macOS Dock and app switcher; a no-op where the platform has none. */
internal fun setDockIcon() {
    runCatching {
        val icon = Mascot.dockIcon() ?: return
        if (!java.awt.Taskbar.isTaskbarSupported()) return
        val bar = java.awt.Taskbar.getTaskbar()
        if (bar.isSupported(java.awt.Taskbar.Feature.ICON_IMAGE)) bar.iconImage = icon.toAwtImage()
    }
}

/** The command a key stands for (with the platform's modifier held); null for any other key. */
internal fun commandFor(key: Key, shift: Boolean): WindowCommand? = when (key) {
    Key.LeftBracket -> WindowCommand.Back
    Key.RightBracket -> WindowCommand.Forward
    Key.Equals, Key.Plus, Key.NumPadAdd -> WindowCommand.ZoomIn
    Key.Minus, Key.NumPadSubtract -> WindowCommand.ZoomOut
    Key.Zero, Key.NumPad0 -> WindowCommand.ZoomReset
    Key.H -> if (shift) WindowCommand.Home else null
    else -> null
}

/**
 * The same shortcuts as the SwiftUI client: back and forward (⌘[ ⌘], Ctrl on other
 * systems), text scale (+ − 0) and home (shift+h), and new window (N). Each window's own
 * handler calls this with its own [model], so a key acts on the window it was pressed in.
 */
internal fun shortcut(model: MonitorModel, e: KeyEvent, onNewWindow: () -> Unit = {}): Boolean {
    if (e.type != KeyEventType.KeyDown) return false
    val mod = if (isMac) e.isMetaPressed else e.isCtrlPressed
    if (!mod) return false
    if (e.key == Key.N && !e.isShiftPressed) { onNewWindow(); return true }
    val c = commandFor(e.key, e.isShiftPressed) ?: return false
    c.perform(model)
    return true
}

/** The daemon has built a new monitor at [path]: start it and close this one. */
fun installMonitor(model: MonitorModel, path: String) {
    model.background.execute {
        val started = runCatching {
            ProcessBuilder(path).redirectErrorStream(true).redirectOutput(ProcessBuilder.Redirect.DISCARD).start()
        }.isSuccess
        model.ui.execute {
            if (started) kotlin.system.exitProcess(0) else model.monitorUpdateFailed("The new monitor would not start; this one keeps running.")
        }
    }
}

/**
 * Run `argv` to its end; blocking. The CLI starts `claude`, so the usual install directories are
 * added to the PATH an app started from the desktop may lack. A run that hangs is ended after a
 * minute, so the button still says what happened.
 */
internal fun runCli(argv: List<String>): CliResult = runCatching {
    val out = java.io.File.createTempFile("mason-cli-", ".out")
    val err = java.io.File.createTempFile("mason-cli-", ".err")
    try {
        val builder = ProcessBuilder(argv).redirectOutput(out).redirectError(err)
        val home = System.getProperty("user.home")
        val extra = listOf("$home/.local/bin", "$home/.claude/local", "/opt/homebrew/bin", "/usr/local/bin")
        builder.environment().merge("PATH", extra.joinToString(java.io.File.pathSeparator)) { a, b -> a + java.io.File.pathSeparator + b }
        val p = builder.start()
        p.outputStream.close()
        if (!p.waitFor(60, java.util.concurrent.TimeUnit.SECONDS)) {
            p.destroyForcibly()
            CliResult(-1, stderr = "mason did not answer within a minute")
        } else {
            CliResult(p.exitValue(), out.readText(), err.readText())
        }
    } finally {
        out.delete()
        err.delete()
    }
}.getOrElse { CliResult(-1, stderr = it.message ?: "mason did not start") }

/**
 * A terminal running `argv`, from a temporary script: macOS `open -a Terminal`, else `$TERMINAL`
 * or `x-terminal-emulator`. False when none could be started; the caller copies the command then.
 */
internal fun openTerminal(argv: List<String>): Boolean = runCatching {
    val line = argv.joinToString(" ") { OpenSession.quote(it) }
    val mac = System.getProperty("os.name").orEmpty().startsWith("Mac")
    val script = java.io.File.createTempFile("mason-open-", if (mac) ".command" else ".sh")
    script.writeText("#!/bin/bash\nrm -f \"$0\"\n$line\n")
    script.setExecutable(true)
    val cmd = if (mac) {
        listOf("open", "-a", "Terminal", script.path)
    } else {
        val t = System.getenv("TERMINAL")?.takeIf { it.isNotBlank() } ?: "x-terminal-emulator"
        listOf(t, "-e", script.path)
    }
    val p = ProcessBuilder(cmd).redirectErrorStream(true).start()
    // `open` returns at once; a terminal emulator stays up, so only a quick failure counts.
    if (p.waitFor(2, java.util.concurrent.TimeUnit.SECONDS)) p.exitValue() == 0 else true
}.getOrDefault(false)
