// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.composed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.focusRequester
import androidx.compose.foundation.focusable
import androidx.compose.ui.input.key.*
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.drop
import kotlinx.coroutines.flow.filter
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import mason.monitor.*

/**
 * The owner's chat with an agent (s1661), the same for every provider: the transcript from
 * `ChatRows`, the composer, Stop, and a header with the provider, model and access. The logic is
 * in core (`ChatComposer`, `ChatControls`, `ChatHeader`); this draws it. It shows the model's open
 * session (`openOwnerSession(id, seed)`), so the dialog and the Instructions dialog give it only a
 * session id and an optional first message.
 */
@Composable
fun ChatView(model: MonitorModel, modifier: Modifier = Modifier) {
    val theme = LocalTheme.current
    val session = model.ownerSession ?: OwnerSessionTranscript()
    Column(modifier.testTag("chat-view"), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
        ChatHeaderView(model, session)
        ChatTranscript(model, session, Modifier.weight(1f, fill = true).heightIn(min = 240.dp))
        model.ownerSessionError?.let { Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("chat-error")) }
        HandoffNoticeLine(model) { it.session == model.ownerSessionDialog }
        val app = model.handoffApp(session.id)
        if (app.isEmpty()) {
            ChatQueued(model)
            ChatComposerView(model, session)
        } else {
            Text("This session is open in $app.", style = theme.body(), modifier = Modifier.testTag("chat-handed-off"))
            HandoffControls(model, session.id, SessionOrigin.Panel)
        }
    }
}

/** Task number and title, provider, model, access and context fill, and the picker. */
@Composable
private fun ChatHeaderView(model: MonitorModel, session: OwnerSessionTranscript) {
    val theme = LocalTheme.current
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        LinkedText(
            model, ChatHeader.line(session, session.task?.let { model.taskTitle(it) } ?: ""), theme.body(FontWeight.SemiBold),
            Modifier.weight(1f).testTag("chat-header"),
        )
        val c = model.chatChoices
        if (c != null && c.accounts.isNotEmpty()) ChatPicker(model, session, c)
    }
}

@Composable
private fun ChatPicker(model: MonitorModel, session: OwnerSessionTranscript, c: ChatChoices) {
    ChoiceMenu(
        c, session.account, session.model, session.effort, session.access, ChatControls.canChangeSettings(session),
        onAccount = { model.changeSessionSettings(account = it) }, onModel = { model.changeSessionSettings(model = it) },
        onEffort = { model.changeSessionSettings(effort = it) }, onAccess = { model.changeSessionSettings(access = it) },
        tag = "chat-picker",
    )
}

/**
 * The account, model, effort and (when [access] is given) access menu: the chat header's picker and
 * the Review popup's (#2083). Effort is left out where the account's adapter takes none.
 */
@Composable
internal fun ChoiceMenu(
    c: ChatChoices, account: String, model: String, effort: String, access: String?, enabled: Boolean,
    onAccount: (String) -> Unit, onModel: (String) -> Unit, onEffort: (String) -> Unit, onAccess: (String) -> Unit = {},
    tag: String = "choice-picker",
) {
    val theme = LocalTheme.current
    var open by remember { mutableStateOf(false) }
    @Composable fun item(title: String, on: Boolean, enabled: Boolean = true, act: () -> Unit) =
        DropdownMenuItem(
            text = { Text(if (on) "✓ $title" else "   $title", style = theme.body()) },
            enabled = enabled,
            onClick = { open = false; act() },
        )
    @Composable fun heading(t: String) = Text(t, style = theme.small(FontWeight.SemiBold), modifier = Modifier.padding(horizontal = theme.spacing, vertical = theme.spacingSmall))
    Box {
        Text(
            "Change ▾", style = theme.body(color = if (enabled) theme.link else theme.muted),
            modifier = Modifier.clickable(enabled = enabled) { open = true }.testTag(tag),
        )
        DropdownMenu(expanded = open, onDismissRequest = { open = false }) {
            heading("Account")
            c.accounts.forEach { a -> item(a.label, a.name == account) { onAccount(a.name) } }
            heading("Model")
            c.models(account).forEach { m ->
                item(ChatChoices.modelLabel(m, c.account(account)?.defaultModel ?: ""), m == model) { onModel(m) }
            }
            if (c.effortLevels(account).size > 1) {
                heading("Effort")
                c.effortLevels(account).forEach { e -> item(e.ifEmpty { "default effort" }, e == effort) { onEffort(e) } }
            }
            if (access != null) {
                heading("Access")
                c.accessOptions(account).forEach { o -> item(o.label, o.value == access, o.enabled) { onAccess(o.value) } }
            }
        }
    }
}

/**
 * The rows, the live text and the working indicator. It follows new content while the owner is at
 * the bottom (s2314, `ChatFollow`): any growth (a message, live text, the working indicator, a row
 * the queue taking room) scrolls to the real end, so a tall last row shows its bottom. A tool line
 * the owner opens does not: the view stays put until something new arrives. Only
 * the owner scrolling up stops it; Jump to latest and sending go back down.
 */
@Composable
internal fun ChatTranscript(model: MonitorModel, session: OwnerSessionTranscript, modifier: Modifier) {
    val theme = LocalTheme.current
    val rows = remember(session.messages) { ChatRows.rows(session.messages) }
    val partial = ChatControls.showsPartial(session)
    val working = ChatControls.showsWorking(session)
    val scroll = rememberScrollState()
    val density = LocalDensity.current
    var follow by remember { mutableStateOf(ChatFollow()) }
    val scope = rememberCoroutineScope()
    fun px(v: Int) = with(density) { v.toDp().value.toDouble() }
    LaunchedEffect(scroll) {
        // What the scroll view measures, in dp so the threshold reads the same as Swift's points.
        snapshotFlow { Triple(scroll.value, scroll.maxValue, scroll.viewportSize) }
            .filter { it.second != Int.MAX_VALUE }
            .collect { (offset, max, viewport) -> follow = follow.scrolled(px(offset), px(max + viewport), px(viewport)) }
    }
    // What the transcript held when the owner last opened or shut a tool line. Growth while it
    // still holds that is the line's own, and must not move the reader.
    val content by rememberUpdatedState(Triple(session.messages, session.partial, working))
    var toggledAt by remember { mutableStateOf<Any?>(null) }
    LaunchedEffect(scroll) {
        // The content grew or shrank: follow it while pinned, unless a tool line did it.
        snapshotFlow { scroll.maxValue }.filter { it != Int.MAX_VALUE }.distinctUntilChanged().drop(1).collect { max ->
            if (toggledAt == content) return@collect
            val c = follow.contentChanged()
            follow = c.follow
            if (c.scroll) scroll.scrollTo(max)
        }
    }
    LaunchedEffect(scroll) {
        // The first layout opens at the end.
        snapshotFlow { scroll.maxValue }.filter { it != Int.MAX_VALUE }.first().let { scroll.scrollTo(it) }
    }
    val submitted = model.chatComposer.submitted
    LaunchedEffect(submitted) {
        // Sending (or queuing) always goes to the bottom and follows.
        if (submitted > 0) { follow = follow.sent(); toggledAt = null; scroll.scrollTo(scroll.maxValue) }
    }
    Box(modifier.testTag("chat-transcript")) {
        Column(Modifier.fillMaxSize().verticalScroll(scroll), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
            rows.forEach { row -> key(row.id) { ChatRowView(model, row) { toggledAt = content } } }
            if (partial) ChatBubble(model, session.partial, owner = false, Modifier.testTag("chat-partial"))
            if (working) {
                Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically, modifier = Modifier.testTag("chat-working")) {
                    CircularProgressIndicator(Modifier.size(14.dp), strokeWidth = 2.dp)
                    Text("Working…", style = theme.small())
                }
            }
        }
        if (follow.showsJump) {
            Pill("Jump to latest ↓", prominent = true, modifier = Modifier.align(Alignment.BottomCenter).padding(bottom = theme.spacing).testTag("chat-jump-latest")) {
                follow = follow.jumped()
                toggledAt = null
                scope.launch { scroll.animateScrollTo(scroll.maxValue) }
            }
        }
    }
}

@Composable
private fun ChatRowView(model: MonitorModel, row: ChatRows.Row, toggling: () -> Unit) {
    val theme = LocalTheme.current
    when (row) {
        is ChatRows.Row.Owner -> ChatBubble(model, row.m.text, owner = true)
        is ChatRows.Row.Agent -> ChatBubble(model, row.m.text, owner = false)
        is ChatRows.Row.Tool -> row.edit?.edit?.let { ChatEditCard(ChatRows.toolLine(row.m), it) } ?: ChatToolLine(row.m, toggling)
        is ChatRows.Row.Edit -> row.m.edit?.let { ChatEditCard(it.tool.ifEmpty { "Edit" }, it) }
        is ChatRows.Row.Plan -> ChatPlanCard(row.m.plan)
        is ChatRows.Row.Choices -> ChatChoicesCard(model, row)
        is ChatRows.Row.Notice -> Text(
            row.m.text, style = theme.small(), textAlign = TextAlign.Center,
            modifier = Modifier.fillMaxWidth().testTag("chat-notice:${row.m.id}"),
        )
    }
}

/** A message with markdown: headings, lists, inline styling, links and fenced code. */
@Composable
private fun ChatBubble(model: MonitorModel, text: String, owner: Boolean, modifier: Modifier = Modifier) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    val blocks = remember(text) { ChatMarkdown.blocks(text) }
    Row(modifier.fillMaxWidth().testTag(if (owner) "chat-owner" else "chat-agent")) {
        if (owner) Spacer(Modifier.weight(0.25f))
        Column(
            Modifier.weight(0.75f, fill = false).background(if (owner) theme.accent.copy(alpha = 0.15f) else theme.surface, shape).padding(theme.spacing),
            verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
        ) {
            blocks.forEach { b ->
                when (b) {
                    is ChatBlock.Heading -> Inline(model, b.text, if (b.level <= 1) theme.title() else theme.body(FontWeight.SemiBold))
                    is ChatBlock.Paragraph -> Inline(model, b.text, theme.body())
                    is ChatBlock.ListBlock -> Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                        b.items.forEachIndexed { i, item ->
                            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                                Text(if (b.ordered) "${i + 1}." else "•", style = theme.body(color = theme.muted))
                                Inline(model, item, theme.body())
                            }
                        }
                    }
                    is ChatBlock.Code -> ChatCodeBlock(model, b.language, b.text)
                }
            }
        }
        if (!owner) Spacer(Modifier.weight(0.25f))
    }
}

@Composable
private fun Inline(model: MonitorModel, s: String, style: androidx.compose.ui.text.TextStyle) {
    val theme = LocalTheme.current
    val base = remember(s, theme.dark) { inlineMarkdown(s, theme.surface) }
    LinkedText(model, s, style, Modifier, selectable = true, base = base)
}

/** `**bold**`, `*italic*`/`_italic_` and `` `code` `` as styled text; anything unclosed stays as typed. */
internal fun inlineMarkdown(s: String, codeBackground: androidx.compose.ui.graphics.Color): AnnotatedString = buildAnnotatedString {
    var i = 0
    fun close(mark: String, from: Int) = s.indexOf(mark, from).takeIf { it > from }
    while (i < s.length) {
        when {
            s.startsWith("`", i) && close("`", i + 1) != null -> {
                val e = close("`", i + 1)!!
                withStyle(SpanStyle(fontFamily = FontFamily.Monospace, background = codeBackground)) { append(s.substring(i + 1, e)) }
                i = e + 1
            }
            s.startsWith("**", i) && close("**", i + 2) != null -> {
                val e = close("**", i + 2)!!
                withStyle(SpanStyle(fontWeight = FontWeight.Bold)) { append(s.substring(i + 2, e)) }
                i = e + 2
            }
            (s[i] == '*' || s[i] == '_') && i + 1 < s.length && !s[i + 1].isWhitespace() && close(s[i].toString(), i + 1) != null &&
                (i == 0 || !s[i - 1].isLetterOrDigit()) -> {
                val e = close(s[i].toString(), i + 1)!!
                withStyle(SpanStyle(fontStyle = FontStyle.Italic)) { append(s.substring(i + 1, e)) }
                i = e + 1
            }
            else -> { append(s[i]); i++ }
        }
    }
}

@Composable
private fun ChatCodeBlock(model: MonitorModel, language: String, text: String) {
    CodeBox(model, text, copyTag = "chat-copy", caption = language.ifEmpty { "code" })
}

/** A tool call: one line, opened to the adapter's summary of its input. */
@Composable
private fun ChatToolLine(m: ChatMessage, toggling: () -> Unit) {
    val theme = LocalTheme.current
    var open by remember { mutableStateOf(false) }
    Column(Modifier.testTag("chat-tool:${m.id}")) {
        Row(Modifier.fillMaxWidth().clickable { toggling(); open = !open }, horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
            TurningChevron(open, theme.small())
            Text(ChatRows.toolLine(m), style = theme.small(), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
        }
        Disclosure(open) {
            SelectionContainer {
                Text(m.tool?.input ?: m.text, style = theme.mono(), modifier = Modifier.padding(start = theme.spacingLarge))
            }
        }
    }
}

/** A file edit as a compact diff. */
@Composable
private fun ChatEditCard(title: String, edit: ChatEdit) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    val d = remember(edit) { ChatDiff.lines(edit.old, edit.new) }
    Column(Modifier.fillMaxWidth().background(theme.background, shape).border(1.dp, theme.border, shape).testTag("chat-edit")) {
        Text(
            if (edit.path.isEmpty()) title else "$title · ${edit.path}", style = theme.small(FontWeight.SemiBold), maxLines = 1,
            overflow = TextOverflow.Ellipsis, modifier = Modifier.padding(theme.spacingSmall),
        )
        HorizontalDivider(color = theme.border)
        Column(Modifier.padding(theme.spacingSmall)) {
            d.lines.forEach { l ->
                val (mark, tint) = when (l.kind) {
                    DiffLine.Kind.ADDED -> "+" to theme.ok.copy(alpha = 0.18f)
                    DiffLine.Kind.REMOVED -> "-" to theme.attention.copy(alpha = 0.18f)
                    DiffLine.Kind.CONTEXT -> " " to androidx.compose.ui.graphics.Color.Transparent
                }
                Text("$mark ${l.text}", style = theme.mono(if (l.kind == DiffLine.Kind.CONTEXT) theme.muted else theme.text), modifier = Modifier.fillMaxWidth().background(tint))
            }
            if (d.more > 0 || edit.truncated) Text(if (d.more > 0) "… ${d.more} more lines" else "… cut short", style = theme.small())
        }
    }
}

/**
 * The agent's question (`offer_choices`): one pill per option, the recommended one prominent, an Other
 * field, and for a multi-select checkboxes with "Send the checked options". Arrows move, Return sends,
 * 1-4 pick. Only the newest unanswered card of an open session takes input; the rest are read-only
 * with the answer ticked.
 */
@Composable
private fun ChatChoicesCard(model: MonitorModel, row: ChatRows.Row.Choices) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    val q = row.m.choices ?: ChatQuestion(row.m.text, emptyList())
    val session = model.ownerSession
    val queuedAlready = model.chatComposer.queued.any { it.answers == row.id }
    val live = session != null && ChatControls.openCard(session)?.id == row.id && !queuedAlready
    var index by remember(row.id) { mutableIntStateOf(q.recommended.coerceIn(0, maxOf(0, q.options.size - 1))) }
    var checked by remember(row.id) { mutableStateOf(emptySet<Int>()) }
    var other by remember(row.id) { mutableStateOf("") }
    val answer = row.answered?.text?.trim()
    val picked = answer?.split("; ")?.toSet() ?: emptySet()
    val focus = remember { androidx.compose.ui.focus.FocusRequester() }
    fun pick(i: Int) { if (live && i in q.options.indices) model.answerChoices(row.id, q.options[i].label) }
    fun sendChecked() {
        val labels = checked.sorted().mapNotNull { q.options.getOrNull(it)?.label }
        if (labels.isNotEmpty()) model.answerChoices(row.id, labels.joinToString("; "))
    }
    fun toggle(i: Int) { checked = if (i in checked) checked - i else checked + i }
    Column(
        Modifier.fillMaxWidth().background(theme.surface, shape).padding(theme.spacing).testTag("chat-choices:${row.id}")
            .focusRequester(focus).focusable(live)
            .onPreviewKeyEvent { e ->
                if (!live || e.type != KeyEventType.KeyDown || q.options.isEmpty()) return@onPreviewKeyEvent false
                val digit = when (e.key) { Key.One -> 0; Key.Two -> 1; Key.Three -> 2; Key.Four -> 3; else -> -1 }
                when {
                    e.key == Key.DirectionDown -> { index = (index + 1).coerceAtMost(q.options.size - 1); true }
                    e.key == Key.DirectionUp -> { index = (index - 1).coerceAtLeast(0); true }
                    e.key == Key.Spacebar && q.multiSelect -> { toggle(index); true }
                    e.key == Key.Enter || e.key == Key.NumPadEnter -> { if (q.multiSelect) sendChecked() else pick(index); true }
                    digit in q.options.indices -> { if (q.multiSelect) toggle(digit) else pick(digit); true }
                    else -> false
                }
            },
        verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
    ) {
        ChatBubbleText(q.question)
        q.options.forEachIndexed { i, o ->
            val chosen = o.label in picked
            val box = if (q.multiSelect) (if (live) (if (i in checked) "☑ " else "☐ ") else (if (chosen) "☑ " else "☐ ")) else (if (chosen) "✓ " else "")
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Pill(
                    "$box${i + 1}. ${o.label}" + if (i == q.recommended && !q.multiSelect) " (recommended)" else "",
                    prominent = i == q.recommended, enabled = live,
                    modifier = Modifier.testTag("chat-choice:${row.id}:$i")
                        .let { if (live && i == index) it.border(2.dp, theme.text, shape) else it },
                ) { index = i; focus.requestFocus(); if (q.multiSelect) toggle(i) else pick(i) }
                if (o.detail.isNotEmpty()) Text(o.detail, style = theme.small(), modifier = Modifier.padding(start = theme.spacing))
            }
        }
        if (live && q.multiSelect) {
            Pill("Send the checked options", prominent = true, enabled = checked.isNotEmpty(), modifier = Modifier.testTag("chat-choice-send:${row.id}")) { sendChecked() }
        }
        if (live) {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically) {
                OutlinedTextField(
                    value = other, onValueChange = { other = it }, singleLine = true,
                    placeholder = { Text("Other…", style = theme.small()) },
                    modifier = Modifier.weight(1f).testTag("chat-choice-other:${row.id}")
                        .onPreviewKeyEvent { e ->
                            if (e.type == KeyEventType.KeyDown && (e.key == Key.Enter || e.key == Key.NumPadEnter)) {
                                if (other.isNotBlank()) model.answerChoices(row.id, other)
                                true
                            } else false
                        },
                )
                Pill("Send", enabled = other.isNotBlank(), modifier = Modifier.testTag("chat-choice-other-send:${row.id}")) { model.answerChoices(row.id, other) }
            }
        } else if (answer != null && q.options.none { it.label in picked }) {
            Text("Answered: $answer", style = theme.small(color = theme.muted))
        }
    }
    LaunchedEffect(live) { if (live) runCatching { focus.requestFocus() } }
}

@Composable
private fun ChatBubbleText(text: String) {
    val theme = LocalTheme.current
    Text(text, style = theme.body(FontWeight.SemiBold))
}

/** The agent's latest plan as a checklist. */
@Composable
private fun ChatPlanCard(items: List<ChatPlanItem>) {
    val theme = LocalTheme.current
    Column(Modifier.fillMaxWidth().background(theme.surface, RoundedCornerShape(theme.radius)).padding(theme.spacing).testTag("chat-plan"), verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text("Plan", style = theme.small(FontWeight.SemiBold))
        items.forEach { i ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text(when (i.status) { "done" -> "☑"; "doing" -> "◐"; else -> "☐" }, style = theme.body(color = if (i.status == "done") theme.ok else theme.muted))
                Text(i.text, style = theme.body().copy(textDecoration = if (i.status == "done") TextDecoration.LineThrough else TextDecoration.None))
            }
        }
    }
}

/** Messages typed while the agent replies: sent when the turn ends, removable until then. */
@Composable
private fun ChatQueued(model: MonitorModel) {
    val theme = LocalTheme.current
    model.chatComposer.queued.forEach { q ->
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth().testTag("chat-queued:${q.id}")) {
            Text("Queued", style = theme.small(FontWeight.SemiBold, theme.attention))
            Text(q.text, style = theme.small(), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
            Text("Remove", style = theme.small(color = theme.link), modifier = Modifier.clickable { model.chatComposer = model.chatComposer.removeQueued(q.id) }.testTag("chat-unqueue:${q.id}"))
        }
    }
}

/** Several lines; Return sends, Shift-Return adds a line; Up/Down in an empty field walk back through earlier messages; Stop (and Esc) while the agent works. */
@Composable
private fun ChatComposerView(model: MonitorModel, session: OwnerSessionTranscript) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    val draft = model.chatComposer.draft
    var field by remember { mutableStateOf(TextFieldValue(draft, TextRange(draft.length))) }
    // The composer changed the draft itself (a fenced paste, a recall, a seed, a send): follow it.
    LaunchedEffect(draft) { if (field.text != draft) field = TextFieldValue(draft, TextRange(draft.length)) }
    val suggestion = if (draft.isEmpty()) ChatControls.currentSuggestion(session) else null
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        BasicTextField(
            value = field,
            onValueChange = { new -> field = new; model.editChatDraft(new.text) },
            textStyle = theme.body(),
            decorationBox = { inner ->
                Box(Modifier.fillMaxWidth().background(theme.surface, shape).border(1.dp, theme.border, shape).padding(theme.spacing)) {
                    if (field.text.isEmpty()) Text(
                        suggestion?.let { "$it  —  Tab to use" } ?: "Write to the agent. Return sends, Shift-Return adds a line.",
                        style = theme.body(color = theme.muted), modifier = Modifier.testTag("chat-suggestion"),
                    )
                    inner()
                }
            },
            modifier = Modifier.fillMaxWidth().heightIn(min = 56.dp, max = 180.dp)
                .onPreviewKeyEvent { e ->
                    if (e.type != KeyEventType.KeyDown) return@onPreviewKeyEvent false
                    when {
                        (e.key == Key.Enter || e.key == Key.NumPadEnter) && e.isShiftPressed -> {
                            val t = field
                            val text = t.text.replaceRange(t.selection.min, t.selection.max, "\n")
                            field = TextFieldValue(text, TextRange(t.selection.min + 1))
                            model.editChatDraft(text)
                            true
                        }
                        e.key == Key.Enter || e.key == Key.NumPadEnter -> { model.submitChat(); true }
                        // Tab in an empty draft uses the suggested reply (unsent); otherwise it keeps its focus behaviour.
                        e.key == Key.Tab && !e.isShiftPressed -> model.useChatSuggestion()
                        // Up/Down walk the history in an empty draft or an unedited recalled entry; otherwise the cursor moves.
                        e.key == Key.DirectionUp && !e.isShiftPressed ->
                            model.chatComposer.historyUp(session.messages)?.let { model.chatComposer = it; true } ?: false
                        e.key == Key.DirectionDown && !e.isShiftPressed ->
                            model.chatComposer.historyDown(session.messages)?.let { model.chatComposer = it; true } ?: false
                        else -> false
                    }
                }
                .testTag("session-input"),
        )
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
            if (model.chatComposer.canUndoFence) {
                Text("Undo code block", style = theme.small(color = theme.link), modifier = Modifier.clickable { model.chatComposer = model.chatComposer.undoFence() }.testTag("chat-undo-fence"))
            }
            Spacer(Modifier.weight(1f))
            if (ChatControls.canStop(session)) Pill("Stop", modifier = Modifier.testTag("chat-stop")) { model.stopOwnerSession() }
            Pill(
                if (session.working) "Queue" else "Send", prominent = true, enabled = model.chatComposer.canSend && ChatControls.canWrite(session),
                modifier = Modifier.testTag("chat-send"),
            ) { model.submitChat() }
        }
    }
}

/** The owner-session dialog (s364, s1661): the chat, then End session and Close. */
@Composable
internal fun OwnerSessionDialog(model: MonitorModel) {
    val s = model.ownerSession
    // While a turn runs Esc is Stop's; otherwise it closes.
    val escape = { if (s != null && ChatControls.escapeStops(s)) model.stopOwnerSession() else model.closeOwnerSession() }
    AlertDialog(
        onDismissRequest = escape,
        modifier = Modifier.testTag("owner-session-sheet").widthIn(min = 600.dp, max = 860.dp).heightIn(min = 520.dp),
        properties = androidx.compose.ui.window.DialogProperties(usePlatformDefaultWidth = false),
        text = { ChatView(model, Modifier.fillMaxWidth()) },
        confirmButton = {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                TextButton(enabled = s?.let(ChatControls::canEnd) == true, onClick = { model.endOwnerSession() }, modifier = Modifier.testTag("chat-end")) { Text("End session") }
                TextButton(onClick = { model.closeOwnerSession() }) { Text("Close") }
            }
        },
    )
}

/** The ended sessions, each with Reopen. */
@Composable
internal fun SessionHistoryDialog(model: MonitorModel) {
    val theme = LocalTheme.current
    val entries = model.sessionHistory
    AlertDialog(
        onDismissRequest = { model.sessionHistoryOpen = false },
        modifier = Modifier.testTag("session-history").widthIn(min = 480.dp),
        title = { Text("Session history", style = theme.title()) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                if (entries == null) Text("Loading…", style = theme.small())
                else if (entries.isEmpty()) Text("No ended sessions.", style = theme.small())
                Column(Modifier.heightIn(max = 360.dp).verticalScrollIfNeeded()) {
                    entries?.forEach { e ->
                        Row(Modifier.fillMaxWidth().padding(vertical = 2.dp), verticalAlignment = Alignment.CenterVertically) {
                            Text(e.label, style = theme.body(), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                            TextButton(onClick = { model.reopenOwnerSession(e.id) }, modifier = Modifier.testTag("session-reopen:${e.id}")) { Text("Reopen") }
                        }
                    }
                }
                model.chatOpenError?.let { Text(it, style = theme.small(color = theme.attention)) }
                HandoffNoticeLine(model) { it.origin == SessionOrigin.History }
            }
        },
        confirmButton = { TextButton(onClick = { model.sessionHistoryOpen = false }) { Text("Close") } },
    )
}

private fun Modifier.verticalScrollIfNeeded(): Modifier = composed { verticalScroll(rememberScrollState()) }
