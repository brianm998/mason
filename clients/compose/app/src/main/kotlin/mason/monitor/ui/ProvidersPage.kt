// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.*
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
import mason.monitor.*
import mason.v1.ProviderStatus

/**
 * The Providers screen: the spend policy, one card per account in the owner's priority order
 * (drag the handle to reorder), a + to add one, and the tasks waiting at a provider limit.
 */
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
        cards.forEach { c ->
            ProviderCardView(model, c, statuses.firstOrNull { it.name == c.name }, cards.map { it.name }, heights)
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
        Text("Providers", style = theme.title(), modifier = Modifier.weight(1f))
        if (model.providerPolicy.isNotEmpty()) {
            Text("Policy: ${model.providerPolicy}", style = theme.body(), modifier = Modifier.testTag("providers:policy"))
            if (model.canAct) {
                Pill("Switch to ${ProviderCards.otherPolicy(model.providerPolicy)}", modifier = Modifier.testTag("providers:policy-switch")) {
                    model.switchProviderPolicy(ProviderCards.otherPolicy(model.providerPolicy))
                }
            }
        }
        if (model.canAct) Pill("+", modifier = Modifier.testTag("providers:add")) { model.openAddProvider() }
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

/** One account's card. The handle on its left drags it to a new place in the order. */
@Composable
private fun ProviderCardView(
    model: MonitorModel, card: ProviderCard, status: ProviderStatus?, names: List<String>, heights: MutableMap<String, Int>,
) {
    val theme = LocalTheme.current
    var expanded by remember { mutableStateOf(false) }
    var drag by remember { mutableStateOf(0f) }
    val currentNames by rememberUpdatedState(names)
    Column(
        Modifier.fillMaxWidth().background(theme.surface).padding(theme.spacing)
            .onSizeChanged { heights[card.name] = it.height }
            .testTag("provider-card:${card.name}"),
        verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
    ) {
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
                                val next = ProviderCards.move(ns, from, to)
                                if (next != ns) model.orderProviders(next)
                            },
                            onDragCancel = { drag = 0f },
                        ) { change, amount -> change.consume(); drag += amount.y }
                    },
                )
            }
            Text(card.name, style = theme.body(), fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
            if (card.costsExtra) {
                Text("costing extra", style = theme.small(color = theme.attention), modifier = Modifier.testTag("providers:extra:${card.name}"))
            }
            if (model.canAct) {
                Pill(if (card.paused) "Resume" else "Pause", modifier = Modifier.testTag("providers:pause:${card.name}")) {
                    if (card.paused) model.resumeProvider(card.name) else model.pauseProvider(card.name)
                }
            }
        }
        Text("${card.adapterModel} · ${card.priceCategory}", style = theme.body())
        Text(card.tierSpeed, style = theme.small(color = theme.muted))
        if (card.measured.isNotEmpty()) Text("measured: ${card.measured}", style = theme.small(color = theme.muted))
        Text(
            card.availabilityText,
            style = theme.body(color = if (card.availability == ProviderAvailability.ACCEPTING) theme.ok else theme.attention),
            modifier = Modifier.testTag("providers:availability:${card.name}"),
        )
        Text(card.sessions, style = theme.small(color = theme.muted))
        if (status != null) ServingList(model, card.name, status)
        if (status != null) {
            Pill(if (expanded) "Hide usage details" else "Usage details", modifier = Modifier.testTag("providers:details:${card.name}")) { expanded = !expanded }
            if (expanded) UsageAccount(status)
        }
    }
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
