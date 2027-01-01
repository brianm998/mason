// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.TooltipArea
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.layout.SubcomposeLayout
import androidx.compose.ui.layout.ContentScale
import mason.monitor.NewProjectWords
import mason.monitor.ProjectCardContent
import mason.monitor.ReviewPopup
import mason.monitor.SessionOrigin
import mason.monitor.copyBrief
import mason.monitor.openSession
import mason.monitor.canStartNewProject
import mason.monitor.openNewProjectWindow
import mason.monitor.busiestState
import mason.monitor.topBarMascot
import mason.monitor.topBarMascotTooltip
import mason.monitor.topBarMascotClicked
import mason.monitor.MonitorModel
import mason.monitor.NewTaskFiling
import mason.monitor.Page
import mason.monitor.TopBarShortcut
import mason.monitor.SpeechSettings
import mason.monitor.ProviderTone
import mason.monitor.TopBarProvider
import mason.monitor.intakeCount
import mason.monitor.NoticeAction
import mason.monitor.NoticeText
import mason.monitor.SpokenRow
import kotlinx.coroutines.delay
import androidx.compose.ui.text.style.TextOverflow

/**
 * The top bar, on every page: home over back and forward; the attention indicator (only
 * while something needs a look) over the project filter; "LLM providers:" over one card per account; one
 * count tile per state; a 2x2 grid of add task, improve, mute, voice.
 */
@Composable
fun TopBar(model: MonitorModel) {
    val theme = LocalTheme.current
    var adding by remember { mutableStateOf(false) }
    var voices by remember { mutableStateOf(false) }
    var improving by remember { mutableStateOf(false) }
    val side = topBarMascotSide(theme.illustration, theme.tileHeight * 2 + theme.spacingSmall)
    // Width is freed in a defined order: the mascot shrinks toward its minimum, then the count
    // tiles wrap into two rows, and only then the account labels and the info summary truncate.
    // Each form is measured at its natural width; the first that fits the window is used.
    SubcomposeLayout(Modifier.fillMaxWidth().background(theme.surface)) { constraints ->
        val natural = Constraints(maxHeight = constraints.maxHeight)
        val low = TOP_BAR_MASCOT_MIN.roundToPx()
        val high = maxOf(side.roundToPx(), low)
        val forms = listOf(false to false, true to false)
        var chosen: List<androidx.compose.ui.layout.Placeable>? = null
        for ((i, form) in forms.withIndex()) {
            val probe = subcompose("probe$i") {
                // Only measured, never shown: keep it out of the semantics so each control exists once.
                Box(Modifier.clearAndSetSemantics {}) { TopBarRow(model, form.first, form.second, TOP_BAR_MASCOT_MIN, { adding = true }, { improving = true }, { voices = true }) }
            }
                .map { it.measure(natural) }
            val w = probe.maxOfOrNull { it.width } ?: 0
            if (w <= constraints.maxWidth) {
                val mascot = (low + (constraints.maxWidth - w)).coerceIn(low, high)
                val dp = mascot.toDp()
                chosen = subcompose("form$i") { TopBarRow(model, form.first, form.second, dp, { adding = true }, { improving = true }, { voices = true }) }
                    .map { it.measure(Constraints(maxWidth = constraints.maxWidth, maxHeight = constraints.maxHeight)) }
                break
            }
        }
        val placed = chosen ?: subcompose("last") { TopBarRow(model, true, true, TOP_BAR_MASCOT_MIN, { adding = true }, { improving = true }, { voices = true }) }
            .map { it.measure(Constraints(maxWidth = constraints.maxWidth, maxHeight = constraints.maxHeight)) }
        val h = placed.maxOfOrNull { it.height } ?: 0
        layout(constraints.maxWidth, h) { placed.forEach { it.placeRelative(0, 0) } }
    }
    if (voices) SpeechSettingsDialog(model) { voices = false }
    if (adding) AddTaskDialog(model) { adding = false }
    if (improving) ImprovePopup(model) { improving = false }
}

/** The bar's row in one form: tiles in one row or two, the mascot at [mascot], text truncating only when [squeeze]. */
@Composable
private fun TopBarRow(
    model: MonitorModel, twoRows: Boolean, squeeze: Boolean, mascot: Dp,
    onAdd: () -> Unit, onImprove: () -> Unit, onVoice: () -> Unit,
) {
    val theme = LocalTheme.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(theme.spacing),
        modifier = Modifier.padding(theme.spacing),
    ) {
        TopBarMascot(model, mascot)
        // Home on top with the page shortcuts after it; back and forward in a row under it.
        Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically) {
                NavButton("⌂ Home", "nav:home", true) { model.goHome() }
                TopBarShortcut.all.forEach { PageShortcutButton(model, it) }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                NavButton("←", "nav:back", model.canGoBack) { model.goBack() }
                NavButton("→", "nav:forward", model.canGoForward) { model.goForward() }
            }
        }

        // The indicator (only while something needs a look) over the project filter; the
        // filter stands alone, centred, when nothing does.
        Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall, Alignment.CenterVertically)) {
            if (model.attention > 0) {
                // Clicking it opens the first task that needs the owner.
                Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.clickable { model.openFirstNeedingYou() }.testTag("attention")) {
                    StateIcon("needs_attention")
                    Spacer(Modifier.width(theme.spacingSmall))
                    Text(
                        "${model.attention} need${if (model.attention == 1) "s" else ""} you",
                        style = theme.body(FontWeight.SemiBold, theme.attention), maxLines = 1, softWrap = false,
                    )
                }
            }
            InfoStatus(model)
            ProjectFilter(model)
            // Desktop monitors only; the Android app draws its own bar and never this one.
            if (model.canAct && model.addProjectAvailable) {
                NavButton(NewProjectWords.addExistingButton, "add-project", true) { model.openAddProject() }
                NavButton(NewProjectWords.newProjectButton, "new-project", model.canStartNewProject) { model.openNewProjectWindow() }
            }
        }

        TopBarProviders(
            TopBarProvider.cards(model.usage?.providers.orEmpty()), squeeze,
            if (squeeze) Modifier.weight(1f, fill = true) else Modifier,
        ) { model.go(Page.Usage) }
        if (squeeze) Spacer(Modifier.width(0.dp)) else Spacer(Modifier.width(theme.spacing))

        // Tiles keep their size: they wrap into two rows, in reading order, before any text truncates.
        val tiles = buildList<@Composable () -> Unit> {
            model.header?.counts?.forEach { c -> add { CountTile(model, c) } }
            model.header?.pending_issues?.size?.takeIf { it > 0 }?.let { n -> add { PendingTile(n) } }
            model.intakeCount.takeIf { it > 0 }?.let { n -> add { IntakeTile(n) { model.go(Page.Section("intake")) } } }
        }
        if (twoRows && tiles.size > 1) {
            val first = (tiles.size + 1) / 2
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) { tiles.take(first).forEach { it() } }
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) { tiles.drop(first).forEach { it() } }
            }
        } else {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) { tiles.forEach { it() } }
        }

        // A 2x2 grid: add task and improve on top, mute and voice under. With no self project
        // the wand's cell stays empty so the others keep their places.
        Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                NavButton("+", "add-task", true) { onAdd() }
                if (model.selfProject.isNotEmpty()) NavButton("✨", "improve-pipeline", true) { onImprove() }
                else Box(Modifier.alpha(0f).clearAndSetSemantics {}) { NavButton("✨", "improve-pipeline-empty", false) {} }
            }
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                NavButton(if (model.muted) "🔇" else "🔊", "mute", true) { model.toggleMute() }
                NavButton("〰", "voice-settings", true) { onVoice() }
            }
        }
    }
}

/** The smallest the mascot is ever drawn. */
val TOP_BAR_MASCOT_MIN: Dp = 48.dp

/** The illustration size, or the bar's height if that is less (the maximum; the minimum is 48 dp). */
fun topBarMascotSide(illustration: Dp, bar: Dp): Dp = minOf(illustration, bar)

/** A card tone's colour: the theme's ok, slow, attention and muted colours. */
fun providerToneColor(theme: Theme, tone: ProviderTone): Color = when (tone) {
    ProviderTone.GREEN -> theme.ok
    ProviderTone.YELLOW -> theme.slow
    ProviderTone.RED -> theme.attention
    ProviderTone.GREY -> theme.muted
}

/**
 * "LLM providers:" over one small card per account (task 2189): its label and the symbol for its
 * level, coloured by whether it can take work; hover gives the daemon's sentence. A click on the
 * label or any card opens the LLM Providers page.
 */
@Composable
fun TopBarProviders(cards: List<TopBarProvider>, squeeze: Boolean, modifier: Modifier = Modifier, onOpen: () -> Unit) {
    val theme = LocalTheme.current
    val overflow = if (squeeze) TextOverflow.Ellipsis else TextOverflow.Clip
    Column(modifier, verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(
            "LLM providers:", style = theme.small(), maxLines = 1, softWrap = false, overflow = overflow,
            modifier = Modifier.clickable { onOpen() }.testTag("topbar-providers"),
        )
        cards.forEach { c -> TopBarProviderCard(c, overflow, onOpen) }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun TopBarProviderCard(c: TopBarProvider, overflow: TextOverflow, onOpen: () -> Unit) {
    val theme = LocalTheme.current
    val color = providerToneColor(theme, c.level.tone)
    val shape = RoundedCornerShape(theme.radius)
    TooltipArea(tooltip = {
        Text(c.text, style = theme.small(color = theme.text), modifier = Modifier.background(theme.surface).padding(theme.spacing))
    }) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall),
            modifier = Modifier
                .background(color.copy(alpha = 0.18f), shape)
                .border(BorderStroke(1.dp, color), shape)
                .clickable { onOpen() }
                .testTag(c.tag)
                .clearAndSetSemantics {
                    contentDescription = c.description
                    onClick { onOpen(); true }
                }
                .padding(horizontal = theme.spacingSmall, vertical = 1.dp),
        ) {
            Text(c.level.glyph, style = theme.small(FontWeight.SemiBold, color = color), maxLines = 1, softWrap = false)
            Text(c.label, style = theme.small(color = theme.text), maxLines = 1, softWrap = false, overflow = overflow)
        }
    }
}

/** The picture for the state holding the most tasks; click reveals its sidebar section. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun TopBarMascot(model: MonitorModel, side: Dp) {
    val theme = LocalTheme.current
    val choice = model.topBarMascot ?: return
    val bmp = remember(choice.id) { Mascot.illustration(choice.id) } ?: return
    val tip = model.topBarMascotTooltip
    TooltipArea(tooltip = {
        Text(tip, style = theme.small(color = theme.text), modifier = Modifier.background(theme.surface).padding(theme.spacing))
    }) {
        Image(
            bmp, contentDescription = null, contentScale = ContentScale.Fit,
            modifier = Modifier.size(side).clickable { model.topBarMascotClicked() }
                .testTag("topbar-mascot:${choice.id}").semantics { contentDescription = tip },
        )
    }
}

@Composable
private fun NavButton(text: String, tag: String, enabled: Boolean, onClick: () -> Unit) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    Text(
        text,
        style = theme.body(color = if (enabled) theme.text else theme.muted.copy(alpha = 0.5f)),
        modifier = Modifier
            .background(theme.background, shape)
            .border(1.dp, theme.border, shape)
            .clickable(enabled = enabled, onClick = onClick)
            .padding(horizontal = theme.spacing, vertical = theme.spacingSmall)
            .testTag(tag),
        maxLines = 1,
        softWrap = false,
    )
}

@Composable
private fun ProjectFilter(model: MonitorModel) {
    val theme = LocalTheme.current
    var open by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(theme.radius)
    Box {
        Text(
            (model.project.ifEmpty { "All projects" }) + "  ▾",
            style = theme.body(),
            modifier = Modifier.background(theme.background, shape).border(1.dp, theme.border, shape)
                .clickable { open = true }.padding(horizontal = theme.spacing, vertical = theme.spacingSmall)
                .testTag("project-filter"),
            maxLines = 1, softWrap = false,
        )
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            DropdownMenuItem(text = { Text("All projects") }, onClick = { model.project = ""; open = false })
            model.header?.projects?.forEach { p ->
                DropdownMenuItem(text = { Text(p) }, onClick = { model.project = p; open = false })
            }
        }
    }
}

@Composable
private fun updateRow(
    model: MonitorModel, text: String, button: String?, id: String, theme: Theme, icon: String? = null,
    detail: String = "", daemonUpdate: Boolean = false, buttonEnabled: Boolean = true, spoken: Boolean = false,
    advice: Pair<String, String> = "" to "", note: String = "", copyBrief: Boolean = false, action: () -> Unit,
) {
    val one = NoticeText.oneLine(text, detail)
    Row(
        modifier = Modifier.fillMaxWidth().background(theme.slow.copy(alpha = 0.18f))
            .padding(horizontal = theme.spacingLarge, vertical = theme.spacing).testTag("$id-banner"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (spoken) SpokenMarker(theme)
        BannerImage(icon, theme)
        Text(one.text, style = theme.body(FontWeight.Medium), maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f).semantics { contentDescription = if (one.detail.isEmpty()) one.text else "${one.text}. ${one.detail}" })
        if (id == "daemon-update") AdviceBadge(model, theme, advice.first, advice.second)
        if (button != null) Button(onClick = action, enabled = buttonEnabled, modifier = Modifier.testTag(id)) { Text(button) }
        DetailsButton(model, one, id, button, daemonUpdate, action)
        if (note.isNotEmpty()) Text(note, style = theme.small(color = theme.muted), modifier = Modifier.padding(horizontal = 4.dp).testTag("handoff-notice"))
        if (copyBrief) TextButton(onClick = { model.copyBrief() }, modifier = Modifier.testTag("handoff-copy-brief")) { Text("Copy brief") }
    }
}

/** How much the pending masond update matters: a badge in words and colour, and a circled "i" that opens the daemon's full reason. */
@Composable
private fun AdviceBadge(model: MonitorModel, theme: Theme, words: String, advice: String) {
    if (words.isEmpty()) return
    val colour = when (advice) {
        "none" -> theme.ok
        "wait" -> theme.muted
        "soon" -> theme.slow
        else -> theme.attention
    }
    var open by remember { mutableStateOf(false) }
    Text(
        words, style = theme.body(FontWeight.Medium), color = colour,
        modifier = Modifier.padding(horizontal = 4.dp).border(BorderStroke(1.dp, colour), RoundedCornerShape(8.dp))
            .padding(horizontal = 8.dp, vertical = 2.dp).testTag("daemon-update-advice"),
    )
    IconButton(
        onClick = { open = true },
        modifier = Modifier.testTag("daemon-update-why").semantics { contentDescription = "Why this update matters" },
    ) { Text("\u24D8") }
    if (open) {
        AlertDialog(
            onDismissRequest = { open = false },
            modifier = Modifier.testTag("daemon-update-why-dialog"),
            title = { Text(words) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(model.daemonAdviceHeadline)
                    Text(model.daemonAdviceWhy, modifier = Modifier.testTag("daemon-update-why-text"))
                }
            },
            confirmButton = { TextButton(onClick = { open = false }, modifier = Modifier.testTag("daemon-update-why-close")) { Text("Close") } },
        )
    }
}

/** The label of the action that opens a task the notification names. */
private fun openTaskLabel(n: Long) = "Open task #$n"

/** The "?" button of a row with more to say, and the dialog it opens: summary, detail and the row's actions. */
@Composable
private fun DetailsButton(
    model: MonitorModel, one: NoticeText.Lines, id: String, button: String?, daemonUpdate: Boolean = false,
    action: (() -> Unit)? = null, extra: @Composable () -> Unit = {},
) {
    if (!one.hasDetails) return
    var open by remember { mutableStateOf(false) }
    IconButton(onClick = { open = true }, modifier = Modifier.testTag("details:$id").semantics { contentDescription = "Details" }) { Text("?") }
    if (open) {
        val close = { open = false }
        AlertDialog(
            onDismissRequest = close,
            modifier = Modifier.testTag("notification-detail:$id"),
            title = { Text(one.text, modifier = Modifier.testTag("notification-detail-summary")) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text(one.detail, modifier = Modifier.testTag("notification-detail-text"))
                    if (daemonUpdate && model.daemonUpdateConfirm.isNotEmpty()) Text(model.daemonUpdateConfirm)
                    if (button != null && action != null) {
                        Button(onClick = { close(); action() }, modifier = Modifier.testTag("notification-detail-action")) { Text(button) }
                    }
                    extra()
                    NoticeText.taskNumbers(one.text, one.detail).forEach { n ->
                        Button(onClick = { close(); model.open("mason://task/$n") }, modifier = Modifier.testTag("open-task:$n")) { Text(openTaskLabel(n)) }
                    }
                }
            },
            confirmButton = { TextButton(onClick = close, modifier = Modifier.testTag("notification-detail-close")) { Text("Close") } },
        )
    }
}

@Composable
fun BannersView(model: MonitorModel) {
    val theme = LocalTheme.current
    BannerStack(bannerRows(model, theme), model.headerStamp)
    model.pairSheetRole?.let { role ->
        // Allow on a pairing request opens the same dialog as Settings > Devices > "Pair a
        // device…"; the code and QR show only here.
        PairDialog(model, startsAsViewer = role == "viewer", onClose = { model.closePairSheet() })
    }
    if (model.confirmingDaemonUpdate) {
        AlertDialog(
            onDismissRequest = { model.cancelDaemonUpdate() },
            title = { Text("Update masond now?") },
            text = { Text(model.daemonUpdateConfirm, modifier = Modifier.testTag("daemon-update-confirm-text")) },
            confirmButton = { Button(onClick = { model.confirmDaemonUpdate() }, modifier = Modifier.testTag("daemon-update-confirm")) { Text("Update now") } },
            dismissButton = { Button(onClick = { model.cancelDaemonUpdate() }, modifier = Modifier.testTag("daemon-update-keep")) { Text("Keep waiting") } },
        )
    }
    if (model.sshKeyProject != null) SshKeyDialog(model)
    // The steps chat of the Instructions dialog is drawn inside it, not as a dialog of its own.
    // The New Project window draws its own session's chat.
    if (model.ownerSessionDialog != null && model.instructions == null && model.newProject?.session != model.ownerSessionDialog) OwnerSessionDialog(model)
    if (model.sessionHistoryOpen) SessionHistoryDialog(model)
}

/**
 * The rows to show now, each under a key that stays while the row is about the same thing. Not a
 * composable: each row's content keeps the values it was built with (see [BannerContent]).
 */
private fun bannerRows(model: MonitorModel, theme: Theme): List<Pair<String, BannerContent>> {
    val rows = mutableListOf<Pair<String, BannerContent>>()
    fun row(key: String, draw: @Composable () -> Unit) { rows += key to BannerContent(draw) }
    fun plain(key: String, text: String, tag: String, icon: String?) = row(key) { banner(model, text, tag, theme, icon) }

    if (model.announcer.daemonDown) {
        plain("daemon-down", model.restarting?.let { "Daemon down: masond ${it.afterWhat}." } ?: "Daemon down: MASON has lost its daemon. Check that masond is running.", "daemon-down", "daemon_down")
    }
    if (model.refusedStatus != null) plain("monitor-refused", mason.monitor.MonitorModel.REFUSED_TEXT, "monitor-refused", "connection_lost")
    else if (!model.connected) {
        val countdown = model.restartBannerText(model.clockMs)
        plain("connection", countdown ?: if (model.reconnecting) "Daemon restarting, reconnecting…" else "Connection lost. Reconnecting…", "connection", if (countdown != null) "update" else "connection_lost")
    }
    model.readOnlyReason?.let { plain("read-only", "Read-only: $it", "read-only", "read_only") }
    if (model.daemonUpdateText.isNotEmpty() && !model.daemonUpdateIsInfo) {
        val text = model.daemonUpdateText
        val button = if (model.canUpdateDaemon) (if (model.downloadUrl.isEmpty()) model.daemonUpdateButton else "Download") else null
        val asks = model.canUpdateDaemon && model.downloadUrl.isEmpty()
        val advice = model.daemonAdviceBadge to model.daemonAdvice
        row("daemon-update") {
            updateRow(model, text, button, "daemon-update", theme, daemonUpdate = asks, advice = advice) { if (model.downloadUrl.isEmpty()) model.pressUpdateDaemon() else model.openDownloadPage() }
        }
    }
    val monitorText = model.updating
        ?: model.updateError
        ?: if (model.updateAvailable) "A newer monitor is available (${model.latestMonitor.take(8)})." else null
    if (monitorText != null) {
        val button = if (model.updateAvailable && model.updating == null) "Update monitor" else null
        row("monitor-update") { updateRow(model, monitorText, button, "monitor-update", theme, "update") { model.updateMonitor() } }
    }
    val banners = model.header?.banners.orEmpty()
    banners.forEachIndexed { i, b ->
        // Info is progress or already being handled: the top bar's status line, not a row.
        if (b.level == "info") return@forEachIndexed
        val key = mason.monitor.bannerKey(b)
        val icon = BannerIcons.forDaemonKind(b.kind)
        if (b.kind == "push_auth") {
            // A refused push holds landing; the owner picks the key that fixes it.
            val project = MonitorModel.pushAuthProject(b)
            val button = if (model.canAct) "Choose SSH key…" else null
            row(key) { updateRow(model, b.text, button, "push-auth:$project", theme, icon, detail = b.detail) { model.chooseSshKey(project) } }
        } else if (b.kind == "git_credentials") {
            // An https remote has no key to choose; a GitHub one can switch to SSH (owner only).
            val project = MonitorModel.pushAuthProject(b)
            val button = model.gitCredentialsButton(b)
            row(key) { updateRow(model, b.text, button, "git-credentials:$project", theme, icon, detail = b.detail) { model.useSshInstead(project) } }
        } else if (b.kind == "health") {
            // The pipeline's health session needs the owner: the button opens its dialog.
            row(key) {
                val said = model.handoffNotice?.takeIf { it.session == b.session && it.origin == SessionOrigin.Banner }
                updateRow(model, b.text, "Open session", "health-session:${b.session}", theme, icon, detail = b.detail,
                    note = said?.text.orEmpty(), copyBrief = said?.briefFile != null) {
                    model.openSession(b.session, SessionOrigin.Banner, kind = "health")
                }
            }
        } else if (b.kind == mason.monitor.PairRequest.KIND) {
            // A phone asks to pair: Owner, Viewer or Deny, on owner monitors.
            if (mason.monitor.PairRequest.id(b.target) != null && model.canAct) row(key) { PairRequestRow(model, b) }
        } else if (b.kind == "paused") {
            // The whole pause group is drawn once, where the first pause is.
            if (i == banners.indexOfFirst { it.kind == "paused" }) {
                model.pauseRows().forEach { p ->
                    val rowKey = p.expanded?.let { "pause:" + mason.monitor.bannerKey(banners[it]) } ?: "pauses-collapsed"
                    row(rowKey) { PauseRowView(model, theme, banners, p) }
                }
            }
        } else if (NoticeAction.path(b.action) != null) {
            // An extension notice (s1789): the button runs its action; owner only.
            val button = NoticeAction.button(b, model.canAct)
            val working = model.noticeWorking
            val label = if (working) "Working…" else button?.title
            row(key) {
                updateRow(model, b.text, label, b.action, theme, icon, detail = b.detail, buttonEnabled = !working) {
                    model.actOnNotice(b.action)
                }
                model.noticeResult?.let { r ->
                    Text(r, style = theme.small(), modifier = Modifier.padding(horizontal = theme.spacingLarge).testTag("notice-result"))
                    LaunchedEffect(r) { delay(6000); if (model.noticeResult == r) model.noticeResult = null }
                }
            }
        } else if (b.target.isNotEmpty()) {
            // "Open it to look" (#1259): the button follows the banner's own address.
            val spoken = model.bannerSpoken(b)
            row(key) { updateRow(model, b.text, "Open", "banner:$i", theme, icon, detail = b.detail, spoken = spoken) { model.open(b.target) } }
        } else {
            row(key) { banner(model, b.text, "banner:$i", theme, icon, detail = b.detail) }
        }
    }
    model.spokenNotificationRows().forEach { r -> row(r.key) { SpokenRowView(model, r, theme) } }
    model.header?.pending_issues.orEmpty().forEach { p ->
        row("pending:${p.project}:${p.number}") {
            val uri = androidx.compose.ui.platform.LocalUriHandler.current
            Row(
                horizontalArrangement = Arrangement.spacedBy(theme.spacing),
                modifier = Modifier.fillMaxWidth().background(theme.slow.copy(alpha = 0.12f))
                    .padding(horizontal = theme.spacingLarge, vertical = theme.spacingSmall).testTag("pending:${p.project}:${p.number}"),
            ) {
                if (p.url.isNotEmpty()) Link("#${p.number}", theme.small()) { runCatching { uri.openUri(p.url) } }
                else Text("#${p.number}", style = theme.small(color = theme.text))
                Text(p.title, style = theme.small(), maxLines = 1)
                Text(p.reason, style = theme.small(color = theme.muted))
            }
        }
    }
    return mason.monitor.distinctRows(rows)
}

/** How many open issues the tracker has not imported; the list is below the top bar. */
@Composable
private fun PendingTile(count: Int) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
        modifier = Modifier
            .height(theme.tileHeight)
            .widthIn(min = theme.tileMinWidth)
            .background(theme.attentionTint, shape)
            .border(BorderStroke(1.dp, theme.attention), shape)
            .testTag("tile:not_imported")
            .semantics { contentDescription = "$count not imported" }
            .padding(horizontal = theme.spacing),
    ) {
        Text(count.toString(), style = theme.count(theme.attention), maxLines = 1)
        Text("not imported", style = theme.small(), maxLines = 1, softWrap = false)
    }
}

/** The Intake tile (#1753): issues from the tracker waiting for the owner. A click opens the page. */
@Composable
private fun IntakeTile(count: Int, open: () -> Unit) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    Column(
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
        modifier = Modifier
            .height(theme.tileHeight)
            .widthIn(min = theme.tileMinWidth)
            .background(theme.attentionTint, shape)
            .border(BorderStroke(1.dp, theme.attention), shape)
            .clickable(onClick = open)
            .testTag("tile:intake")
            .semantics { contentDescription = "$count in intake" }
            .padding(horizontal = theme.spacing),
    ) {
        Text(count.toString(), style = theme.count(theme.attention), maxLines = 1)
        Text("intake", style = theme.small(), maxLines = 1, softWrap = false)
    }
}

/**
 * One row of the pauses: an expanded one is a full banner with Resume and a collapse button;
 * collapsed ones are icons, in the first expanded pause's row or alone in one compact row.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun PauseRowView(model: MonitorModel, theme: Theme, banners: List<mason.v1.Banner>, row: MonitorModel.PauseRow) {
    Row(
        modifier = Modifier.fillMaxWidth().background(theme.slow.copy(alpha = 0.18f))
            .padding(horizontal = theme.spacingLarge, vertical = theme.spacing)
            .testTag(if (row.expanded == null) "paused-collapsed-row" else "paused-row:${row.expanded}"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        row.collapsed.forEach { i ->
            val b = banners[i]
            // A double click (double tap on touch) expands; one click does nothing, so the layout stays put.
            TooltipArea(tooltip = {
                Text(b.text, style = theme.small(color = theme.text), modifier = Modifier.background(theme.surface).padding(theme.spacing))
            }) {
                Box(
                    modifier = Modifier.testTag("paused-icon:$i")
                        .semantics { contentDescription = b.text; onClick(label = "Expand") { model.setPauseCollapsed(b.project, b.mode, false); true } }
                        .combinedClickable(onClick = {}, onDoubleClick = { model.setPauseCollapsed(b.project, b.mode, false) }),
                ) {
                    BannerImage(BannerIcons.forDaemonKind(b.kind), theme)
                }
            }
        }
        val e = row.expanded
        if (e != null) {
            val b = banners[e]
            Row(modifier = Modifier.weight(1f).testTag("banner:$e"), verticalAlignment = Alignment.CenterVertically) {
                BannerImage(BannerIcons.forDaemonKind(b.kind), theme)
                val one = NoticeText.oneLine(b.text, b.detail)
                Text(one.text, style = theme.body(FontWeight.Medium), maxLines = 1, overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f).semantics { contentDescription = if (one.detail.isEmpty()) one.text else "${one.text}. ${one.detail}" })
                DetailsButton(model, one, "banner:$e", null, extra = {
                    if (model.canAct) Button(onClick = { model.resumePause(b.project, b.mode) }, modifier = Modifier.testTag("notification-detail-resume")) { Text("Resume") }
                })
                if (model.canAct) {
                    Button(onClick = { model.resumePause(b.project, b.mode) }, modifier = Modifier.testTag("resume-pause:$e")) { Text("Resume") }
                }
                TooltipArea(tooltip = {
                    Text("Collapse", style = theme.small(color = theme.text), modifier = Modifier.background(theme.surface).padding(theme.spacing))
                }) {
                    IconButton(
                        onClick = { model.setPauseCollapsed(b.project, b.mode, true) },
                        modifier = Modifier.testTag("collapse-pause:$e").semantics { contentDescription = "Collapse" },
                    ) { Text("✕") }
                }
            }
        }
    }
}

/** The small speaker before a spoken row's title: the alert was spoken or sounded (#2985). */
@Composable
private fun SpokenMarker(theme: Theme) {
    Icon(
        VolumeUpIcon, contentDescription = "Spoken alert", tint = theme.muted,
        modifier = Modifier.padding(end = theme.spacing).size(18.dp).testTag("spoken-marker"),
    )
}

/** A spoken alert that has no banner: its row opens its target, or lists the parts of a summary. */
@Composable
private fun SpokenRowView(model: MonitorModel, r: SpokenRow, theme: Theme) {
    val one = NoticeText.oneLine(r.title, "")
    var open by remember { mutableStateOf(false) }
    Row(
        modifier = Modifier.fillMaxWidth().background(theme.slow.copy(alpha = 0.18f))
            .padding(horizontal = theme.spacingLarge, vertical = theme.spacing).testTag("${r.key}-banner"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        SpokenMarker(theme)
        Text(one.text, style = theme.body(FontWeight.Medium), maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f).testTag("${r.key}-text"))
        if (r.parts.size > 1) {
            Box {
                Button(onClick = { open = true }, modifier = Modifier.testTag(r.key)) { Text("Open…") }
                DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                    r.parts.forEachIndexed { i, p ->
                        DropdownMenuItem(text = { Text(p.title) }, modifier = Modifier.testTag("${r.key}:part:$i"), onClick = { open = false; model.open(p.target) })
                    }
                }
            }
        } else {
            Button(onClick = { model.open(r.target) }, modifier = Modifier.testTag(r.key)) { Text("Open") }
        }
    }
}

/** The decorative image at the start of a banner; nothing for an unknown id. */
@Composable
private fun BannerImage(id: String?, theme: Theme) {
    val bmp = remember(id) { id?.let { Mascot.bannerIcon(it) } } ?: return
    val size = theme.mascotBannerIcon
    Image(bmp, contentDescription = null, modifier = Modifier.padding(end = theme.spacing).size(size))
}

@Composable
private fun banner(model: MonitorModel, text: String, tag: String, theme: Theme, icon: String? = null, detail: String = "", open: (() -> Unit)? = null) {
    val one = NoticeText.oneLine(text, detail)
    Row(
        modifier = Modifier.fillMaxWidth().background(theme.slow.copy(alpha = 0.18f))
            .padding(horizontal = theme.spacingLarge, vertical = theme.spacing).testTag(tag),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        BannerImage(icon, theme)
        Text(one.text, style = theme.body(FontWeight.Medium), maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f).semantics { contentDescription = if (one.detail.isEmpty()) one.text else "${one.text}. ${one.detail}" })
        DetailsButton(model, one, tag, null)
        // A banner that says where it leads has an Open button, as the SwiftUI client's does.
        if (open != null) Button(onClick = open, modifier = Modifier.testTag("$tag-open")) { Text("Open") }
    }
}

@Composable
internal fun AddTaskDialog(model: MonitorModel, onClose: () -> Unit) {
    val theme = LocalTheme.current
    var project by remember { mutableStateOf(model.header?.projects?.firstOrNull() ?: "") }
    var title by remember { mutableStateOf("") }
    var text by remember { mutableStateOf("") }
    val filing = remember { NewTaskFiling() }
    // Filed already (a file then failed): the project, title and text are the task's now.
    val editable = filing.filed == null && !filing.busy
    fun add() {
        if (filing.filed == null && filing.pending.isEmpty()) {
            model.addTask(project, title, text)
            onClose()
        } else {
            filing.file(project, title, text, model.attachments, onClose)
        }
    }
    AlertDialog(
        onDismissRequest = onClose,
        modifier = Modifier.attachmentInput(model.canAttach && !filing.busy) { filing.add(it) },
        title = { Text("Add task", style = theme.title()) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                    model.header?.projects?.forEach { p ->
                        Pill(p, prominent = p == project, enabled = editable) { project = p }
                    }
                }
                OutlinedTextField(title, { title = it }, label = { Text("Title") }, singleLine = true, enabled = editable)
                OutlinedTextField(text, { text = it }, label = { Text("Details") }, minLines = 4, enabled = editable)
                if (model.canAttach) NewTaskAttachments(filing)
            }
        },
        confirmButton = {
            TextButton(enabled = title.isNotBlank() && !filing.busy, onClick = ::add, modifier = Modifier.testTag("add-task:add")) { Text("Add") }
        },
        dismissButton = { TextButton(onClick = onClose) { Text("Cancel") } },
    )
}

/**
 * The wand's popup (#2083): Review (default) starts a review of the pipeline in the chat; Quick
 * idea is the one-line box. Nothing is sent until Start.
 */
@Composable
internal fun ImprovePopup(model: MonitorModel, onClose: () -> Unit) {
    var review by remember { mutableStateOf(true) }
    LaunchedEffect(Unit) { if (model.reviewPopup == null) model.beginReview() }
    DisposableEffect(Unit) { onDispose { model.cancelReview() } }
    // Start opened the chat: the popup is done.
    val open = model.reviewPopup != null
    var was by remember { mutableStateOf(false) }
    LaunchedEffect(open) { if (open) was = true else if (was && model.ownerSessionDialog != null) onClose() }
    if (review) {
        ReviewTab(model, onClose) { review = false }
    } else {
        ImproveDialog(model, onClose) { review = true }
    }
}

/** The Review tab: the draft prompt in a large field, the choice, Cancel and Start. */
@Composable
internal fun ReviewTab(model: MonitorModel, onClose: () -> Unit, onQuick: () -> Unit) {
    val theme = LocalTheme.current
    val p = model.reviewPopup ?: ReviewPopup()
    val c = model.chatChoices
    AlertDialog(
        onDismissRequest = { model.cancelReview(); onClose() },
        title = {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                Text("Review", style = theme.title(), modifier = Modifier.testTag("improve:tab:review"))
                TextButton(onClick = onQuick, modifier = Modifier.testTag("improve:tab:quick")) { Text("Quick idea") }
            }
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                Text(
                    "Starts a chat in which the agent reviews MASON and proposes tickets. Nothing is sent until you press Start.",
                    style = theme.small(),
                )
                if (p.openSession != null) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text("A review chat is already open.", style = theme.body())
                        TextButton(onClick = { model.openReviewChat(); if (model.ownerSessionDialog != null) onClose() }, modifier = Modifier.testTag("review:open")) { Text("Open it") }
                    }
                }
                OutlinedTextField(
                    p.prompt, { v -> model.changeReview { it.copy(prompt = v) } },
                    minLines = 12, maxLines = 16, modifier = Modifier.fillMaxWidth().testTag("review:prompt"),
                )
                if (c != null && c.accounts.isNotEmpty()) {
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                        Text(p.choiceLine(c), style = theme.small(color = theme.muted), modifier = Modifier.testTag("review:choice"))
                        ChoiceMenu(
                            c, p.account, p.model, p.effort, null, true,
                            onAccount = { a -> model.changeReview { it.choose(a, c) } },
                            onModel = { m -> model.changeReview { it.copy(model = m) } },
                            onEffort = { e -> model.changeReview { it.copy(effort = e) } },
                            tag = "review:picker",
                        )
                    }
                }
                p.error?.let { Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("review:error")) }
                HandoffNoticeLine(model) { it.origin == SessionOrigin.Review }
            }
        },
        confirmButton = {
            TextButton(enabled = p.canStart, onClick = { model.startReview() }, modifier = Modifier.testTag("review:start")) { Text("Start") }
        },
        dismissButton = { TextButton(onClick = { model.cancelReview(); onClose() }, modifier = Modifier.testTag("review:cancel")) { Text(if (p.handedOff) "Close" else "Cancel") } },
    )
}

/** "Improve the pipeline": type what MASON should change about itself. */
@Composable
private fun ImproveDialog(model: MonitorModel, onClose: () -> Unit, onReview: (() -> Unit)? = null) {
    val theme = LocalTheme.current
    var text by remember { mutableStateOf("") }
    AlertDialog(
        onDismissRequest = onClose,
        title = { Text("Improve the pipeline", style = theme.title()) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                Text(
                    "MASON files this as a task on its own repository. Without write access the change goes to your fork; " +
                        "nothing goes upstream until you have read the redacted version and said so.",
                    style = theme.small(),
                )
                OutlinedTextField(text, { text = it }, label = { Text("What should change?" ) }, minLines = 5, modifier = Modifier.testTag("improve:text"))
            }
        },
        confirmButton = {
            TextButton(
                enabled = text.isNotBlank() && model.selfProject.isNotEmpty(),
                onClick = { model.improve(model.selfProject, text); onClose() },
                modifier = Modifier.testTag("improve:send"),
            ) { Text("Improve") }
        },
        dismissButton = {
            Row {
                onReview?.let { TextButton(onClick = it, modifier = Modifier.testTag("improve:tab:review")) { Text("Review") } }
                TextButton(onClick = onClose) { Text("Cancel") }
            }
        },
    )
}

private val KIND_LABELS = listOf(
    "needs_you" to "Needs a decision", "failed" to "Task failed", "landing" to "Landing frozen",
    "daemon_down" to "Daemon down", "credentials" to "Credentials failing",
    "provider_outage" to "Provider outage", "stalled" to "Pipeline stalled", "landed" to "Landed", "review" to "Pipeline review",
    "disk" to "Disk nearly full", "environment" to "Environment problem", "blocked" to "Task blocked", "host_lost" to "Host lost", "runtime" to "Runtime update failed", "definition" to "Definition refused", "tracker" to "Tracker problem", "provider_limit" to "Provider limit", "provider_overage" to "Provider overage", "provider_budget" to "Provider budget",
)
private val SOUND_NAMES = listOf("Glass", "Basso", "Tink", "Ping", "Pop", "Submarine", "Sosumi", "Funk", "Hero", "Blow")

/** Which conditions make noise, which sound each family uses, and which OS voice speaks (Part 19). */
@Composable
private fun SpeechSettingsDialog(model: MonitorModel, onClose: () -> Unit) {
    val theme = LocalTheme.current
    val a = model.announcer
    val s = a.settings
    androidx.compose.runtime.LaunchedEffect(Unit) { a.loadVoices(model.background) }
    AlertDialog(
        onDismissRequest = onClose,
        title = { Text("Sound and speech", style = theme.title()) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                KIND_LABELS.forEach { (kind, label) ->
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Checkbox(
                            checked = kind in s.kinds,
                            onCheckedChange = { on -> a.update(s.copy(kinds = if (on) s.kinds + kind else s.kinds - kind)) },
                            modifier = Modifier.testTag("speech-kind:$kind"),
                        )
                        Text(label, style = theme.body())
                    }
                }
                listOf("decision" to "Wants a decision", "broke" to "Broke", "landed" to "Landed", "info" to "Other").forEach { (family, label) ->
                    Picker(label, s.sounds[family] ?: SpeechSettings.DEFAULT_SOUNDS.getValue(family), SOUND_NAMES, "speech-sound:$family") {
                        a.update(s.copy(sounds = s.sounds + (family to it)))
                    }
                }
                Picker("Voice", s.voice.ifEmpty { "System default" }, listOf("System default") + (a.voices ?: emptyList()), "speech-voice") {
                    a.update(s.copy(voice = if (it == "System default") "" else it))
                }
                a.noChannelLine?.let { Text(it, style = theme.small()) }
                Text(
                    if (a.isSpeaker) "This monitor is the one that speaks." else "Another monitor speaks, or none is needed.",
                    style = theme.small(),
                )
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                    Text("Volume", style = theme.body())
                    Slider(
                        value = s.volume.toFloat(),
                        onValueChange = { a.update(s.copy(volume = it.toDouble().coerceIn(0.0, 1.0))) },
                        valueRange = 0f..1f,
                        modifier = Modifier.weight(1f).testTag("speech-volume"),
                    )
                    Text("${Math.round(s.volume * 100)}%", style = theme.small())
                    OutlinedButton(onClick = { a.test() }, modifier = Modifier.testTag("speech-test")) { Text("Test") }
                }
            }
        },
        confirmButton = { TextButton(onClick = onClose) { Text("Done") } },
    )
}

@Composable
private fun Picker(label: String, current: String, options: List<String>, tag: String, onPick: (String) -> Unit) {
    val theme = LocalTheme.current
    var open by remember { mutableStateOf(false) }
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Text(label, style = theme.body())
        Box {
            TextButton(onClick = { open = true }, modifier = Modifier.testTag(tag)) { Text(current) }
            DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                options.forEach { o -> DropdownMenuItem(text = { Text(o) }, onClick = { onPick(o); open = false }) }
            }
        }
    }
}

/**
 * After a refused push: the keys the daemon could use, with what is known about each. Choosing one
 * writes the repository's ssh command, unlocks the key if it has a passphrase (in a dialog on the
 * daemon's Mac, never here) and tries the remote.
 */
@Composable
internal fun SshKeyDialog(model: MonitorModel) {
    val theme = LocalTheme.current
    val project = model.sshKeyProject ?: return
    AlertDialog(
        onDismissRequest = { model.closeSshKeys() },
        modifier = Modifier.testTag("ssh-key-sheet"),
        title = { Text("Choose the SSH key for $project", style = theme.title()) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                val keys = model.sshKeys
                if (keys == null) {
                    if (model.sshKeyResult == null) Text("Looking for keys…", style = theme.body(color = theme.muted))
                } else {
                    if (keys.keys.isEmpty()) Text("No keys were found in ~/.ssh on the daemon's Mac.", style = theme.body(color = theme.muted))
                    keys.keys.forEach { k ->
                        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                            if (k.encrypted) Text("🔒", modifier = Modifier.semantics { contentDescription = "has a passphrase" })
                            Column(Modifier.weight(1f)) {
                                Text(k.path.ifEmpty { "(only in the agent)" }, style = theme.body(FontWeight.Medium))
                                Text("${k.fingerprint}  ${k.comment}", style = theme.small(color = theme.muted))
                            }
                            if (k.onOwnerAccount) Text("on the repository owner's account", style = theme.small(color = theme.accent))
                            k.seenAs?.let { Text("seen as $it", style = theme.small(color = theme.muted)) }
                            TextButton(
                                enabled = k.usable && !model.sshKeyBusy,
                                onClick = { model.useSshKey(project, k.path) },
                                modifier = Modifier.testTag("ssh-key-use:${k.id}"),
                            ) { Text("Use") }
                        }
                    }
                    if (model.sshKeyBusy) {
                        val host = keys.host.ifEmpty { "the daemon's Mac" }
                        Text("Enter the passphrase in the dialog on $host if it asks.", style = theme.small())
                    }
                }
                model.sshKeyResult?.let { Text(it, style = theme.small(color = theme.attention)) }
            }
        },
        confirmButton = { TextButton(onClick = { model.closeSshKeys() }) { Text("Close") } },
    )
}

/** What the notification bar leaves out, as one short line; a click lists it. */
@Composable
private fun InfoStatus(model: MonitorModel) {
    val theme = LocalTheme.current
    val summary = model.infoSummary
    if (summary.isEmpty()) return
    var open by remember { mutableStateOf(false) }
    Box {
        Text(
            summary, style = theme.small(color = theme.muted), maxLines = 1, softWrap = false,
            modifier = Modifier.clickable { open = true }.testTag("info-status"),
        )
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            model.infoNotices.forEach { DropdownMenuItem(text = { Text(it) }, onClick = { open = false }) }
        }
    }
}

/**
 * The sidebar toggle: the "sidebar" glyph (a rounded rectangle with a left panel line), drawn in the
 * panel's upper right while it is shown, over the main view's upper left while it is hidden. It never truncates.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun SidebarToggle(model: MonitorModel) {
    val theme = LocalTheme.current
    val mac = System.getProperty("os.name").lowercase().contains("mac")
    val label = "${model.sidebarToggleTitle} (${if (mac) "⌃⌘S" else "Ctrl+B"})"
    val color = theme.text
    TooltipArea(tooltip = {
        Text(label, style = theme.small(color = theme.text), modifier = Modifier.background(theme.surface).padding(theme.spacing))
    }) {
        androidx.compose.foundation.Canvas(
            Modifier
                .size(28.dp)
                .clickable { model.toggleSidebar() }
                .padding(5.dp)
                .semantics { contentDescription = label }
                .testTag("sidebar-toggle"),
        ) {
            val stroke = 1.5.dp.toPx()
            val r = 3.dp.toPx()
            drawRoundRect(
                color, cornerRadius = androidx.compose.ui.geometry.CornerRadius(r, r),
                style = androidx.compose.ui.graphics.drawscope.Stroke(stroke),
            )
            val x = size.width * 0.38f
            drawLine(color, androidx.compose.ui.geometry.Offset(x, 0f), androidx.compose.ui.geometry.Offset(x, size.height), stroke)
        }
    }
}

/**
 * One page shortcut after Home (#3056): a drawn glyph standing for the SF Symbol in [TopBarShortcut.symbol], the help as a
 * tooltip and description, a ring while its page is the current one. The needs-you glyph is red with the count as a badge
 * while anything needs the owner.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun PageShortcutButton(model: MonitorModel, sc: TopBarShortcut) {
    val theme = LocalTheme.current
    val look = if (sc.tag == "nav:needs-you") TopBarShortcut.needsYouLook(model.attention.toInt()) else null
    val color = if (look?.useAttentionColour == true) theme.attention else theme.text
    val selected = sc.isSelected(model.page)
    val shape = RoundedCornerShape(theme.radius)
    TooltipArea(tooltip = {
        Text(sc.help, style = theme.small(color = theme.text), modifier = Modifier.background(theme.surface).padding(theme.spacing))
    }) {
        Box(
            Modifier
                .background(if (selected) theme.surface else theme.background, shape)
                .border(if (selected) 2.dp else 1.dp, if (selected) theme.text else theme.border, shape)
                .clickable { model.go(sc.page) }
                .semantics { contentDescription = sc.help }
                .testTag(sc.tag),
        ) {
            androidx.compose.foundation.Canvas(Modifier.padding(theme.spacingSmall).size(18.dp)) { drawShortcutGlyph(sc.tag, color) }
            look?.badge?.let {
                Text(it, style = theme.small(FontWeight.SemiBold, theme.attention), maxLines = 1, softWrap = false,
                    modifier = Modifier.align(Alignment.TopEnd).padding(end = 1.dp).testTag("nav:needs-you:badge"))
            }
        }
    }
}

private fun androidx.compose.ui.graphics.drawscope.DrawScope.drawShortcutGlyph(tag: String, color: Color) {
    val w = size.width
    val st = androidx.compose.ui.graphics.drawscope.Stroke(1.5.dp.toPx())
    fun o(x: Float, y: Float) = androidx.compose.ui.geometry.Offset(x * w, y * w)
    when (tag) {
        "nav:needs-you" -> {
            drawRoundRect(color, o(0.05f, 0.05f), androidx.compose.ui.geometry.Size(0.9f * w, 0.7f * w),
                androidx.compose.ui.geometry.CornerRadius(3.dp.toPx()), style = st)
            drawLine(color, o(0.5f, 0.2f), o(0.5f, 0.45f), 1.5.dp.toPx())
            drawCircle(color, 1.1.dp.toPx(), o(0.5f, 0.6f))
        }
        "nav:graph" -> {
            val pts = listOf(o(0.2f, 0.25f), o(0.8f, 0.3f), o(0.5f, 0.8f))
            drawLine(color, pts[0], pts[1], 1.dp.toPx()); drawLine(color, pts[1], pts[2], 1.dp.toPx()); drawLine(color, pts[0], pts[2], 1.dp.toPx())
            pts.forEach { drawCircle(color, 2.5.dp.toPx(), it) }
        }
        "nav:timeline" -> {
            drawLine(color, o(0.1f, 0.9f), o(0.9f, 0.9f), 1.dp.toPx())
            for ((i, span) in listOf(0.1f to 0.5f, 0.3f to 0.8f, 0.2f to 0.6f).withIndex()) {
                drawLine(color, o(span.first, 0.2f + i * 0.25f), o(span.second, 0.2f + i * 0.25f), 3.dp.toPx())
            }
        }
        "nav:projects" -> {
            val gap = 2.dp.toPx(); val cell = (w - gap) / 2f
            for (i in 0..1) for (j in 0..1) drawRoundRect(color, androidx.compose.ui.geometry.Offset(i * (cell + gap), j * (cell + gap)),
                androidx.compose.ui.geometry.Size(cell, cell), androidx.compose.ui.geometry.CornerRadius(2.dp.toPx()), style = st)
        }
        else -> {
            for (j in 0..2) {
                val y = 0.05f + j * 0.33f
                drawRoundRect(color, o(0.1f, y), androidx.compose.ui.geometry.Size(0.8f * w, 0.26f * w),
                    androidx.compose.ui.geometry.CornerRadius(2.dp.toPx()), style = androidx.compose.ui.graphics.drawscope.Stroke(1.dp.toPx()))
                drawCircle(color, 1.dp.toPx(), o(0.25f, y + 0.13f))
            }
        }
    }
}
