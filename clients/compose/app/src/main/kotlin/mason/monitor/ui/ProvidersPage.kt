// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.TooltipArea
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.focusable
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
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.input.pointer.PointerIcon
import androidx.compose.ui.input.pointer.pointerHoverIcon
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.layout.layoutId
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.zIndex
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import kotlin.math.roundToInt
import mason.monitor.*
import mason.v1.ProviderStatus

/**
 * The Providers screen: the spend policy, one card per account in the owner's priority order
 * (drag a card by its handle to reorder), a + to add one, and the tasks waiting at a provider limit.
 */
@Composable
fun ProvidersPage(model: MonitorModel) {
    val theme = LocalTheme.current
    LaunchedEffect(Unit) { model.refreshProviders() }
    FollowProviderLive(model)
    val statuses = model.usage?.providers.orEmpty()
    val ordered = remember(statuses) { ProviderCards.ordered(statuses) }
    val waits = ProviderCards.waits(model.sidebar?.sections.orEmpty().flatMap { it.rows })
    val drag = remember { ProviderDragState() }
    // An order just sent is shown until the daemon's next list of cards arrives.
    LaunchedEffect(statuses) { drag.pending = null }
    val cards = ProviderDragState.shown(ordered, drag.pending)
    Scrolling(model) {
        ProvidersHeader(model, cards.size)
        waits.forEach { ProviderWaitView(model, it) }
        cards.filter { it.movedText.isNotEmpty() }.forEach {
            Text(it.movedText, style = theme.body(color = theme.attention), modifier = Modifier.testTag("providers:moved:${it.name}"))
        }
        BoxWithConstraints(Modifier.fillMaxWidth()) {
            val wide = maxWidth >= ProviderCardLayout.compactBelowDp.dp
            ProviderCardsFlow(model, cards, statuses, wide, drag)
        }
        if (cards.isEmpty()) Text("No providers yet. Press + to add one.", style = theme.body(color = theme.muted))
        model.providerNotice?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("providers:notice")) }
        model.usage?.note?.let { Text(it, style = theme.body(color = theme.muted)) }
        SessionTotalLine(model)
    }
    model.addProvider?.let { AddProviderDialog(model, it) }
    if (model.providerSettingsOpen) ProviderSettingsDialog(model)
}

/** The title, the drag hint and the page's controls; they wrap onto more lines when narrow. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ProvidersHeader(model: MonitorModel, cardCount: Int) {
    val theme = LocalTheme.current
    FlowRow(
        horizontalArrangement = Arrangement.spacedBy(theme.spacing),
        verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Text("LLM Providers", style = theme.title(), modifier = Modifier.align(Alignment.CenterVertically))
        if (model.canAct && cardCount >= 2) {
            Text(
                "Drag cards to change their priority", style = theme.small(),
                modifier = Modifier.align(Alignment.CenterVertically).testTag("providers:drag-hint"),
            )
        }
        Spacer(Modifier.weight(1f))
        if (model.providerPolicy.isNotEmpty()) {
            Box(Modifier.align(Alignment.CenterVertically)) {
                HoverHelp(ProviderPolicy.help(model.providerPolicy)) {
                    Text(ProviderPolicy.header(model.providerPolicy), style = theme.body(), modifier = Modifier.testTag("providers:policy"))
                }
            }
            if (model.canAct) Box(Modifier.align(Alignment.CenterVertically)) {
                HoverHelp(ProviderPolicy.switchHelp(model.providerPolicy)) {
                    Pill(ProviderPolicy.switchLabel(model.providerPolicy), modifier = Modifier.testTag("providers:policy-switch")) {
                        model.switchProviderPolicy(ProviderCards.otherPolicy(model.providerPolicy))
                    }
                }
            }
        }
        if (model.providerRouting.isNotEmpty()) {
            Row(
                Modifier.align(Alignment.CenterVertically),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing),
            ) { RoutingPicker(model) }
        }
        if (model.canAct) {
            Box(Modifier.align(Alignment.CenterVertically)) {
                Pill("+", modifier = Modifier.testTag("providers:add")) { model.openAddProvider() }
            }
            Box(Modifier.align(Alignment.CenterVertically)) {
                Pill("⚙", modifier = Modifier.testTag("providers:settings")) { model.openProviderSettings() }
            }
        }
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
private fun ProviderWaitView(model: MonitorModel, w: ProviderWaitRow) {
    val theme = LocalTheme.current
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        Column(Modifier.weight(1f)) {
            LinkedText(model, "#${w.task} ${w.title}", theme.body(), Modifier.testTag("providers:wait:${w.task}"))
            Text(w.text, style = theme.small(color = theme.attention))
            val refusal = model.moveRefusals[w.task]?.takeIf { it.isNotEmpty() } ?: w.refusal.takeIf { !w.canMove && it.isNotEmpty() }
            if (refusal != null) {
                Text(refusal, style = theme.small(color = theme.attention), modifier = Modifier.testTag("providers:move-refusal:${w.task}"))
            }
        }
        if (model.canAct) {
            Pill(w.moveLabel, enabled = w.canMove, modifier = Modifier.testTag("providers:move:${w.task}")) { model.moveToAnotherProvider(w.task) }
        }
    }
}

/**
 * The card being dragged (task 2260): its place in the order, the slot it would land in, where the
 * card's top-left and the pointer were (in the cards' coordinates) when the drag began, and how far
 * the pointer has moved since.
 */
internal data class ProviderDrag(
    val name: String, val from: Int, val to: Int,
    val origin: Offset, val grab: Offset, val moved: Offset = Offset.Zero,
) {
    /** The pointer, in the cards' coordinates. */
    val pointer: Offset get() = grab + moved
}

/** A slot of the cards' layout, its strip included: left, top, width and height in pixels. */
internal data class ProviderSlot(val x: Int, val y: Int, val width: Int, val height: Int) {
    fun bounds() = CardBounds(x.toFloat(), y.toFloat(), (x + width).toFloat(), (y + height).toFloat())
}

/**
 * The slots of cards [heights] tall (in slot order) laid out [columns] to a row, each [width] wide with
 * a strip [strip] tall above it, [gapX] apart in a row and [gapY] between rows. A row is as tall as
 * its tallest slot. The wide window gets rows of fixed-width cards, the narrow one a single column.
 */
internal fun providerSlots(heights: List<Int>, columns: Int, width: Int, gapX: Int, gapY: Int, strip: Int): List<ProviderSlot> {
    val n = maxOf(1, columns)
    val out = ArrayList<ProviderSlot>(heights.size)
    var y = 0
    heights.chunked(n).forEach { row ->
        val rowHeight = row.maxOf { it + strip }
        row.forEachIndexed { c, _ -> out += ProviderSlot(c * (width + gapX), y, width, rowHeight) }
        y += rowHeight + gapY
    }
    return out
}

/** The drag of one card on the Providers page, the order just sent, and the frames the drag is tested against. */
internal class ProviderDragState {
    var drag by mutableStateOf<ProviderDrag?>(null)
    var pending by mutableStateOf<List<String>?>(null)
    /** The slots with the strips shown and the order not yet changed; the layout writes them during a drag. */
    var slots: List<CardBounds> = emptyList()
    var container: LayoutCoordinates? = null
    val cards = HashMap<String, LayoutCoordinates>()

    /** A drag on [name]'s handle began at [at] in [handle]'s coordinates. */
    fun start(name: String, handle: LayoutCoordinates, at: Offset, names: List<String>) {
        val box = container ?: return
        val card = cards[name] ?: return
        val from = names.indexOf(name)
        if (from < 0 || !box.isAttached || !card.isAttached || !handle.isAttached) return
        slots = emptyList()
        drag = ProviderDrag(name, from, from, box.localPositionOf(card, Offset.Zero), box.localPositionOf(handle, at))
    }

    /** The pointer moved [by]: the card follows it, and the landing slot comes from the pointer against the slots. */
    fun move(name: String, by: Offset) {
        val d = drag?.takeIf { it.name == name } ?: return
        val moved = d.moved + by
        val p = d.grab + moved
        drag = d.copy(moved = moved, to = ProviderOrder.dropIndex(slots, CardPoint(p.x, p.y), d.from))
    }

    /** The drag on [name] ended: the new order when it changed, else null. */
    fun end(name: String, names: List<String>): List<String>? {
        val d = drag?.takeIf { it.name == name } ?: return null
        drag = null
        val next = ProviderCards.move(names, d.from, d.to)
        return next.takeIf { it != names }
    }

    /** Esc, or a gesture the system cancels: the card goes back and nothing changes. */
    fun cancel() { drag = null }

    companion object {
        /** [ordered] in the order just sent while one is [pending] for the same cards. */
        fun shown(ordered: List<ProviderCard>, pending: List<String>?): List<ProviderCard> {
            if (pending == null || pending.toSet() != ordered.map { it.name }.toSet()) return ordered
            val byName = ordered.associateBy { it.name }
            return pending.mapNotNull { byName[it] }
        }
    }
}

/**
 * The cards in slot order: rows on a wide window, one column on a narrow one. While a card is dragged
 * every slot gets a strip above it, the dragged card follows the pointer above the others, a dotted
 * placeholder of its size holds the slot it would land in, and the other cards slide to open it.
 */
@Composable
private fun ProviderCardsFlow(
    model: MonitorModel, cards: List<ProviderCard>, statuses: List<ProviderStatus>, wide: Boolean, state: ProviderDragState,
) {
    val theme = LocalTheme.current
    val density = LocalDensity.current
    val names = cards.map { it.name }
    val currentNames by rememberUpdatedState(names)
    val d = state.drag
    val focus = remember { FocusRequester() }
    LaunchedEffect(d != null) { if (d != null) runCatching { focus.requestFocus() } }
    val cardWidth = with(density) { ProviderCardLayout.widthDp.dp.roundToPx() }
    val gapX = with(density) { (if (wide) theme.spacingLarge else theme.spacing).roundToPx() }
    val gapY = gapX
    val stripHeight = with(density) { 24.dp.roundToPx() }
    Layout(
        content = {
            cards.forEachIndexed { i, c ->
                key(c.name) {
                    Box(
                        Modifier.layoutId(c.name).animatePlacement(d?.name != c.name)
                            .onGloballyPositioned { state.cards[c.name] = it }
                            .zIndex(if (d?.name == c.name) 1f else 0f),
                    ) {
                        ProviderCardView(
                            model, c, i, statuses.firstOrNull { it.name == c.name },
                            dragging = d?.name == c.name,
                            onDragStart = { coords, at -> state.start(c.name, coords, at, currentNames) },
                            onDrag = { by -> state.move(c.name, by) },
                            onDragEnd = { state.end(c.name, currentNames)?.let { next -> state.pending = next; model.orderProviders(next) } },
                            onDragCancel = { state.cancel() },
                        )
                    }
                }
            }
            if (d != null) {
                cards.indices.forEach { i -> key("strip:$i") { DropStrip(i, d, Modifier.layoutId("strip:$i").animatePlacement(true)) } }
                key("placeholder") { ProviderPlaceholder(Modifier.layoutId("placeholder").animatePlacement(true)) }
            }
        },
        modifier = Modifier.fillMaxWidth().testTag("providers:cards")
            .onGloballyPositioned { state.container = it }
            .focusRequester(focus)
            .onPreviewKeyEvent {
                if (it.key == Key.Escape && it.type == KeyEventType.KeyDown && state.drag != null) { state.cancel(); true } else false
            }
            .focusable(enabled = d != null),
    ) { measurables, constraints ->
        val maxW = constraints.maxWidth
        val w = if (wide) minOf(cardWidth, maxW) else maxW
        val columns = if (wide) maxOf(1, (maxW + gapX) / (w + gapX)) else 1
        val byId = measurables.associateBy { it.layoutId }
        val placed = names.associateWith { n -> byId[n]!!.measure(Constraints.fixedWidth(w)) }
        val heights = names.map { placed.getValue(it).height }
        val strip = if (d != null) stripHeight else 0
        val order = if (d != null) ProviderCards.move(names, d.from, d.to) else names
        if (d != null) state.slots = providerSlots(heights, columns, w, gapX, gapY, strip).map { it.bounds() }
        val slots = providerSlots(order.map { placed.getValue(it).height }, columns, w, gapX, gapY, strip)
        val strips = if (d != null) names.indices.map { i -> byId["strip:$i"]?.measure(Constraints.fixed(w, strip)) } else emptyList()
        val dragged = d?.let { placed[it.name] }
        val holder = if (d != null && dragged != null) byId["placeholder"]?.measure(Constraints.fixed(dragged.width, dragged.height)) else null
        val height = slots.maxOfOrNull { it.y + it.height } ?: 0
        layout(maxW, height) {
            order.forEachIndexed { s, n ->
                val slot = slots[s]
                if (d != null && n == d.name) holder?.place(slot.x, slot.y + strip) else placed.getValue(n).place(slot.x, slot.y + strip)
                strips.getOrNull(s)?.place(slot.x, slot.y)
            }
            if (d != null && dragged != null) {
                val at = d.origin + d.moved
                dragged.place(IntOffset(at.x.roundToInt(), at.y.roundToInt()), zIndex = 1f)
            }
        }
    }
}

/** The strip above a slot while a card is dragged: green above the landing slot, with the drop's label in white once it moves. */
@Composable
private fun DropStrip(index: Int, d: ProviderDrag, modifier: Modifier) {
    val theme = LocalTheme.current
    val s = ProviderOrder.stripState(index, d.from, d.to)
    Box(
        modifier.testTag("providers:strip:$index").semantics(mergeDescendants = true) {}
            .background(if (s.highlighted) theme.ok else theme.border.copy(alpha = 0.35f), RoundedCornerShape(theme.radius)),
        contentAlignment = Alignment.Center,
    ) {
        s.text?.let { Text(it, style = theme.small(FontWeight.SemiBold, Color.White)) }
    }
}

/** The empty slot the dragged card will land in: a dotted outline of the card's size. */
@Composable
private fun ProviderPlaceholder(modifier: Modifier) {
    val theme = LocalTheme.current
    Box(
        modifier.testTag("providers:placeholder").drawBehind {
            val r = theme.radius.toPx()
            drawRoundRect(
                color = theme.muted, cornerRadius = CornerRadius(r, r),
                style = Stroke(width = 2.dp.toPx(), pathEffect = PathEffect.dashPathEffect(floatArrayOf(6.dp.toPx(), 4.dp.toPx()))),
            )
        },
    )
}

/**
 * One account's card. The ≡ handle in its top-left corner is the only place a drag starts; it is
 * shown only to an owner who can act. Every text wraps; the card grows taller as needed.
 */
@Composable
private fun ProviderCardView(
    model: MonitorModel, card: ProviderCard, index: Int, status: ProviderStatus?, dragging: Boolean,
    onDragStart: (LayoutCoordinates, Offset) -> Unit, onDrag: (Offset) -> Unit, onDragEnd: () -> Unit, onDragCancel: () -> Unit,
) {
    val theme = LocalTheme.current
    var expanded by remember { mutableStateOf(false) }
    val level = status?.level.orEmpty()
    val band = when (ProviderLevels.tone(level)) {
        LevelTone.OK -> theme.ok
        LevelTone.WARN, LevelTone.BAD -> theme.attention
        LevelTone.MUTED -> theme.muted
    }
    val start by rememberUpdatedState(onDragStart)
    val step by rememberUpdatedState(onDrag)
    val end by rememberUpdatedState(onDragEnd)
    val cancel by rememberUpdatedState(onDragCancel)
    val shape = RoundedCornerShape(theme.radius)
    Column(
        Modifier.fillMaxWidth()
            .then(if (dragging) Modifier.shadow(8.dp, shape) else Modifier)
            .background(theme.surface, shape)
            .testTag("provider-card:${card.name}"),
    ) {
        Box(Modifier.fillMaxWidth().height(4.dp).background(band).testTag("providers:band:${card.name}"))
        Column(Modifier.padding(theme.spacing), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                if (model.canAct) {
                    var handle by remember { mutableStateOf<LayoutCoordinates?>(null) }
                    Text(
                        "≡", style = theme.title(color = theme.muted),
                        modifier = Modifier.testTag("providers:handle:${card.name}")
                            .pointerHoverIcon(PointerIcon.Hand)
                            .onGloballyPositioned { handle = it }
                            .pointerInput(card.name) {
                                detectDragGestures(
                                    onDragStart = { at -> handle?.let { start(it, at) } },
                                    onDragEnd = { end() },
                                    onDragCancel = { cancel() },
                                ) { change, amount ->
                                    change.consume()
                                    step(amount)
                                }
                            },
                    )
                }
                Text(
                    ProviderOrder.label(index), style = theme.small(FontWeight.SemiBold, theme.accent),
                    modifier = Modifier.testTag("providers:order:${card.name}"),
                )
            }
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                Text(
                    (if (status != null) ProviderUsage.heading(status) else card.name),
                    style = theme.body(), fontWeight = FontWeight.SemiBold,
                    modifier = Modifier.weight(1f).testTag("providers:heading:${card.name}"),
                )
                Text(ProviderLevels.symbol(level), style = theme.body(color = band), modifier = Modifier.testTag("providers:level:${card.name}"))
                if (model.canAct) HeaderPause(model, card)
            }
            // A paced card's level text is the pacing sentence itself, shown on the line below.
            if (status != null && status.level_text.isNotEmpty() && !card.paced) Text(status.level_text, style = theme.small())
            if (model.canAct) ServerRow(model, card)
            AvailabilityLine(model, card)
            if (status != null) CardFigures(model, card, status)
            Text("${card.adapterModel} · ${card.priceCategory}", style = theme.small())
            Text(card.tierSpeed, style = theme.small(color = theme.muted))
            if (card.measured.isNotEmpty()) Text("measured: ${card.measured}", style = theme.small(color = theme.muted))
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text(card.sessions, style = theme.small(color = theme.muted))
                val limit = model.usage?.providers?.firstOrNull { it.name == card.name }?.sessions_limit?.toInt() ?: 0
                Pill("−", enabled = model.canAct && limit > 0, modifier = Modifier.testTag("providers:sessions:decrease:${card.name}")) { model.stepProviderSessionLimit(card.name, -1) }
                Text("$limit", style = theme.body(), modifier = Modifier.testTag("providers:sessions:${card.name}"))
                Pill("+", enabled = model.canAct, modifier = Modifier.testTag("providers:sessions:increase:${card.name}")) { model.stepProviderSessionLimit(card.name, 1) }
            }
            if (status != null) ServingList(model, card.name, status)
            if (status != null) {
                Pill(if (expanded) "Hide usage details" else "Usage details", modifier = Modifier.testTag("providers:details:${card.name}")) { expanded = !expanded }
                Disclosure(expanded) { UsageAccount(status, local = card.local || model.providerLive.slot(card.name).value != null) }
            }
        }
    }
}

// The parts of a card that depend on whether the owner can stop its server. Like [CardFigures], each
// reads the account's live slot itself, so a live answer redraws them and not the whole card.

/** Pause in the card's top-right corner, for an account whose server MASON cannot control. */
@Composable
private fun HeaderPause(model: MonitorModel, card: ProviderCard) {
    if (model.providerLive.slot(card.name).value?.can_control != true) PauseButton(model, card)
}

@Composable
private fun PauseButton(model: MonitorModel, card: ProviderCard) {
    NamedPill(model, "provider", card.name, if (card.paused) "Resume" else "Pause", modifier = Modifier.testTag("providers:pause:${card.name}")) {
        if (card.paused) model.resumeProvider(card.name) else model.pauseProvider(card.name)
    }
}

/** The server button next to Pause, on a row of their own so both fit the narrowest card. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ServerRow(model: MonitorModel, card: ProviderCard) {
    val row = model.providerLive.slot(card.name).value
    if (row?.can_control != true) return
    val theme = LocalTheme.current
    var asking by remember { mutableStateOf<ProviderServerControl.Ask?>(null) }
    FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        ProviderServerControl.of(row, model.canAct)?.let { control ->
            val pending = model.pendingNamed(PendingCommand.SERVER_KIND, card.name)
            Column {
                val button = @Composable {
                    Pill(
                        pending?.label ?: control.title, modifier = Modifier.testTag("providers:server:${card.name}"),
                        enabled = pending == null && control.action != null, working = pending?.stage == PendingStage.SENDING,
                    ) {
                        when (control.action) {
                            ProviderServerControl.Action.STOP -> if (control.ask != null) asking = control.ask else model.stopProviderServer(card.name)
                            ProviderServerControl.Action.START -> model.startProviderServer(card.name)
                            ProviderServerControl.Action.KEEP_RUNNING -> model.keepProviderServer(card.name)
                            null -> {}
                        }
                    }
                }
                val help = control.help
                if (help != null) HoverHelp(help, button) else button()
                model.namedError(PendingCommand.SERVER_KIND, card.name)?.let {
                    Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("providers:server-error:${card.name}"))
                }
            }
        }
        HoverHelp(ProviderServerControl.PAUSE_HELP) { PauseButton(model, card) }
    }
    asking?.let { ask ->
        StopServerDialog(card.name, ask, dismiss = { asking = null }) { now ->
            asking = null
            model.stopProviderServer(card.name, now)
        }
    }
}

/** What "Stop server" asks while sessions are running. Waiting for them has the focus: it is the default. */
@Composable
private fun StopServerDialog(name: String, ask: ProviderServerControl.Ask, dismiss: () -> Unit, stop: (now: Boolean) -> Unit) {
    val focus = remember { FocusRequester() }
    AlertDialog(
        onDismissRequest = dismiss,
        text = { Text(ask.question, modifier = Modifier.testTag("providers:server-ask:$name")) },
        confirmButton = {
            Button(onClick = { stop(false) }, modifier = Modifier.focusRequester(focus).testTag("providers:server-ask-finished:$name")) { Text(ask.whenFinished) }
            // Here, not above: the dialog composes its buttons apart, and focus needs the button to be there.
            LaunchedEffect(Unit) { focus.requestFocus() }
        },
        dismissButton = {
            OutlinedButton(onClick = { stop(true) }, modifier = Modifier.testTag("providers:server-ask-now:$name")) { Text(ProviderServerControl.Ask.NOW) }
            OutlinedButton(onClick = dismiss, modifier = Modifier.testTag("providers:server-ask-cancel:$name")) { Text(ProviderServerControl.Ask.CANCEL) }
        },
    )
}

/** Whether the account takes a session now. A server the owner stopped is not drawn as a fault. */
@Composable
private fun AvailabilityLine(model: MonitorModel, card: ProviderCard) {
    val theme = LocalTheme.current
    val color = when {
        ProviderServerControl.ownerStopped(model.providerLive.slot(card.name).value) -> theme.text
        card.availability == ProviderAvailability.ACCEPTING && !card.paced -> theme.ok
        else -> theme.attention
    }
    Text(card.availabilityText, style = theme.body(color = color), modifier = Modifier.testTag("providers:availability:${card.name}"))
}

/**
 * The middle of an account's card: its usage, or for a local model its live figures. It is the only
 * part that reads the account's live slot, so an answer redraws only the local cards' figures.
 */
@Composable
private fun CardFigures(model: MonitorModel, card: ProviderCard, p: ProviderStatus) {
    val theme = LocalTheme.current
    val row = model.providerLive.slot(card.name).value
    if (!card.local && row == null) { CardUsage(card, p); return }
    if (row != null) {
        val labels = model.usage?.providers.orEmpty().associate { it.name to ProviderUsage.heading(it) }
        ProviderLiveBlock(card.name, ProviderLiveLines.of(row, labels))
    }
    ProviderUsage.weekLine(p).takeIf { it.isNotEmpty() }?.let {
        Text(it, style = theme.small(), modifier = Modifier.testTag("providers:live-tokens:${card.name}"))
    }
}

/** The usage a card shows without a disclosure: windows as bars, tokens, money left, extra cost, age. */
@Composable
private fun CardUsage(card: ProviderCard, p: ProviderStatus) {
    val theme = LocalTheme.current
    ProviderUsage.windows(p).forEach { w ->
        Column(Modifier.testTag("providers:window:${card.name}:${w.id}")) {
            Text(listOf(w.label, w.used, w.left).filter { it.isNotEmpty() }.joinToString(" · "), style = theme.small(color = if (w.lastKnown) theme.muted else theme.text))
            w.fraction?.let {
                androidx.compose.material3.LinearProgressIndicator(
                    progress = { it }, color = if (it >= 0.9f) theme.attention else theme.accent,
                    modifier = Modifier.fillMaxWidth().height(4.dp),
                )
            }
            if (w.reset.isNotEmpty()) Text(w.reset, style = theme.small(color = theme.muted))
            if (w.lastKnown && w.age.isNotEmpty()) Text(w.age, style = theme.small(color = theme.muted))
            if (w.runsOut.isNotEmpty()) Text(w.runsOut, style = theme.small(color = providerToneColor(theme, w.tone)))
        }
    }
    ProviderUsage.tokensLine(p).takeIf { it.isNotEmpty() }?.let { Text(it, style = theme.small()) }
    ProviderUsage.moneyLine(p).takeIf { it.isNotEmpty() }?.let { Text(it, style = theme.small(), modifier = Modifier.testTag("providers:money:${card.name}")) }
    ProviderUsage.extraLine(p).takeIf { it.isNotEmpty() }?.let {
        Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("providers:extra:${card.name}"))
    }
    ProviderUsage.ageLine(p).takeIf { it.isNotEmpty() }?.let { Text(it, style = theme.small(color = theme.muted)) }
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

/** The tasks this account serves now: each opens its task; those waiting at the gate are muted. Their text wraps. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun ServingList(model: MonitorModel, name: String, status: ProviderStatus) {
    val theme = LocalTheme.current
    val heading = ProviderServing.heading(status) ?: return
    val now = rememberDaemonNow(model)
    Text(heading, style = theme.small(), fontWeight = FontWeight.SemiBold, modifier = Modifier.testTag("providers:serving:$name"))
    ProviderServing.lines(status, now).forEach { l ->
        // A task waiting at the gate is drawn faded: admitted to this account, not running yet.
        val fade = if (l.waiting) Modifier.alpha(0.55f) else Modifier
        FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = fade.testTag("providers:serving:$name:${l.task}")) {
            ProviderTaskLink(l.link, theme.small()) { model.go(Page.Task(l.task)) }
            if (l.detail.isNotEmpty()) Text(l.detail, style = theme.small(color = theme.muted))
        }
    }
}

/** [Link] for a card: the same look, but the text wraps instead of ending in "…". The shared [Link] is unchanged. */
@Composable
private fun ProviderTaskLink(text: String, style: TextStyle, onClick: () -> Unit) {
    val theme = LocalTheme.current
    Text(text, style = theme.linked(style), modifier = Modifier.pointingHand().clickable(onClick = onClick))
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
