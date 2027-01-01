// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.TooltipArea
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathParser
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.waitForUpOrCancellation
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.clipPath
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.AnswerRequest
import mason.monitor.AttachmentSource
import mason.monitor.isChosen
import mason.monitor.askLandNowFromTask
import mason.monitor.CellFill
import mason.monitor.FailedPage
import mason.monitor.Format
import mason.monitor.MonitorModel
import mason.monitor.PendingCommand
import mason.monitor.PendingStage
import mason.monitor.RestartAsk
import mason.monitor.StandingApproval
import mason.monitor.StandingDuration
import mason.monitor.StandingRules
import mason.monitor.actionError
import mason.monitor.answerPendingLabel
import mason.monitor.cardRefusal
import mason.monitor.optionPendingLabel
import mason.monitor.isBusy
import mason.monitor.pendingCommand
import mason.monitor.pendingLabel
import mason.monitor.pendingNamed
import mason.monitor.namedError
import mason.monitor.countText
import mason.monitor.fill
import mason.monitor.isStale
import mason.monitor.spokenLabel
import mason.monitor.timeText
import mason.monitor.tokensCompact
import mason.v1.ProgressSource
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.text.style.TextOverflow
import mason.v1.CellState
import androidx.compose.foundation.focusable
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.input.key.Key
import androidx.compose.ui.input.key.KeyEventType
import androidx.compose.ui.input.key.isShiftPressed
import androidx.compose.ui.input.key.key
import androidx.compose.ui.input.key.onPreviewKeyEvent
import androidx.compose.ui.input.key.type
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.input.TextFieldValue
import mason.monitor.OpenSession
import mason.monitor.SessionOrigin
import mason.monitor.OwnerStepsRules
import mason.monitor.MultiSelection
import mason.monitor.OptionSelection
import mason.monitor.OtherKey
import mason.monitor.otherAnswer
import mason.monitor.otherBoxKey
import mason.v1.Approval
import mason.v1.ReviewView
import mason.monitor.quietLine
import mason.v1.ProposalInfo
import mason.v1.DecisionCard
import mason.v1.ProgressCell
import mason.v1.StateCount
import mason.v1.TaskRow
import java.awt.Toolkit
import java.awt.datatransfer.StringSelection

fun copyToClipboard(s: String) {
    runCatching { Toolkit.getDefaultToolkit().systemClipboard.setContents(StringSelection(s), null) }
}

/**
 * Progress cells (Part 17): filled means finished; hatched means waiting, labelled with what for;
 * empty means not started. A running cell with a real total (reported or counted) fills in
 * proportion to it; with only a typical total from past runs it fills the same way, lighter; with
 * neither it stays an outline. A percentage is never estimated. A step running past its typical
 * time, or quiet past its usual gap, turns amber, never red: slow is not broken.
 */
@Composable
fun ProgressCells(model: MonitorModel, cells: List<ProgressCell>, slow: Boolean = false) {
    val theme = LocalTheme.current
    val now = rememberDaemonNow(model)
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        cells.forEach { c ->
            val part = c.state == CellState.PART
            val tint = if ((slow || (part && c.isStale(now))) && part) theme.slow else theme.accent
            Cell(c.state, tint, theme.border, Modifier.size(theme.cell).semantics {
                contentDescription = c.spokenLabel
            }, if (part) c.fill else CellFill.Outline)
        }
    }
}

/** The daemon's time, re-read every second: the clock the "updated N s ago" text counts on. */
@Composable
fun rememberDaemonNow(model: MonitorModel): Long {
    var now by remember { mutableStateOf(model.daemonNow()) }
    LaunchedEffect(model) {
        while (true) {
            kotlinx.coroutines.delay(1000)
            now = model.daemonNow()
        }
    }
    return now
}

/**
 * One line for the running step: its count by the rule for numbers, its message cut to fit, and
 * how long ago it last moved. The time counts up on this device's clock between pushes (corrected
 * by the daemon's clock) and turns amber, with "no output for", past the step's usual gap. At a
 * narrow width the message is cut first. The ticking time is cleared from the accessibility tree:
 * it is not announced every second. [tint] (task #2221) is the text colour on a filled card.
 */
@Composable
fun ProgressLine(model: MonitorModel, cell: ProgressCell, tint: androidx.compose.ui.graphics.Color? = null) {
    val theme = LocalTheme.current
    val now = rememberDaemonNow(model)
    val stale = cell.isStale(now)
    val time = cell.timeText(now)
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("progress-line:${cell.step}")) {
        val count = cell.countText
        if (count.isNotEmpty()) Text(count, style = theme.small(color = tint ?: theme.text), maxLines = 1, softWrap = false)
        val tokens = cell.tokensCompact
        if (tokens.isNotEmpty()) {
            Text(tokens, style = theme.small(color = tint ?: theme.muted), maxLines = 1, softWrap = false,
                modifier = Modifier.testTag("progress-tokens:${cell.step}"))
        }
        if (cell.message.isNotEmpty()) {
            Text(cell.message, style = theme.small(color = tint ?: theme.muted), maxLines = 1, overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false))
        }
        if (time.isNotEmpty()) {
            Text(time, style = theme.small(color = if (stale) theme.slow else (tint ?: theme.muted)), maxLines = 1, softWrap = false,
                modifier = Modifier.clearAndSetSemantics { })
        }
    }
}

/**
 * The running step's whole record on the task page: count and time, sub-counts, message, the
 * agent's todo list with each item's status, the output figures, and where each number came from.
 */
@Composable
fun ProgressDetail(model: MonitorModel, cell: ProgressCell) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("progress:${cell.step}")) {
        ProgressLine(model, cell)
        if (cell.message.isNotEmpty()) Text(cell.message, style = theme.body())
        cell.subs.forEach { s ->
            Text("${s.name}: " + Format.countText(s.unit, s.done.toLong(), s.done_source, s.total.toLong(), s.total_source, 0), style = theme.body())
            s.jobs?.let { j ->
                Text(Format.jobsText(s.name, j), style = theme.body(color = if (j.failed > 0) theme.attention else theme.text))
            }
        }
        cell.todo.forEach { t ->
            val mark = when (t.status) { "done" -> "✓"; "doing" -> "▶"; else -> "○" }
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall),
                modifier = Modifier.semantics(mergeDescendants = true) { contentDescription = "${t.status}: ${t.text}" }) {
                Text(mark, style = theme.body())
                Text(t.text, style = theme.body(color = if (t.status == "pending") theme.muted else theme.text))
                Text(t.status, style = theme.small(color = theme.muted))
            }
        }
        if (cell.lines > 0 || cell.bytes > 0) {
            Text("output ${Format.group(cell.lines)} lines, ${Format.group(cell.bytes)} bytes", style = theme.small(color = theme.muted))
        }
        val figures = Format.tokensDetail(cell.tokens)
        if (figures.isNotEmpty()) {
            Text("tokens " + figures.joinToString(", "), style = theme.small(color = theme.muted),
                modifier = Modifier.testTag("progress-token-detail:${cell.step}"))
        }
        val sources = listOfNotNull(
            if (cell.done_source == ProgressSource.SOURCE_NONE) null else "count " + Format.sourceWords(cell.done_source, cell.history_samples),
            if (cell.total_source == ProgressSource.SOURCE_NONE) null else "total " + Format.sourceWords(cell.total_source, cell.history_samples),
        )
        if (sources.isNotEmpty()) Text(sources.joinToString("; "), style = theme.small(color = theme.muted))
    }
}

@Composable
fun Cell(state: CellState, tint: Color, border: Color, modifier: Modifier = Modifier, fill: CellFill = CellFill.Outline) {
    val grown = rememberGrowing(when {
        state == CellState.FILLED -> 1f
        state != CellState.PART -> 0f
        fill is CellFill.Proportional -> fill.fraction
        fill is CellFill.Typical -> fill.fraction
        else -> 0f
    })
    val motion = LocalMotion.current
    // To amber and back; keyed so that a change of theme does not blend.
    val blended = if (motion.normal == 0) null else key(LocalTheme.current.dark) {
        animateColorAsState(tint, motion.normalSpec(), label = "cell-tint")
    }
    Canvas(modifier) {
        val shade = blended?.value ?: tint
        val fraction = grown()
        val r = CornerRadius(2.dp.toPx())
        val stroke = Stroke(width = 1.dp.toPx())
        fun outline() = Path().apply { addRoundRect(androidx.compose.ui.geometry.RoundRect(0f, 0f, size.width, size.height, r)) }
        when {
            state == CellState.FILLED && fraction >= 1f -> drawRoundRect(shade, cornerRadius = r)
            // A cell on its way to filled is drawn like a running one.
            state == CellState.PART || state == CellState.FILLED -> {
                drawRoundRect(shade, cornerRadius = r, style = stroke)
                // Lighter than a real count for a typical total: that is not a measured one.
                val color = if (state == CellState.PART && fill is CellFill.Typical) shade.copy(alpha = 0.4f) else shade
                if (state == CellState.FILLED || fill != CellFill.Outline) {
                    clipPath(outline()) { drawRect(color, size = Size(size.width * fraction, size.height)) }
                }
            }
            state == CellState.HATCHED -> {
                drawRoundRect(shade, cornerRadius = r, style = stroke)
                clipPath(outline()) {
                    var x = -size.height
                    while (x < size.width) {
                        drawLine(shade, Offset(x, size.height), Offset(x + size.height, 0f), strokeWidth = 1.dp.toPx())
                        x += 4.dp.toPx()
                    }
                }
            }
            else -> drawRoundRect(border, cornerRadius = r, style = stroke)
        }
    }
}

/**
 * The colour of a tile's number: the attention colour when the state wants the owner, gray when
 * the count is zero, else the text colour. The dash shown while disconnected is plain text.
 */
fun tileCountColor(theme: Theme, count: Int, wants: Boolean, connected: Boolean): Color =
    if (wants) theme.attention else if (connected && count == 0) theme.muted else theme.text

/** The states whose tile fills red only while one of their tasks is shown. */
fun tileFillsOnlyWhenShown(state: String): Boolean = state == "proposed" || state == "needs_attention"

/**
 * A count tile: a large count over a one-line label, sized to its label so a narrow window
 * squeezes other text and never a tile or label; tinted when the state wants the owner;
 * a dash while disconnected.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun CountTile(model: MonitorModel, count: StateCount) {
    val theme = LocalTheme.current
    val wants = count.wants_you && model.connected
    // Proposed and stuck fill only while one of their tasks is the one shown; the rest fill
    // whenever they want the owner.
    val filled = wants && (!tileFillsOnlyWhenShown(count.state) || model.tileShowsCurrentTask(count))
    val label = model.tileLabel(count)
    val shape = RoundedCornerShape(theme.radius)
    TooltipArea(tooltip = {
        Text(model.tileTooltip(count), style = theme.small(color = theme.text), modifier = Modifier.background(theme.surface).padding(theme.spacing))
    }) {
        Box {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
            modifier = Modifier
                .height(theme.tileHeight)
                .widthIn(min = theme.tileMinWidth)
                .background(if (filled) theme.attentionTint else theme.surface, shape)
                .border(BorderStroke(1.dp, if (wants) theme.attention else theme.border), shape)
                .pointerInput(count.state) {
                    // Reveal on the first release; a second press within the AWT multi-click
                    // interval counts as a double. Nothing waits to tell them apart.
                    val interval = (java.awt.Toolkit.getDefaultToolkit().getDesktopProperty("awt.multiClickInterval") as? Int ?: 500).toLong()
                    var last = 0L
                    var clicks = 0
                    awaitEachGesture {
                        awaitFirstDown()
                        val now = System.currentTimeMillis()
                        clicks = if (now - last <= interval) clicks + 1 else 1
                        last = now
                        val up = waitForUpOrCancellation()
                        if (up != null) {
                            model.tileClicked(count.state, clicks)
                            if (clicks >= 2) clicks = 0
                        }
                    }
                }
                .testTag("tile:${count.state}")
                .semantics { contentDescription = "${model.tileCount(count)} $label" }
                .padding(horizontal = theme.spacing),
        ) {
            Text(model.tileCount(count), style = theme.count(tileCountColor(theme, count.count, wants, model.connected)), maxLines = 1)
            Text(label, style = theme.small(), maxLines = 1, softWrap = false)
        }
        // An overlay, not part of the layout: Part 17 sizes a tile by its label and text size
        // alone, so a count of any width and the icon never change it. Zero-size layout, drawn
        // outside the tile's top-left corner, and it takes no clicks.
        val out = with(androidx.compose.ui.platform.LocalDensity.current) { theme.spacingSmall.roundToPx() }
        StateIcon(
            count.state,
            Modifier.layout { measurable, constraints ->
                val placeable = measurable.measure(androidx.compose.ui.unit.Constraints())
                layout(0, 0) { placeable.place(-out, -out) }
            },
        )
        }
    }
}

@Composable
fun Pill(text: String, prominent: Boolean = false, modifier: Modifier = Modifier, enabled: Boolean = true, working: Boolean = false, badge: String? = null, onClick: () -> Unit) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    Row(
        modifier = modifier
            .background(if (prominent) theme.accent else theme.surface, shape)
            .border(BorderStroke(if (prominent) 0.dp else 1.dp, theme.border), shape)
            .clickable(enabled = enabled, onClick = onClick)
            .padding(horizontal = theme.spacing, vertical = theme.spacingSmall),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        if (working) androidx.compose.material3.CircularProgressIndicator(modifier = Modifier.size(12.dp), strokeWidth = 2.dp)
        if (badge != null) {
            Text(
                badge, style = theme.small(FontWeight.Bold, Color.White),
                modifier = Modifier.background(theme.attention, RoundedCornerShape(3.dp)).padding(horizontal = 4.dp).testTag("option-badge"),
            )
        }
        Text(text, style = theme.body(if (prominent) FontWeight.SemiBold else FontWeight.Normal, if (prominent) Color.White else theme.text))
    }
}

/**
 * A pill for a command about a named target (a provider, device, setting): while pending it is disabled and says
 * what is happening ("Resuming…"); a refusal or timeout shows under it. Same rule as [PendingPill].
 */
@Composable
fun NamedPill(model: MonitorModel, kind: String, name: String, text: String, prominent: Boolean = false, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val p = model.pendingNamed(kind, name)
    Column {
        Pill(p?.label ?: text, prominent, modifier, enabled = p == null, working = p?.stage == PendingStage.SENDING, onClick = onClick)
        model.namedError(kind, name)?.let { Text(it, style = LocalTheme.current.small(), modifier = Modifier.testTag("pending-error:$kind:$name")) }
    }
}

/**
 * A pill for a command about [task]: while the command is pending it says what is happening
 * (a progress indicator while sent, the accepted label once masond said yes), and every control
 * for the task is disabled so a second click cannot send a second command (task #522).
 */
@Composable
fun PendingPill(model: MonitorModel, task: Long, action: String, text: String, prominent: Boolean = false, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val p = model.pendingCommand(task, action)
    Pill(p?.label ?: text, prominent, modifier, enabled = !model.isBusy(task), working = p?.stage == PendingStage.SENDING, onClick = onClick)
}

@Composable
fun CopyButton(label: String, value: String) {
    val theme = LocalTheme.current
    Row(
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(3.dp),
        modifier = Modifier.clickable { copyToClipboard(value) },
    ) {
        androidx.compose.material3.Icon(CopyIcons.copy, contentDescription = "Copy", tint = theme.muted, modifier = Modifier.size(14.dp))
        Text(label, style = theme.small())
    }
}

/** One labelled copy button on the task detail page. */
data class CopyTarget(val label: String, val value: String) {
    /** What the button reads: its label, or "Copied" for a moment after a click. */
    fun shown(copied: Boolean): String = if (copied) "Copied" else label

    companion object {
        /** Branch name then worktree, each only when the daemon sent a value. */
        fun detail(branch: String, worktree: String): List<CopyTarget> = buildList {
            if (branch.isNotEmpty()) add(CopyTarget("Copy branch name", branch))
            if (worktree.isNotEmpty()) add(CopyTarget("Copy worktree", worktree))
        }
    }
}

/** A bordered, labelled button that copies its value and says "Copied" for a moment. */
@Composable
fun CopyValueButton(target: CopyTarget, copy: (String) -> Unit) {
    val theme = LocalTheme.current
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            kotlinx.coroutines.delay(1500)
            copied = false
        }
    }
    val shape = RoundedCornerShape(theme.radius)
    Row(
        modifier = Modifier
            .testTag("copy:${target.label}")
            .border(BorderStroke(1.dp, theme.border), shape)
            .clickable { copy(target.value); copied = true }
            .padding(horizontal = theme.spacing, vertical = theme.spacingSmall),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text("⧉ ${target.shown(copied)}", style = theme.small())
    }
}

/**
 * The decision card (Part 10): the ask, why only the owner can settle it, 2 to 4 options
 * with one recommended, "Other" with a text box, and the evidence. An answer carries the
 * card's hash, so a late click on a stale card is refused.
 */
@OptIn(androidx.compose.ui.ExperimentalComposeUiApi::class)
@Composable
fun DecisionCardView(model: MonitorModel, task: Long, card: DecisionCard) {
    val theme = LocalTheme.current
    var other by remember { mutableStateOf(TextFieldValue("")) }
    var context by remember { mutableStateOf(TextFieldValue("")) }
    var inOther by remember { mutableStateOf(false) }
    // Once picked, the selection starts on what was picked, not on the recommendation.
    val start = card.options.indices.firstOrNull { card.isChosen(it) }
        ?: card.options.indexOfFirst { it.recommended }.takeIf { it >= 0 }
    var selection by remember(card.hash, card.waiting) {
        mutableStateOf(OptionSelection.starting(card.options.size, start))
    }
    var multi by remember(card.hash) {
        mutableStateOf(MultiSelection.starting(card.options.size, card.options.indexOfFirst { it.recommended }.takeIf { it >= 0 }))
    }
    val shape = RoundedCornerShape(theme.radius)
    val focus = remember { FocusRequester() }
    fun sent() { context = TextFieldValue("") }
    /**
     * Send the answer, after any upload still running; [clear] empties what was sent. A refused answer,
     * or a failed upload, keeps the owner's words.
     */
    fun send(r: AnswerRequest, clear: () -> Unit = ::sent) {
        val hash = card.hash
        model.attachments.whenIdle(task) {
            if (model.answer(task, r, hash)) {
                model.attachments.cardAnswered(task)
                clear()
            }
        }
    }
    fun attach(sources: List<AttachmentSource>) = model.attachments.attach(task, sources, fromCard = true)
    fun sendOther() {
        val r = AnswerRequest.other(other.text, context.text) ?: return
        send(r) {
            other = TextFieldValue("")
            sent()
        }
    }
    /** Return (or a click) on the selected option, sent with the context field's text. */
    fun sendSelected(): Boolean {
        val a = (if (card.multi_select) multi.answer else selection.answer) ?: return false
        if (!card.multi_select) {
            val i = selection.index
            // The chosen option is already the answer.
            if (i != null && card.isChosen(i)) return false
            if (i != null && model.openInstructions(task, card, i)) return true
        }
        send(AnswerRequest.multi(a, context.text))
        return true
    }
    Column(
        verticalArrangement = Arrangement.spacedBy(theme.spacing),
        modifier = Modifier.fillMaxWidth()
            .background(if (card.waiting != null) theme.surface else theme.attentionTint, shape)
            .border(BorderStroke(1.dp, if (card.waiting != null) theme.border else theme.attention), shape)
            .padding(theme.spacingLarge)
            .attachmentInput(model.canAttach) { attach(it) }
            // Arrow keys move the selection and Return answers with it, as in Claude Code's prompts.
            .focusRequester(focus)
            .focusable()
            .onPreviewKeyEvent { e ->
                if (!model.canAct || e.type != KeyEventType.KeyDown) return@onPreviewKeyEvent false
                when (e.key) {
                    Key.DirectionDown -> { if (card.multi_select) multi = multi.down() else selection = selection.down(); true }
                    Key.DirectionUp -> { if (card.multi_select) multi = multi.up() else selection = selection.up(); true }
                    Key.Spacebar -> if (card.multi_select) { multi = multi.toggle(); true } else false
                    // Shift-Enter and Enter in the Other box belong to that box.
                    Key.Enter, Key.NumPadEnter -> if (e.isShiftPressed || inOther) false else sendSelected()
                    else -> false
                }
            }
            .testTag("card:$task"),
    ) {
        Row(verticalAlignment = Alignment.Top, horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            StateIcon(if (card.waiting != null) "queued" else "needs_attention")
            LinkedText(model, card.ask, theme.title())
        }
        if (card.why.isNotEmpty()) LinkedText(model, card.why, theme.body(color = theme.muted))
        card.waiting?.let { w ->
            // "Option 1 chosen, waits for #4554 to land", with the task linked, and the way out of it.
            LinkedText(model, w.text, theme.body(FontWeight.SemiBold), Modifier.testTag("card:$task:waiting"))
            if (model.canAct) {
                Text("To change your mind, pick another option or stop waiting.", style = theme.small(color = theme.muted))
                val dropping = model.pendingCommand(task, "answer")?.takeIf { it.answerText == PendingCommand.DROP_WAIT_TEXT }
                Pill(
                    dropping?.label ?: "Stop waiting",
                    enabled = !model.isBusy(task), working = dropping != null,
                    modifier = Modifier.testTag("card:$task:drop-wait"),
                ) { model.dropWait(task) }
            }
        }
        Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            OwnerStepsRules.cardPreface(card)?.let {
                Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("card:$task:owner-preface"))
            }
            card.options.forEachIndexed { i, o ->
                val needs = OwnerStepsRules.marker(o)
                val first = "${i + 1}.  ${o.label}${if (needs != null) "   $needs" else ""}${if (o.recommended) "   recommended" else ""}"
                val hint = OwnerStepsRules.hint(o)
                val label = if (hint == null) first else
                    first + "\n" + hint + (OwnerStepsRules.preview(o)?.let { "\n$it" } ?: "")
                if (card.isChosen(i)) {
                    // What was picked: shown as chosen, not offered again.
                    Row(
                        modifier = Modifier.fillMaxWidth().background(theme.accent, shape)
                            .padding(horizontal = theme.spacing, vertical = theme.spacingSmall)
                            .testTag("card:$task:option:${i + 1}"),
                    ) {
                        Text("$label   chosen", style = theme.body(FontWeight.SemiBold, Color.White))
                    }
                } else if (model.canAct && card.multi_select) {
                    // Several answers: a checkbox per option; Send sends the checked ones.
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.fillMaxWidth()
                            .border(BorderStroke(if (multi.index == i) 2.dp else 0.dp, theme.text), shape)
                            .clickable { multi = multi.toggle(i) }
                            .testTag("card:$task:option:${i + 1}"),
                    ) {
                        androidx.compose.material3.Checkbox(checked = i in multi.checked, onCheckedChange = { multi = multi.toggle(i) })
                        Text(label, style = theme.body())
                    }
                } else if (model.canAct) {
                    val optionPending = model.optionPendingLabel(task, i)
                    Pill(
                        if (optionPending != null) "${i + 1}.  $optionPending" else label,
                        prominent = o.recommended && card.waiting == null,
                        working = optionPending != null,
                        badge = OwnerStepsRules.youDoThisBadge(o),
                        modifier = Modifier.fillMaxWidth()
                            .border(
                                if (selection.index == i) BorderStroke(2.dp, theme.text)
                                else if (OwnerStepsRules.ownerActs(o)) BorderStroke(1.5.dp, theme.attention)
                                else BorderStroke(0.dp, theme.text),
                                shape,
                            )
                            .semantics { contentDescription = OwnerStepsRules.accessibility(o) }
                            .testTag("card:$task:option:${i + 1}"),
                    ) {
                        // An option with owner steps opens the Instructions dialog; the answer is sent from there.
                        if (!model.openInstructions(task, card, i)) send(AnswerRequest.option(i, context.text))
                    }
                } else {
                    Text(label, style = theme.body())
                }
                OwnerStepsRules.continuesLine(o, null)?.let { Text(it, style = theme.small(color = theme.muted)) }
            }
            if (model.canAct && card.multi_select) {
                Pill("Send the checked options", modifier = Modifier.testTag("card:$task:send-checked")) {
                    sendSelected()
                }
            }
            if (model.canAct) {
                // Optional words that go with whichever answer is sent. Tab reaches it from the options;
                // Enter sends the selected option (the card's key handler), Shift-Enter starts a new line.
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.Top) {
                    androidx.compose.foundation.text.BasicTextField(
                        value = context,
                        onValueChange = { context = it },
                        textStyle = theme.body(),
                        singleLine = false,
                        decorationBox = { inner ->
                            Box(
                                Modifier.fillMaxWidth().background(theme.background, RoundedCornerShape(theme.radius))
                                    .border(1.dp, theme.border, RoundedCornerShape(theme.radius)).padding(theme.spacing),
                            ) {
                                if (context.text.isEmpty()) Text("Add context (optional)", style = theme.body(color = theme.muted))
                                inner()
                            }
                        },
                        modifier = Modifier.weight(1f)
                            .onPreviewKeyEvent { e ->
                                if (e.type == KeyEventType.KeyDown && (e.key == Key.Enter || e.key == Key.NumPadEnter)) {
                                    when (otherBoxKey(e.isShiftPressed)) {
                                        OtherKey.SEND -> { sendSelected(); true }
                                        OtherKey.NEWLINE -> {
                                            val t = context
                                            val text = t.text.replaceRange(t.selection.min, t.selection.max, "\n")
                                            context = TextFieldValue(text, TextRange(t.selection.min + 1))
                                            true
                                        }
                                    }
                                } else false
                            }
                            .testTag("card:$task:context"),
                    )
                    if (model.canAttach) AttachFileButton("card:$task:attach") { attach(it) }
                }
                if (model.canAttach) CardAttachments(model, task)
            }
            if (model.canAct) Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.Top) {
                // Multi-line: Enter sends, Shift-Enter starts a new line.
                androidx.compose.foundation.text.BasicTextField(
                    value = other,
                    onValueChange = { other = it },
                    textStyle = theme.body(),
                    singleLine = false,
                    decorationBox = { inner ->
                        Box(
                            Modifier.fillMaxWidth().background(theme.background, RoundedCornerShape(theme.radius))
                                .border(1.dp, theme.border, RoundedCornerShape(theme.radius)).padding(theme.spacing),
                        ) {
                            if (other.text.isEmpty()) Text("Other… (Enter sends, Shift-Enter for a new line)", style = theme.body(color = theme.muted))
                            inner()
                        }
                    },
                    modifier = Modifier.weight(1f)
                        .onFocusChanged { inOther = it.isFocused }
                        .onPreviewKeyEvent { e ->
                            if (e.type == KeyEventType.KeyDown && (e.key == Key.Enter || e.key == Key.NumPadEnter)) {
                                when (otherBoxKey(e.isShiftPressed)) {
                                    OtherKey.SEND -> { sendOther(); true }
                                    OtherKey.NEWLINE -> {
                                        val t = other
                                        val text = t.text.replaceRange(t.selection.min, t.selection.max, "\n")
                                        other = TextFieldValue(text, TextRange(t.selection.min + 1))
                                        true
                                    }
                                }
                            } else false
                        }
                        .testTag("card:$task:other"),
                )
                Pill(model.answerPendingLabel(task) ?: "Send", working = model.answerPendingLabel(task) != null, modifier = Modifier.testTag("card:$task:send")) { sendOther() }
            }
        }
        if (card.evidence.isNotEmpty()) {
            Column {
                card.evidence.forEach { Text("| $it", style = theme.mono()) }
            }
        }
        if (card.origin != "agent") {
            Text("This card was ${card.origin} because the agent's did not fit.", style = theme.small())
        }
        if (!model.canAct && model.connected) {
            Text("Only the owner can answer. You are connected as ${model.identity}.", style = theme.small(), modifier = Modifier.testTag("card:$task:not-owner"))
        }
        model.cardRefusal(task, card)?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("card:$task:refused")) }
        // The Instructions dialog of an option with owner steps (s1685), on the card it belongs to.
        if (model.instructions?.task == task) InstructionsDialog(model)
    }
}

/**
 * The owner's "approve protected file changes" for one task (#1714): on, a protected-only change
 * lands without waiting for the owner; a weakening (advisory scan) or unreadable one still waits.
 */
@Composable
fun ProtectedApprovalToggle(model: MonitorModel, task: Long, on: Boolean) {
    val theme = LocalTheme.current
    Row(verticalAlignment = Alignment.CenterVertically) {
        androidx.compose.material3.Checkbox(
            checked = on,
            onCheckedChange = { model.setProtectedApproval(task, it) },
            modifier = Modifier.testTag("detail:$task:approve-protected"),
        )
        Text("Approve protected file changes", style = theme.body())
    }
}

/**
 * "Always allow" with its duration menu on the change-approval card (#2498); where the wait cannot
 * be covered, the sentence that says why. Pressing it asks; nothing is granted before the confirmation.
 */
@Composable
fun StandingOffer(model: MonitorModel, task: Long, project: String, approval: Approval) {
    val theme = LocalTheme.current
    var duration by remember { mutableStateOf(StandingDuration.DEFAULT) }
    var menu by remember { mutableStateOf(false) }
    val why = StandingRules.whyNot(approval)
    if (why != null) {
        Text("Always allow is not offered: $why.", style = theme.small(color = theme.muted), modifier = Modifier.testTag("detail:$task:always-allow-why"))
        return
    }
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
        Pill("Always allow", modifier = Modifier.testTag("detail:$task:always-allow")) { model.askStandingApproval(project, duration) }
        Box {
            Pill("For ${duration.label}", modifier = Modifier.testTag("detail:$task:always-allow-duration")) { menu = true }
            androidx.compose.material3.DropdownMenu(expanded = menu, onDismissRequest = { menu = false }) {
                StandingDuration.values().forEach { d ->
                    androidx.compose.material3.DropdownMenuItem(
                        text = { Text(d.label, style = theme.body()) },
                        onClick = { duration = d; menu = false },
                        modifier = Modifier.testTag("detail:$task:always-allow-duration:${d.name.lowercase()}"),
                    )
                }
            }
        }
    }
}

/** The confirmation of Always allow: names the project, the time and where to undo. */
@Composable
fun StandingConfirmation(model: MonitorModel) {
    val theme = LocalTheme.current
    val ask = model.standingAsk ?: return
    AlertDialog(
        onDismissRequest = { model.cancelStandingApproval() },
        title = { Text("Always allow?", style = theme.title()) },
        text = { Text(ask.confirmText(model.daemonNow()), style = theme.body(), modifier = Modifier.testTag("standing:confirm:text")) },
        confirmButton = { TextButton(onClick = { model.confirmStandingApproval() }, modifier = Modifier.testTag("standing:confirm")) { Text("Always allow") } },
        dismissButton = { TextButton(onClick = { model.cancelStandingApproval() }, modifier = Modifier.testTag("standing:cancel")) { Text("Cancel") } },
    )
}

/** One Settings > Approvals row: the project, who set it, how long is left, and Turn off (no confirmation). */
@Composable
fun StandingRow(model: MonitorModel, grant: StandingApproval, nowMs: Long) {
    val theme = LocalTheme.current
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
        Text(grant.project, style = theme.body(FontWeight.SemiBold))
        Text("set by ${grant.by}, ${grant.remaining(nowMs)}", style = theme.body(color = theme.muted), modifier = Modifier.testTag("settings:approvals:${grant.project}:text"))
        if (model.canAct) Pill("Turn off", modifier = Modifier.testTag("settings:approvals:${grant.project}:off")) { model.clearStandingApproval(grant.project) }
    }
}

/** The small notice on Home while any standing approval is on, with Turn off, so it is never forgotten. */
@Composable
fun StandingNotice(model: MonitorModel, now: Long) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        model.standingApprovals.forEach { g ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                Text(g.notice(now), style = theme.small(FontWeight.SemiBold, color = theme.attention), modifier = Modifier.testTag("home:standing:${g.project}"))
                if (model.canAct) Pill("Turn off", modifier = Modifier.testTag("home:standing:${g.project}:off")) { model.clearStandingApproval(g.project) }
            }
        }
    }
}

/** The quiet line for a protected change the reviewer approved: shown, never asked about (#2941). */
@Composable
fun ReviewLine(task: Long, review: ReviewView) {
    val theme = LocalTheme.current
    Text(review.quietLine(), style = theme.small(color = theme.muted), modifier = Modifier.testTag("review:$task"))
}

/** What a task waiting for the owner's approval waits on, in full, with Approve and Reject. */
@Composable
fun ApprovalView(model: MonitorModel, task: Long, approval: Approval, project: String = "") {
    val theme = LocalTheme.current
    var reason by remember { mutableStateOf("") }
    var rejecting by remember { mutableStateOf(false) }
    var priority by remember { mutableStateOf(MonitorModel.DEFAULT_APPROVAL_PRIORITY) }
    val shape = RoundedCornerShape(theme.radius)
    fun reject() { model.reject(task, reason); reason = ""; rejecting = false }
    Column(
        verticalArrangement = Arrangement.spacedBy(theme.spacing),
        modifier = Modifier.fillMaxWidth()
            .background(theme.attentionTint, shape)
            .border(BorderStroke(1.dp, theme.attention), shape)
            .padding(theme.spacingLarge)
            .testTag("approval:$task"),
    ) {
        LinkedText(model, approval.waiting_for, theme.title())
        val review = approval.review
        var showDetails by remember { mutableStateOf(review == null) }
        if (review != null) {
            LinkedText(model, review.summary, theme.body(), modifier = Modifier.testTag("approval:$task:summary"))
            review.concerns.forEach { LinkedText(model, "• $it", theme.body()) }
            if (review.recommendation.isNotEmpty()) LinkedText(model, "Recommends: ${review.recommendation}", theme.body(FontWeight.SemiBold))
            Pill(if (showDetails) "Hide details" else "Details", modifier = Modifier.testTag("approval:$task:details")) { showDetails = !showDetails }
        }
        Disclosure(showDetails, theme.spacing) {
            approval.lines.forEach { LinkedText(model, "• $it", theme.body()) }
            if (approval.diff_hash.isNotEmpty()) Text("Diff ${approval.diff_hash}", style = theme.mono(color = theme.muted))
            if (approval.branch.isNotEmpty()) Text("Branch ${approval.branch}", style = theme.mono(color = theme.muted))
            if (approval.diff_command.isNotEmpty()) {
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                    Text(approval.diff_command, style = theme.mono(color = theme.muted))
                    CopyButton("copy", approval.diff_command)
                }
            }
        }
        if (model.canAct) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                PendingPill(model, task, "approve", "Approve", prominent = true, modifier = Modifier.testTag("approval:$task:approve")) { model.approve(task, approval, priority) }
                if (approval.diff_hash.isEmpty()) {
                    MonitorModel.APPROVAL_PRIORITIES.forEach { p ->
                        Pill(p, prominent = p == priority, modifier = Modifier.testTag("approval:$task:priority:$p")) { priority = p }
                    }
                    PendingPill(model, task, "defer", "Defer", modifier = Modifier.testTag("approval:$task:defer")) { model.deferTask(task) }
                }
                if (approval.review != null) PendingPill(model, task, "retry", "Send back", modifier = Modifier.testTag("approval:$task:send-back")) { model.sendBack(task, approval) }
                PendingPill(model, task, "reject", "Reject", modifier = Modifier.testTag("approval:$task:reject")) { rejecting = !rejecting }
            }
            if (approval.kind == "hold" && project.isNotEmpty()) {
                StandingOffer(model, task, project, approval)
                StandingConfirmation(model)
            }
            if (rejecting) Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                androidx.compose.foundation.text.BasicTextField(
                    value = reason,
                    onValueChange = { reason = it },
                    textStyle = theme.body(),
                    decorationBox = { inner ->
                        Box(
                            Modifier.fillMaxWidth().background(theme.background, RoundedCornerShape(theme.radius))
                                .border(1.dp, theme.border, RoundedCornerShape(theme.radius)).padding(theme.spacing),
                        ) {
                            if (reason.isEmpty()) Text("Why? (optional)", style = theme.body(color = theme.muted))
                            inner()
                        }
                    },
                    modifier = Modifier.weight(1f)
                        .onPreviewKeyEvent { e ->
                            if (e.type == KeyEventType.KeyDown && e.key == Key.Enter) { reject(); true } else false
                        }
                        .testTag("approval:$task:reason"),
                )
                Pill("Send rejection", modifier = Modifier.testTag("approval:$task:send-reject")) { reject() }
            }
        } else if (model.connected) {
            Text("Only the owner can approve or reject. You are connected as ${model.identity}.", style = theme.small())
        }
        (model.actionError(task) ?: model.lastResult)?.let { Text(it, style = theme.body(color = theme.attention), modifier = Modifier.testTag("approval:$task:refused")) }
    }
}

/** The actions a task offers now: exactly the daemon's `allowed_actions`. */
@Composable
fun ActionButtons(model: MonitorModel, row: TaskRow, hasApprovalView: Boolean = false, failedPage: FailedPage? = null, skipAllTesting: Boolean = true) {
    val theme = LocalTheme.current
    var otherOpen by remember { mutableStateOf(false) }
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        // Chat is for the owner, on every task (s1661).
        if (model.canAct) Pill("Chat", modifier = Modifier.testTag("action:${row.id}:chat")) { model.openTaskChat(row.id) }
        // Approve and Reject have their own view wherever there is one; a non-owner sees no
        // buttons at all for what only the owner may do.
        row.allowed_actions.filter {
            // Block and unblock are drawn by BlockersView, one control per blocker.
            (skipAllTesting || it != "skip_all_tests") && it != "answer" && it != "edit" && it != "block" && it != "unblock" &&
                !(hasApprovalView && (it == "approve" || it == "reject")) &&
                !(!model.canAct && (it == "approve" || it == "reject"))
        }.partition { failedPage?.hidesUnderOther(it) == true }.let { (hidden, shown) ->
            shown.forEach { a ->
                PendingPill(model, row.id, a, label(a, row.state), prominent = a == "approve", modifier = Modifier.testTag("action:${row.id}:$a")) { run(model, row, a) }
            }
            // Retry, Cancel and Skip all testing fold away behind a diagnosis.
            if (hidden.isNotEmpty()) {
                Text(
                    if (otherOpen) "Other actions ▾" else "Other actions ▸", style = theme.body(color = theme.muted),
                    modifier = Modifier.clickable { otherOpen = !otherOpen }.testTag("action:${row.id}:other-actions"),
                )
                hidden.forEach { a ->
                    key(row.id, a) {
                        RowDisclosure(otherOpen) {
                            PendingPill(model, row.id, a, label(a, row.state), modifier = Modifier.testTag("action:${row.id}:$a")) { run(model, row, a) }
                        }
                    }
                }
            }
        }
        model.actionError(row.id)?.let {
            Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("action:${row.id}:error"))
        }
        model.chatOpenError?.let {
            Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("action:${row.id}:chat:error"))
        }
        model.sessionNotice?.let {
            Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("action:${row.id}:open_session:notice"))
        }
        HandoffNoticeLine(model) { it.origin == SessionOrigin.Task(row.id) }
        if (model.chatStepRunning == row.id) {
            AlertDialog(
                onDismissRequest = { model.chatStepRunning = null },
                title = { Text("The step is running. Chat anyway?") },
                text = { Text("A session beside the running step may collide with it.", style = theme.body()) },
                confirmButton = { TextButton(onClick = { model.openTaskChat(row.id, confirm = true) }, modifier = Modifier.testTag("chat-anyway")) { Text("Chat anyway") } },
                dismissButton = { TextButton(onClick = { model.chatStepRunning = null }) { Text("Cancel") } },
            )
        }
        if (model.sessionPrompt == row.id) {
            AlertDialog(
                onDismissRequest = { model.answerSessionPrompt(false) },
                text = { Text(OpenSession.CONFIRM_QUESTION, style = theme.body()) },
                confirmButton = { TextButton(onClick = { model.answerSessionPrompt(true) }) { Text("Open anyway") } },
                dismissButton = { TextButton(onClick = { model.answerSessionPrompt(false) }) { Text("Cancel") } },
            )
        }
        model.restartAsk?.takeIf { it.task == row.id }?.let { ask ->
            AlertDialog(
                onDismissRequest = { model.cancelRestart() },
                title = { Text(RestartAsk.TITLE) },
                text = { Text(ask.confirmText, style = theme.body()) },
                confirmButton = { TextButton(onClick = { model.confirmRestart() }, modifier = Modifier.testTag("restart-confirm")) { Text("Restart") } },
                dismissButton = { TextButton(onClick = { model.cancelRestart() }) { Text("Cancel") } },
            )
        }
    }
}

private fun label(a: String, state: String) = when (a) {
    "retry" -> if (RestartAsk.needed(state)) "Restart…" else "Retry"
    "skip_test" -> "Skip test"
    "skip_all_tests" -> "Skip all testing"
    "land_now" -> "Land now"
    "explore_anyway" -> "Explore anyway"
    "open_session" -> "Open in terminal"
    else -> a.replaceFirstChar { it.uppercase() }
}

private fun run(model: MonitorModel, row: TaskRow, a: String) {
    when (a) {
        "cancel" -> model.cancel(row.id)
        "retry" -> model.pressRetry(row.id, row.state, row.last_run)
        "approve" -> model.approve(row.id)
        "revive" -> model.revive(row.id)
        "reject" -> model.reject(row.id)
        "defer" -> model.deferTask(row.id)
        "undefer" -> model.undefer(row.id)
        "explore_anyway" -> model.exploreAnyway(row.id)
        "land_now" -> model.askLandNowFromTask(row.id)
        "force" -> model.force(row.id)
        "skip_test" -> model.skipTest(row.id, row.step)
        "skip_all_tests" -> model.makeTestImmune(row.id)
        "open_session" -> model.openSession(row.id)
        "diagnose" -> model.diagnose(row.id)
    }
}

/**
 * A held task's blockers: each with its state and where it came from ("from GitHub" or "set by
 * you"), Release (and Revive for a canceled one, Retry for a failed one) for the owner, and an
 * Add blocker field with a task picker. A non-owner sees the list and no controls.
 */
@Composable
fun BlockersView(model: MonitorModel, row: TaskRow) {
    val theme = LocalTheme.current
    val canAdd = model.canAct && "block" in row.allowed_actions
    if (row.blocker_links.isEmpty() && !canAdd) return
    var open by remember { mutableStateOf(false) }
    var picked by remember { mutableStateOf<Long?>(null) }
    val candidates = model.blockerCandidates(row)
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        row.blocker_links.forEach { l ->
            Row(
                horizontalArrangement = Arrangement.spacedBy(theme.spacing),
                verticalAlignment = Alignment.CenterVertically,
                modifier = Modifier.testTag("blocker:${row.id}:${l.task}"),
            ) {
                Link("#${l.task}") { model.go(mason.monitor.Page.Task(l.task)) }
                Text("${l.state}, ${l.origin}", style = theme.small())
                if (model.canAct) l.actions.forEach { a ->
                    Pill(
                        model.pendingLabel(l.task, a) ?: a.replaceFirstChar { it.uppercase() },
                        modifier = Modifier.testTag("blocker:${row.id}:${l.task}:$a"),
                        enabled = !model.isBusy(row.id) && !model.isBusy(l.task),
                    ) {
                        when (a) {
                            "release" -> model.release(row.id, l.task)
                            "revive" -> model.revive(l.task)
                            "retry" -> model.retry(l.task)
                        }
                    }
                }
            }
        }
        if (canAdd) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                Box {
                    Pill(
                        candidates.firstOrNull { it.id == picked }?.let { "${it.key} ${it.title}" } ?: "Choose a task",
                        modifier = Modifier.testTag("add-blocker:${row.id}:picker"),
                    ) { open = true }
                    androidx.compose.material3.DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
                        candidates.forEach { c ->
                            androidx.compose.material3.DropdownMenuItem(
                                text = { Text("${c.key} ${c.title}") },
                                onClick = { picked = c.id; open = false },
                            )
                        }
                    }
                }
                Pill("Add blocker", prominent = picked != null, modifier = Modifier.testTag("add-blocker:${row.id}"), enabled = !model.isBusy(row.id)) {
                    picked?.let { model.addBlocker(row.id, it); picked = null }
                }
            }
        }
    }
}

/**
 * A proposal or an improvement: who noticed it, how bad, where it goes, the proof, and (for an
 * improvement without write access) what would go upstream. Edit is offered only while it waits.
 */
@Composable
fun ProposalView(model: MonitorModel, row: TaskRow, info: ProposalInfo) {
    val theme = LocalTheme.current
    var editing by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(theme.radius)
    Column(
        verticalArrangement = Arrangement.spacedBy(theme.spacing),
        modifier = Modifier.fillMaxWidth().border(BorderStroke(1.dp, theme.border), shape).padding(theme.spacingLarge).testTag("proposal:${row.id}"),
    ) {
        Text(
            "${info.source} · ${info.severity} · ${if (info.route == "pipeline") "MASON's own repository" else "this project"}",
            style = theme.body(FontWeight.SemiBold),
            modifier = Modifier.testTag("proposal:${row.id}:tag"),
        )
        if (info.filed_by != 0L) LinkedText(model, "Filed by the agent of task #${info.filed_by}", theme.small())
        if (info.evidence.isNotEmpty()) {
            Text("Evidence", style = theme.body(FontWeight.SemiBold))
            LinkedText(model, info.evidence, theme.mono(), Modifier.testTag("proposal:${row.id}:evidence"), selectable = true)
        }
        if (info.status == "rejected") Text("Rejected" + (if (info.reject_reason.isEmpty()) "" else ": ${info.reject_reason}"), style = theme.body(color = theme.muted))
        if (info.branch.isNotEmpty()) {
            Text(
                "Branch ${info.branch} (${info.access} access)" + (if (info.pr != 0L) ", upstream pull request #${info.pr} ${info.pr_state}" else ""),
                style = theme.mono(color = theme.muted),
            )
        }
        if (info.channel.isNotEmpty()) Text("This machine follows the channel ${info.channel}", style = theme.small(), modifier = Modifier.testTag("proposal:${row.id}:channel"))
        if (model.canAct) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
                if ("edit" in row.allowed_actions) Pill("Edit", modifier = Modifier.testTag("proposal:${row.id}:edit")) { editing = true }
                if (info.access == "fork" && info.pr == 0L) {
                    Pill("Preview what would go upstream", modifier = Modifier.testTag("proposal:${row.id}:preview")) { model.publish(row.id, false) }
                    if (info.publish_state == "previewed") {
                        Pill("Send it upstream", modifier = Modifier.testTag("proposal:${row.id}:publish")) { model.publish(row.id, true) }
                    }
                }
            }
        }
        model.publishPreview?.takeIf { info.access == "fork" }?.let { p ->
            Column(modifier = Modifier.testTag("proposal:${row.id}:preview-text")) {
                Text("Redacted version (${p.redactions} removed), no client code attached", style = theme.small())
                Text(p.title, style = theme.body(FontWeight.SemiBold))
                Text(p.body, style = theme.body())
                p.files.forEach { Text("changes $it", style = theme.mono(color = theme.muted)) }
                p.blocked?.let { Text("Not publishable: $it", style = theme.body(color = theme.attention)) }
            }
        }
    }
    if (editing) EditProposalDialog(model, row, info) { editing = false }
}

/** Change a waiting proposal's title, text or evidence. Nothing else about it changes. */
@Composable
private fun EditProposalDialog(model: MonitorModel, row: TaskRow, info: ProposalInfo, onClose: () -> Unit) {
    val theme = LocalTheme.current
    var title by remember { mutableStateOf(row.title) }
    var text by remember { mutableStateOf(info.text) }
    var evidence by remember { mutableStateOf(info.evidence) }
    AlertDialog(
        onDismissRequest = onClose,
        title = { Text("Edit proposal #${row.id}", style = theme.title()) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                OutlinedTextField(title, { title = it }, label = { Text("Title") }, singleLine = true, modifier = Modifier.testTag("edit-proposal:title"))
                OutlinedTextField(text, { text = it }, label = { Text("Text") }, minLines = 4, modifier = Modifier.testTag("edit-proposal:text"))
                OutlinedTextField(evidence, { evidence = it }, label = { Text("Evidence (a file and line, or the output seen)") }, minLines = 3, modifier = Modifier.testTag("edit-proposal:evidence"))
            }
        },
        confirmButton = {
            TextButton(
                enabled = title.isNotBlank(),
                onClick = { model.editProposal(row.id, title, text, evidence); onClose() },
                modifier = Modifier.testTag("edit-proposal:save"),
            ) { Text("Save") }
        },
        dismissButton = { TextButton(onClick = onClose) { Text("Cancel") } },
    )
}

/** Material's `ContentCopy` and `Check`, drawn here so the monitor needs no icon library. */
object CopyIcons {
    private fun icon(name: String, d: String): ImageVector =
        ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f)
            .addPath(PathParser().parsePathString(d).toNodes(), fill = SolidColor(Color.Black))
            .build()

    val copy: ImageVector by lazy {
        icon("ContentCopy", "M16 1H4c-1.1 0-2 .9-2 2v14h2V3h12V1zm3 4H8c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h11c1.1 0 2-.9 2-2V7c0-1.1-.9-2-2-2zm0 16H8V7h11v14z")
    }
    val check: ImageVector by lazy { icon("Check", "M9 16.17L4.83 12l-1.42 1.41L9 19 21 7l-1.41-1.41z") }
}

/** Copies [text] through `model.copier` (a test captures it) or the system clipboard. */
fun copyText(model: MonitorModel, text: String) { (model.copier ?: ::copyToClipboard)(text) }

/** The copy icon every copy button shares: `ContentCopy`, then `Check` for about 1.5 s; description "Copy". */
@Composable
fun CopyIconButton(model: MonitorModel, text: String, tag: String, modifier: Modifier = Modifier) {
    val theme = LocalTheme.current
    var clicks by remember { mutableStateOf(0) }
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(clicks) {
        if (clicks > 0) {
            copied = true
            kotlinx.coroutines.delay(1_500)
            copied = false
        }
    }
    Box(
        modifier.size(24.dp).clickable { copyText(model, text); clicks++ }.semantics { contentDescription = "Copy" }.testTag(tag),
        contentAlignment = Alignment.Center,
    ) {
        androidx.compose.material3.Icon(
            if (copied) CopyIcons.check else CopyIcons.copy, contentDescription = null,
            tint = if (copied) theme.accent else theme.muted, modifier = Modifier.size(14.dp),
        )
    }
}

/** Monospace text in a bordered, rounded box: long lines end in an ellipsis; copy icon in its own trailing slot. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
fun CodeBox(model: MonitorModel, text: String, copyTag: String = "code-copy", caption: String = "", modifier: Modifier = Modifier) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    Column(modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        if (caption.isNotEmpty()) Text(caption, style = theme.small())
        TooltipArea(tooltip = {
            Text(text, style = theme.mono(theme.text), modifier = Modifier.background(theme.surface).padding(theme.spacing).widthIn(max = 600.dp))
        }) {
            Row(
                Modifier.fillMaxWidth().background(theme.background, shape).border(1.dp, theme.border, shape),
                verticalAlignment = Alignment.Top,
            ) {
                // The text keeps its own column; the icon has a trailing slot so nothing runs under it.
                Column(Modifier.weight(1f).padding(start = theme.spacing, top = theme.spacing, bottom = theme.spacing).testTag("$copyTag:text")) {
                    SelectionContainer {
                        Column {
                            for (line in text.split('\n')) {
                                Text(line, style = theme.mono(theme.text), softWrap = false, maxLines = 1, overflow = TextOverflow.Ellipsis)
                            }
                        }
                    }
                }
                CopyIconButton(model, text, copyTag, Modifier.padding(theme.spacingSmall))
            }
        }
    }
}

/** An inline `code` span: monospace chip with a thin border and a small copy icon; a click copies it. */
@Composable
fun CodeChip(model: MonitorModel, text: String, tag: String) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius / 2)
    Row(
        Modifier.border(1.dp, theme.border, shape).clickable { copyText(model, text) }
            .padding(horizontal = theme.spacingSmall).semantics { contentDescription = "Copy" }.testTag(tag),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(3.dp),
    ) {
        Text(text, style = theme.mono(theme.text))
        androidx.compose.material3.Icon(CopyIcons.copy, contentDescription = null, tint = theme.muted, modifier = Modifier.size(12.dp))
    }
}
