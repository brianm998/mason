// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.TooltipArea
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import mason.monitor.*
import mason.v1.ProviderStatus

/**
 * The Providers screen: the spend policy, one card per account in the owner's priority order
 * (drag the handle to reorder), a + to add one, and the tasks waiting at a provider limit.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ProvidersPage(model: MonitorModel) {
    val theme = LocalTheme.current
    LaunchedEffect(Unit) { model.refreshProviders() }
    val statuses = model.usage?.providers.orEmpty()
    val cards = remember(statuses) { ProviderCards.ordered(statuses) }
    val waits = ProviderCards.waits(model.sidebar?.sections.orEmpty().flatMap { it.rows })
    Scrolling(model) {
        ProvidersHeader(model)
        waits.forEach { ProviderWaitView(model, it, ProviderCards.anyAccepting(cards, it.account)) }
        val heights = remember { mutableStateMapOf<String, Int>() }
        val drag = remember { mutableStateOf<ProviderDrag?>(null) }
        val names = cards.map { it.name }
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val wide = maxWidth >= ProviderCardLayout.compactBelowDp.dp
            val item: @Composable (Int, ProviderCard) -> Unit = { i, c ->
                ProviderCardView(model, c, i, statuses.firstOrNull { it.name == c.name }, names, heights, drag, wide)
            }
            if (wide) {
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge),
                    verticalArrangement = Arrangement.spacedBy(theme.spacingLarge),
                    modifier = Modifier.testTag("providers:cards"),
                ) { cards.forEachIndexed { i, c -> item(i, c) } }
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(theme.spacing), modifier = Modifier.testTag("providers:cards")) {
                    cards.forEachIndexed { i, c -> item(i, c) }
                }
            }
        }
        if (cards.isEmpty()) Text("No providers yet. Press + to add one.", style = theme.body(color = theme.muted))
        model.providerNotice?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("providers:notice")) }
        model.usage?.note?.let { Text(it, style = theme.body(color = theme.muted)) }
        SessionStepper(model)
    }
    model.addProvider?.let { AddProviderDialog(model, it) }
}

@Composable
private fun ProvidersHeader(model: MonitorModel) {
    val theme = LocalTheme.current
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Text("LLM Providers", style = theme.title(), modifier = Modifier.weight(1f))
        if (model.providerPolicy.isNotEmpty()) {
            HoverHelp(ProviderPolicy.help(model.providerPolicy)) {
                Text(ProviderPolicy.header(model.providerPolicy), style = theme.body(), modifier = Modifier.testTag("providers:policy"))
            }
            if (model.canAct) HoverHelp(ProviderPolicy.switchHelp(model.providerPolicy)) {
                Pill(ProviderPolicy.switchLabel(model.providerPolicy), modifier = Modifier.testTag("providers:policy-switch")) {
                    model.switchProviderPolicy(ProviderCards.otherPolicy(model.providerPolicy))
                }
            }
        }
        if (model.providerRouting.isNotEmpty()) RoutingPicker(model)
        if (model.canAct) Pill("+", modifier = Modifier.testTag("providers:add")) { model.openAddProvider() }
    }
}

/** "Routing: <mode>" with hover help; owners who can act get a menu of the four modes, each with its help. */
@Composable
internal fun RoutingPicker(model: MonitorModel) {
    val theme = LocalTheme.current
    var open by remember { mutableStateOf(false) }
    val mode = model.providerRouting
    HoverHelp(ProviderRouting.help(mode)) {
        Text(ProviderRouting.header(mode), style = theme.body(), modifier = Modifier.testTag("providers:routing"))
    }
    if (model.canAct) Box {
        Pill("Change", modifier = Modifier.testTag("providers:routing-pick")) { open = true }
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            ProviderRouting.modes.forEach { m ->
                HoverHelp(ProviderRouting.help(m)) {
                    DropdownMenuItem(
                        text = { Text(ProviderRouting.title(m) + if (m == mode) "  ✓" else "") },
                        modifier = Modifier.testTag("providers:routing-option:$m"),
                        onClick = { open = false; if (m != mode) model.switchProviderRouting(m) },
                    )
                }
            }
        }
    }
}

/** A task waiting at a provider limit: the wait, and a button to end it on another account. */
@Composable
private fun ProviderWaitView(model: MonitorModel, w: ProviderWaitRow, canMove: Boolean) {
    val theme = LocalTheme.current
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Column(Modifier.weight(1f)) {
            LinkedText(model, "#${w.task} ${w.title}", theme.body(), Modifier.testTag("providers:wait:${w.task}"))
            Text(w.text, style = theme.small(color = theme.attention))
        }
        if (canMove && model.canAct) {
            Pill("Move to another provider", modifier = Modifier.testTag("providers:move:${w.task}")) { model.moveToAnotherProvider(w.task) }
        }
    }
}

/** The card being dragged and the place it would drop at. */
internal data class ProviderDrag(val name: String, val from: Int, val to: Int)

/** One account's card. The handle on its left drags it to a new place in the order. */
@Composable
private fun ProviderCardView(
    model: MonitorModel, card: ProviderCard, index: Int, status: ProviderStatus?, names: List<String>,
    heights: MutableMap<String, Int>, dragState: MutableState<ProviderDrag?>, wide: Boolean,
) {
    val theme = LocalTheme.current
    var expanded by remember { mutableStateOf(false) }
    var drag by remember { mutableStateOf(0f) }
    val currentNames by rememberUpdatedState(names)
    val level = status?.level.orEmpty()
    val band = when (ProviderLevels.tone(level)) {
        LevelTone.OK -> theme.ok
        LevelTone.WARN, LevelTone.BAD -> theme.attention
        LevelTone.MUTED -> theme.muted
    }
    val sizeMod = if (wide) Modifier.width(ProviderCardLayout.widthDp.dp) else Modifier.fillMaxWidth()
    val dragging = dragState.value
    Column(
        sizeMod.background(theme.surface, RoundedCornerShape(theme.radius))
            .onSizeChanged { heights[card.name] = if (wide) it.width + 16 else it.height }
            .testTag("provider-card:${card.name}"),
    ) {
        Box(Modifier.fillMaxWidth().height(4.dp).background(band).testTag("providers:band:${card.name}"))
        Column(Modifier.padding(theme.spacing), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            Text(
                ProviderOrder.label(index), style = theme.small(FontWeight.SemiBold, theme.accent),
                modifier = Modifier.testTag("providers:order:${card.name}"),
            )
            if (dragging != null && dragging.to == index && dragging.from != index) {
                ProviderOrder.dragLabel(dragging.from, dragging.to)?.let {
                    Text(it, style = theme.small(FontWeight.SemiBold, theme.attention), modifier = Modifier.testTag("providers:drag-status"))
                }
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                if (model.canAct) {
                    Text(
                        "≡", style = theme.body(color = theme.muted),
                        modifier = Modifier.testTag("providers:handle:${card.name}").pointerInput(card.name) {
                            detectDragGestures(
                                onDragStart = { drag = 0f },
                                onDragEnd = {
                                    val ns = currentNames
                                    val from = ns.indexOf(card.name)
                                    val to = dropIndex(ns, from, drag) { heights[it] ?: 0 }
                                    drag = 0f
                                    dragState.value = null
                                    val next = ProviderCards.move(ns, from, to)
                                    if (next != ns) model.orderProviders(next)
                                },
                                onDragCancel = { drag = 0f; dragState.value = null },
                            ) { change, amount ->
                                change.consume()
                                drag += if (wide) amount.x else amount.y
                                val ns = currentNames
                                val from = ns.indexOf(card.name)
                                dragState.value = ProviderDrag(card.name, from, dropIndex(ns, from, drag) { heights[it] ?: 0 })
                            }
                        },
                    )
                }
                Text(
                    (if (status != null) ProviderUsage.heading(status) else card.name),
                    style = theme.body(), fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f),
                )
                Text(ProviderLevels.symbol(level), style = theme.body(color = band), modifier = Modifier.testTag("providers:level:${card.name}"))
                if (model.canAct) {
                    Pill(if (card.paused) "Resume" else "Pause", modifier = Modifier.testTag("providers:pause:${card.name}")) {
                        if (card.paused) model.resumeProvider(card.name) else model.pauseProvider(card.name)
                    }
                }
            }
            if (status != null && status.level_text.isNotEmpty()) Text(status.level_text, style = theme.small())
            Text(
                card.availabilityText,
                style = theme.body(color = if (card.availability == ProviderAvailability.ACCEPTING) theme.ok else theme.attention),
                modifier = Modifier.testTag("providers:availability:${card.name}"),
            )
            if (status != null) CardUsage(card, status)
            Text("${card.adapterModel} · ${card.priceCategory}", style = theme.small())
            Text(card.tierSpeed, style = theme.small(color = theme.muted))
            if (card.measured.isNotEmpty()) Text("measured: ${card.measured}", style = theme.small(color = theme.muted))
            Text(card.sessions, style = theme.small(color = theme.muted))
            if (status != null) ServingList(model, card.name, status)
            if (status != null) {
                Pill(if (expanded) "Hide usage details" else "Usage details", modifier = Modifier.testTag("providers:details:${card.name}")) { expanded = !expanded }
                if (expanded) UsageAccount(status)
            }
        }
    }
}

/** The usage a card shows without a disclosure: windows as bars, tokens, money left, extra cost, age. */
@Composable
private fun CardUsage(card: ProviderCard, p: ProviderStatus) {
    val theme = LocalTheme.current
    ProviderUsage.windows(p).forEach { w ->
        Column(Modifier.testTag("providers:window:${card.name}:${w.id}")) {
            Text(listOf(w.label, w.used, w.left).filter { it.isNotEmpty() }.joinToString(" · "), style = theme.small(color = theme.text))
            w.fraction?.let {
                androidx.compose.material3.LinearProgressIndicator(
                    progress = { it }, color = if (it >= 0.9f) theme.attention else theme.accent,
                    modifier = Modifier.fillMaxWidth().height(4.dp),
                )
            }
            if (w.reset.isNotEmpty()) Text(w.reset, style = theme.small(color = theme.muted))
            if (w.runsOut.isNotEmpty()) Text(w.runsOut, style = theme.small(color = theme.attention))
        }
    }
    ProviderUsage.tokensLine(p).takeIf { it.isNotEmpty() }?.let { Text(it, style = theme.small()) }
    ProviderUsage.moneyLine(p).takeIf { it.isNotEmpty() }?.let { Text(it, style = theme.small(), modifier = Modifier.testTag("providers:money:${card.name}")) }
    ProviderUsage.extraLine(p).takeIf { it.isNotEmpty() }?.let {
        Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("providers:extra:${card.name}"))
    }
    Text(ProviderUsage.ageLine(p), style = theme.small(color = theme.muted))
}

/** Hover help on [content]: the text shows as a tooltip. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun HoverHelp(text: String, content: @Composable () -> Unit) {
    TooltipArea(
        tooltip = {
            Surface(shape = RoundedCornerShape(4.dp), tonalElevation = 4.dp, modifier = Modifier.widthIn(max = 360.dp)) {
                Text(text, modifier = Modifier.padding(8.dp), style = LocalTheme.current.small(color = LocalTheme.current.text))
            }
        },
    ) { content() }
}

/** The tasks this account serves now: each opens its task; those waiting at the gate are muted. */
@Composable
private fun ServingList(model: MonitorModel, name: String, status: ProviderStatus) {
    val theme = LocalTheme.current
    val heading = ProviderServing.heading(status) ?: return
    val now = rememberDaemonNow(model)
    Text(heading, style = theme.small(), fontWeight = FontWeight.SemiBold, modifier = Modifier.testTag("providers:serving:$name"))
    ProviderServing.lines(status, now).forEach { l ->
        // A task waiting at the gate is drawn faded: admitted to this account, not running yet.
        val fade = if (l.waiting) Modifier.alpha(0.55f) else Modifier
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = fade.testTag("providers:serving:$name:${l.task}")) {
            Link(l.link, theme.small(), Modifier.weight(1f, fill = false)) { model.go(Page.Task(l.task)) }
            if (l.detail.isNotEmpty()) Text(l.detail, style = theme.small(color = theme.muted), maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
        }
    }
}

/** Where a card at [from], dragged by [dy] pixels, is dropped: the place whose cards it has passed. */
internal fun dropIndex(names: List<String>, from: Int, dy: Float, height: (String) -> Int): Int {
    if (from !in names.indices) return from
    var to = from
    var left = dy
    if (dy > 0) {
        while (to + 1 < names.size && left > height(names[to + 1]) / 2f) { left -= height(names[to + 1]); to++ }
    } else {
        while (to > 0 && -left > height(names[to - 1]) / 2f) { left += height(names[to - 1]); to-- }
    }
    return to
}

/** The + dialog. */
@Composable
private fun AddProviderDialog(model: MonitorModel, f: AddProviderForm) {
    val theme = LocalTheme.current
    LaunchedEffect(f.test?.state, f.added) {
        // While the smoke test runs, ask again every two seconds.
        while (f.test?.running == true) { kotlinx.coroutines.delay(2000); model.pollProviderTest() }
    }
    AlertDialog(
        onDismissRequest = { model.closeAddProvider() },
        modifier = Modifier.testTag("add-provider-dialog").widthIn(min = 460.dp),
        title = { Text("Add provider", style = theme.title()) },
        text = {
            Column(Modifier.heightIn(max = 460.dp).verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                Text("Adapter", style = theme.small(color = theme.muted))
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                    f.adapters.forEach { a ->
                        Pill(a.name, prominent = a.name == f.adapter, modifier = Modifier.testTag("add-provider:adapter:${a.name}")) { f.choose(a.name) }
                    }
                }
                f.chosen?.let { a ->
                    Text("Install: ${a.install}", style = theme.small())
                    Text("Log in: ${a.login}", style = theme.small())
                    if (a.loginNote.isNotEmpty()) Text(a.loginNote, style = theme.small(color = theme.muted))
                    OutlinedTextField(f.name, { f.name = it }, label = { Text("Name") }, singleLine = true, modifier = Modifier.fillMaxWidth().testTag("add-provider:name"))
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                        f.billingChoices.forEach { b ->
                            Pill(b, prominent = b == f.billing, modifier = Modifier.testTag("add-provider:billing:$b")) { f.billing = b }
                        }
                    }
                    OutlinedTextField(f.model, { f.model = it }, label = { Text("Model (optional)") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                    OutlinedTextField(f.envFile, { f.envFile = it }, label = { Text("Env file with keys (optional)") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                    if (f.billing == "api") OutlinedTextField(f.monthlyBudget, { f.monthlyBudget = it }, label = { Text("Monthly budget, USD") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                    if (f.billing == "credits") OutlinedTextField(f.monthlyCredit, { f.monthlyCredit = it }, label = { Text("Monthly credit, USD") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                }
                f.refusal?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("add-provider:refusal")) }
                f.test?.let { t ->
                    Text("Test: ${t.state}", style = theme.body(), fontWeight = FontWeight.SemiBold, modifier = Modifier.testTag("add-provider:test-state"))
                    t.lines.takeLast(12).forEach { Text(it, style = theme.small()) }
                }
                Text("Test adds the account first, then runs a short smoke test on it.", style = theme.small(color = theme.muted))
            }
        },
        dismissButton = { TextButton(onClick = { model.closeAddProvider() }, modifier = Modifier.testTag("add-provider:cancel")) { Text("Cancel") } },
        confirmButton = {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                TextButton(enabled = f.canSubmit, onClick = { model.submitAddProvider(thenTest = true) }, modifier = Modifier.testTag("add-provider:test")) { Text("Test") }
                TextButton(
                    enabled = f.canSubmit || f.added,
                    onClick = { if (f.added) model.closeAddProvider() else model.submitAddProvider(thenTest = false) },
                    modifier = Modifier.testTag("add-provider:save"),
                ) { Text("Save") }
            }
        },
    )
}
