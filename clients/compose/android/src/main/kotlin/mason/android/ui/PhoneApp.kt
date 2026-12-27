// SPDX-License-Identifier: GPL-3.0-or-later
package mason.android.ui

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.MutableTransitionState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import mason.android.PairingFlow
import mason.android.RemoteSession
import mason.android.RemoteState
import mason.android.ServiceSource
import mason.monitor.MonitorModel
import mason.monitor.Page
import mason.monitor.PhoneNav
import mason.monitor.PhoneScreen
import mason.monitor.ShownRows
import mason.monitor.bannerKey
import mason.monitor.distinctRows
import mason.monitor.ui.normalSpec

/** The app: the pairing screen until a daemon is paired, then the phone monitor. */
@Composable
fun PhoneApp(
    model: MonitorModel, session: RemoteSession, pairing: PairingFlow, nearby: ServiceSource,
    pendingPage: Page?, onPageShown: () -> Unit,
) {
    MaterialTheme(colorScheme = if (androidx.compose.foundation.isSystemInDarkTheme()) darkColorScheme() else lightColorScheme()) {
        Surface(Modifier.fillMaxSize()) {
            when (session.state) {
                RemoteState.Unpaired -> PairingScreen(pairing, nearby)
                RemoteState.Paired -> PhoneMonitor(model, session, pendingPage, onPageShown)
            }
        }
    }
}

/** The sidebar is the first screen; choosing a row pushes its page; Back pops. */
@Composable
fun PhoneMonitor(model: MonitorModel, session: RemoteSession, pendingPage: Page?, onPageShown: () -> Unit) {
    var shown by remember { mutableStateOf(PhoneShown(project = model.project)) }
    val nav = shown.nav
    val motion = LocalMotion.current
    val saved = rememberSaveableStateHolder()
    // The connection subscribes to the views of `model.page`, so the model follows the screen.
    fun show(n: PhoneNav, link: Boolean = false) {
        val next = shown.to(n, model.project, motion, link)
        phoneNavDropped(shown, next).forEach(saved::removeState)
        shown = next
        model.go(n.stack.lastOrNull() ?: Page.Home)
    }
    LaunchedEffect(pendingPage) {
        pendingPage?.let { show(PhoneNav().select(it), link = true); onPageShown() }
    }
    // Read from `shown`, not `nav`: a second Back may come before the screen is composed again.
    BackHandler(enabled = nav.stack.isNotEmpty()) { show(shown.nav.back()) }
    Column(Modifier.fillMaxSize().systemBarsPadding()) {
        TopBar(model, nav, shown.generation, onBack = { show(shown.nav.back()) }, onSettings = { show(shown.nav.select(Page.Settings)) })
        Banners(model)
        PhoneNavHost(shown, saved, Modifier.weight(1f)) { screen ->
            when (screen) {
                PhoneScreen.Sidebar -> SidebarScreen(model) { show(shown.nav.select(it)) }
                is PhoneScreen.Detail -> DetailScreen(model, screen.page, onOpen = { show(shown.nav.select(it)) }) {
                    PairedSettings(session.paired?.let(::PairedRecordView), session.reachedHost) { session.unpair() }
                }
            }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun TopBar(model: MonitorModel, nav: PhoneNav, generation: Int, onBack: () -> Unit, onSettings: () -> Unit) {
    TopAppBar(
        title = {
            val motion = LocalMotion.current
            key(generation) {
                Crossfade(if (nav.stack.isEmpty()) "MASON" else pageTitle(nav.stack.last()), animationSpec = motion.normalSpec(), label = "title") { Text(it) }
            }
        },
        navigationIcon = { if (nav.stack.isNotEmpty()) TextButton(onClick = onBack) { Text("‹ Back") } },
        actions = {
            if (model.attention > 0) Text("${model.attention} need you", color = MaterialTheme.colorScheme.error)
            TextButton(onClick = { model.toggleMute() }) { Text(if (model.muted) "Unmute" else "Mute") }
            if (nav.stack.isEmpty()) TextButton(onClick = onSettings) { Text("Daemon") }
        },
    )
}

/** A banner's text and the page it opens (empty: none). */
data class PhoneBanner(val text: String, val target: String)

/** The phone's banners now, each under a key that stays while the row is about the same thing. */
fun phoneBannerRows(model: MonitorModel): List<Pair<String, PhoneBanner>> = distinctRows(
    if (!model.connected) listOf("connection" to PhoneBanner(if (model.reconnecting) "Connection lost. Reconnecting…" else "Connecting…", ""))
    else model.header?.banners.orEmpty().filter { it.level != "info" }.map { bannerKey(it) to PhoneBanner(it.text, it.target) },
)

/** A row slides open as it arrives and shut as it goes; see [ShownRows] for when nothing animates. */
@Composable
private fun Banners(model: MonitorModel) {
    val motion = LocalMotion.current
    val holder = remember { ShownRows<PhoneBanner>() }
    Column {
        holder.update(phoneBannerRows(model), model.headerStamp, motion.normal > 0).forEach { row ->
            key(row.key) {
                val state = remember(holder.generation) { MutableTransitionState(!row.entering) }
                state.targetState = !row.leaving
                AnimatedVisibility(
                    state,
                    enter = expandVertically(motion.normalSpec()) + fadeIn(motion.normalSpec()),
                    exit = shrinkVertically(motion.normalSpec()) + fadeOut(motion.normalSpec()),
                ) { BannerRow(model, row.value) }
                if (row.leaving) LaunchedEffect(state.isIdle, state.currentState) {
                    if (state.isIdle && !state.currentState) holder.drop(row.key)
                }
            }
        }
    }
}

@Composable
private fun BannerRow(model: MonitorModel, banner: PhoneBanner) {
    val open = if (banner.target.isEmpty()) Modifier else Modifier.clickable { model.open(banner.target) }
    Surface(color = MaterialTheme.colorScheme.secondaryContainer, modifier = Modifier.fillMaxWidth().then(open)) {
        Text(banner.text, Modifier.padding(horizontal = 16.dp, vertical = 8.dp), style = MaterialTheme.typography.bodyMedium)
    }
}

fun pageTitle(p: Page): String = when (p) {
    Page.Home -> "Home"
    is Page.Task -> "Task #${p.id}"
    Page.Landing -> "Landing"
    Page.Landed -> "Landed"
    Page.Releases -> "Releases"
    is Page.Release -> "Release #${p.id}"
    Page.Downloads -> "Downloads"
    Page.Usage -> "LLM Providers"
    Page.Settings -> "Paired daemon"
    Page.Pipeline -> "Pipeline"
    Page.Health -> "Health"
    Page.Graph -> "Task graph"
    Page.Timeline -> "Timeline"
    Page.Projects -> "Projects"
    Page.Hosts -> "Hosts"
    is Page.Diagnosis -> "Diagnosis ${p.id}"
    is Page.Section -> mason.monitor.SectionPages.title(p.name)
}

/** What the settings page shows about the pairing. */
class PairedRecordView(val host: String, val role: String, val fingerprint: String) {
    constructor(d: mason.monitor.PairedDaemon) : this(d.host, d.role, d.fingerprint)
}
