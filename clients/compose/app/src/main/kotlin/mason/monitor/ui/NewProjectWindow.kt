// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*

/**
 * The New Project window (File > New Project…): the chat with the setup agent on the left; the
 * brief, the machines, the setup steps, Create and the starter tasks on the right. Desktop only,
 * like Add Project. The rules and the words are in core (`NewProjectState`, `NewProjectRules`,
 * `NewProjectWords`); this draws them, in the same order and words as the Swift window (#2118).
 */
@Composable
fun NewProjectWindow(model: MonitorModel) {
    val theme = LocalTheme.current
    val s = model.newProject
    // The chat is the model's one owner-session dialog: take it back if something else used it
    // while the window was closed.
    LaunchedEffect(s?.session, model.ownerSessionDialog) {
        val id = s?.session
        if (id != null && !s.starting && model.ownerSessionDialog != id) model.attachNewProject(id)
    }
    Box(Modifier.fillMaxSize().background(theme.background).testTag("new-project-window")) {
        when {
            s == null -> NewProjectStart(model)
            s.starting -> Text(
                "Starting the session…", style = theme.body(color = theme.muted),
                modifier = Modifier.align(Alignment.Center),
            )
            else -> NewProjectContent(model, s)
        }
    }
}

@Composable
private fun NewProjectStart(model: MonitorModel) {
    var mode by remember { mutableStateOf(NewProjectMode.DESIGN) }
    var prompt by remember { mutableStateOf("") }
    NewProjectStartView(model, mode, { mode = it }, prompt, { prompt = it })
}

/** The start screen: the choice, then (for a design) the large description editor. State is passed in so a test can draw either choice. */
@Composable
internal fun NewProjectStartView(
    model: MonitorModel, mode: NewProjectMode, setMode: (NewProjectMode) -> Unit, prompt: String, setPrompt: (String) -> Unit,
) {
    val theme = LocalTheme.current
    var loadError by remember { mutableStateOf<String?>(null) }
    Column(
        Modifier.fillMaxSize().padding(theme.spacingLarge).let { if (mode == NewProjectMode.DESIGN) it else it.widthIn(max = 640.dp) },
        verticalArrangement = Arrangement.spacedBy(theme.spacing),
    ) {
        Text(NewProjectWords.title, style = theme.title())
        Text(NewProjectWords.startQuestion, style = theme.body(FontWeight.SemiBold))
        StartChoice(mode == NewProjectMode.DESIGN, NewProjectWords.designChoice, NewProjectWords.designChoiceNote, "new-project-mode:design") { setMode(NewProjectMode.DESIGN) }
        StartChoice(mode == NewProjectMode.SKELETON, NewProjectWords.skeletonChoice, NewProjectWords.skeletonChoiceNote, "new-project-mode:skeleton") { setMode(NewProjectMode.SKELETON) }
        if (mode == NewProjectMode.DESIGN) {
            // At least 12 lines tall (a line is about 24 dp with padding), and takes the rest of the window.
            OutlinedTextField(
                prompt, setPrompt,
                placeholder = { Text(NewProjectWords.descriptionHint) },
                modifier = Modifier.fillMaxWidth().weight(1f).heightIn(min = 12 * 24.dp).testTag("new-project-prompt"),
            )
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                Pill(NewProjectWords.loadFromFile, modifier = Modifier.testTag("new-project-load")) {
                    loadTextFile()?.let { r -> r.onSuccess { setPrompt(it); loadError = null }.onFailure { loadError = "Could not read the file." } }
                }
                loadError?.let { Text(it, style = theme.small(color = theme.attention)) }
            }
        } else Spacer(Modifier.weight(1f))
        model.ownerSessionError?.let { Text(it, style = theme.small(color = theme.attention)) }
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
            Pill(
                NewProjectWords.start, prominent = true,
                enabled = model.canStartNewProject && NewProjectRules.canStart(mode, prompt),
                modifier = Modifier.testTag("new-project-start"),
            ) { model.startNewProject(if (mode == NewProjectMode.DESIGN) prompt else "", mode) }
        }
    }
}

@Composable
private fun StartChoice(selected: Boolean, title: String, note: String, tag: String, onClick: () -> Unit) {
    val theme = LocalTheme.current
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onClick).testTag(tag),
        horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.Top,
    ) {
        Text(if (selected) "◉" else "○", style = theme.body())
        Column {
            Text(title, style = theme.body(FontWeight.SemiBold))
            Text(note, style = theme.small(color = theme.muted))
        }
    }
}

/** A text or Markdown file picker (JFileChooser); null when cancelled. Runs on the UI thread, from a click. */
private fun loadTextFile(): Result<String>? {
    val c = javax.swing.JFileChooser().apply {
        fileFilter = javax.swing.filechooser.FileNameExtensionFilter("Text or Markdown", "txt", "md", "markdown")
    }
    if (c.showOpenDialog(null) != javax.swing.JFileChooser.APPROVE_OPTION) return null
    return runCatching { c.selectedFile.readText() }
}

/** The wizard drawn from a state value, so a test can draw any state. */
@Composable
internal fun NewProjectContent(model: MonitorModel, state: NewProjectState) {
    val theme = LocalTheme.current
    var showSteps by remember { mutableStateOf(false) }
    var editing by remember { mutableStateOf<Pair<Int, StarterTask>?>(null) }
    Row(Modifier.fillMaxSize().padding(theme.spacingLarge), horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge)) {
        ChatView(model, Modifier.weight(1f).fillMaxHeight().widthIn(min = 420.dp))
        Column(Modifier.width(430.dp).fillMaxHeight().verticalScroll(rememberScrollState()).padding(end = theme.spacing)) {
            NewProjectColumn(model, state, open = { showSteps = true }, edit = { n, t -> editing = n to t })
        }
    }
    if (showSteps) NewProjectInstructions(model) { showSteps = false }
    editing?.let { (n, t) -> StarterTaskEditDialog(model, n, t) { editing = null } }
}

/** The right-hand column: its own view so a test can draw it without the scroll view. */
@Composable
internal fun NewProjectColumn(
    model: MonitorModel, state: NewProjectState, open: () -> Unit = {}, edit: (Int, StarterTask) -> Unit = { _, _ -> },
) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingLarge)) {
        BriefSection(model, state.brief)
        MachinesSection(model, state)
        SetupSection(state, open)
        if (state.isDesign && state.created == null) SpecificationSection(model, state)
        CreateSection(model, state)
        if (state.showsPlan) NewProjectPlanSection(model, state)
        if (!state.isDesign && state.tasks.tasks.isNotEmpty()) StarterTasksSection(model, state, edit)
    }
}

@Composable
private fun SectionBox(title: String, content: @Composable ColumnScope.() -> Unit) {
    val theme = LocalTheme.current
    Column(Modifier.fillMaxWidth().testTag("new-project-section:$title"), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        Text(title, style = theme.body(FontWeight.SemiBold))
        content()
    }
}

@Composable
internal fun BriefSection(model: MonitorModel, brief: NewProjectBrief) {
    val theme = LocalTheme.current
    SectionBox(NewProjectWords.brief) {
        if (brief.fields.isEmpty()) Text("Filled in as the agent learns what you want.", style = theme.small())
        brief.fields.forEach { f ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.Top) {
                Text(f.label, style = theme.small(FontWeight.SemiBold), modifier = Modifier.width(96.dp))
                SelectionContainer(Modifier.weight(1f)) { Text(f.value.ifEmpty { "—" }, style = theme.body()) }
                // A field changes only by asking in the chat.
                Text(
                    "✎", style = theme.body(color = theme.muted),
                    modifier = Modifier.clickable { model.editChatDraft(NewProjectWords.change(f.label.lowercase())) }
                        .testTag("new-project-brief:${f.key}:edit"),
                )
            }
        }
    }
}

@Composable
internal fun VerdictBadge(verdict: MachineVerdict) {
    val theme = LocalTheme.current
    val color = when (verdict) {
        MachineVerdict.BUILDS_AND_TESTS -> theme.ok
        MachineVerdict.BUILDS_ONLY -> theme.slow
        MachineVerdict.CANNOT -> theme.attention
    }
    val shape = RoundedCornerShape(50)
    Text(
        NewProjectWords.verdict(verdict), style = theme.small(FontWeight.SemiBold, theme.text),
        modifier = Modifier.background(color.copy(alpha = 0.15f), shape).border(1.dp, color, shape).padding(horizontal = theme.spacingSmall),
    )
}

@Composable
internal fun MachinesSection(model: MonitorModel, state: NewProjectState) {
    val theme = LocalTheme.current
    SectionBox(NewProjectWords.machines) {
        val a = state.assessment
        if (a != null) {
            a.machines.forEach { m ->
                Column(Modifier.testTag("new-project-machine:${m.machine}")) {
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically) {
                        Text(m.machine, style = theme.body(FontWeight.SemiBold))
                        VerdictBadge(m.verdict)
                    }
                    if (m.why.isNotEmpty()) Text(m.why, style = theme.small())
                    m.missing.forEach { Text("Missing: ${it.what}" + if (it.how.isEmpty()) "" else " — ${it.how}", style = theme.small(color = theme.text)) }
                }
            }
        } else Text("Not checked yet.", style = theme.small())
        if (state.blocked) {
            SelectionContainer {
                Text(
                    state.blockedReason ?: "No machine can test this project.", style = theme.small(color = theme.attention),
                    modifier = Modifier.testTag("new-project-blocked"),
                )
            }
        }
        Pill(NewProjectWords.recheck, enabled = !state.assessing && state.session != null, modifier = Modifier.testTag("new-project-recheck")) {
            model.assessNewProject()
        }
    }
}

@Composable
internal fun SetupSection(state: NewProjectState, open: () -> Unit) {
    val theme = LocalTheme.current
    SectionBox(NewProjectWords.setup) {
        if (state.steps.steps.isEmpty()) Text("No steps for you yet.", style = theme.small())
        else {
            Pill(state.steps.label, modifier = Modifier.testTag("new-project-steps"), onClick = open)
            Text(
                NewProjectWords.checks(state.steps.passedCount, state.steps.failed),
                style = theme.small(color = if (state.steps.failed > 0) theme.attention else theme.muted),
            )
        }
    }
}

@Composable
internal fun SpecificationSection(model: MonitorModel, state: NewProjectState) {
    val theme = LocalTheme.current
    val spec = state.spec ?: NewProjectSpec()
    var confirmFallBack by remember { mutableStateOf(false) }
    var confirmCancel by remember { mutableStateOf(false) }
    SectionBox(NewProjectWords.specification) {
        Text(
            NewProjectWords.specState(spec.state),
            style = theme.body(
                FontWeight.SemiBold,
                when { spec.approved -> theme.ok; spec.state == NewProjectSpec.State.BLOCKED -> theme.attention; else -> theme.text },
            ),
            modifier = Modifier.testTag("new-project-spec-state"),
        )
        val why = spec.why
        if (why != null && spec.state == NewProjectSpec.State.BLOCKED) {
            SelectionContainer { Text(why, style = theme.small(color = theme.attention), modifier = Modifier.testTag("new-project-spec-why")) }
        }
        spec.shownProblems.forEach { p ->
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                Text("•", style = theme.small(color = theme.slow))
                SelectionContainer { Text(p, style = theme.small(color = theme.slow)) }
            }
        }
        val text = spec.text
        if (spec.state == NewProjectSpec.State.PROPOSED && text != null) {
            Column(
                Modifier.fillMaxWidth().heightIn(min = 160.dp, max = 280.dp).background(theme.surface, RoundedCornerShape(theme.radius))
                    .verticalScroll(rememberScrollState()).padding(theme.spacing).testTag("new-project-spec-text"),
                verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
            ) { MarkdownBlocks(model, text) }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            Pill(NewProjectWords.approveSpec, prominent = true, enabled = state.canApproveSpec, modifier = Modifier.testTag("new-project-spec-approve")) {
                model.approveNewProjectSpec()
            }
            Pill(NewProjectWords.fallBack, enabled = state.canFallBack, modifier = Modifier.testTag("new-project-fallback")) { confirmFallBack = true }
            Pill(NewProjectWords.cancelProject, enabled = state.canCancel, modifier = Modifier.testTag("new-project-cancel")) { confirmCancel = true }
        }
    }
    if (confirmFallBack) ConfirmDialog(NewProjectWords.fallBackConfirm, NewProjectWords.fallBack, "new-project-fallback-confirm", { confirmFallBack = false }) {
        model.fallBackNewProject()
    }
    if (confirmCancel) ConfirmDialog(NewProjectWords.cancelProjectConfirm, NewProjectWords.cancelProject, "new-project-cancel-confirm", { confirmCancel = false }) {
        model.cancelNewProject()
    }
}

@Composable
private fun ConfirmDialog(message: String, action: String, tag: String, close: () -> Unit, run: () -> Unit) {
    AlertDialog(
        onDismissRequest = close,
        modifier = Modifier.testTag(tag),
        text = { Text(message) },
        confirmButton = { TextButton(onClick = { close(); run() }, modifier = Modifier.testTag("$tag:yes")) { Text(action) } },
        dismissButton = { TextButton(onClick = close) { Text("Keep going") } },
    )
}

/** Markdown blocks (headings, paragraphs, lists, code) as the chat draws them. */
@Composable
private fun MarkdownBlocks(model: MonitorModel, text: String) {
    val theme = LocalTheme.current
    ChatMarkdown.blocks(text).forEach { b ->
        when (b) {
            is ChatBlock.Heading -> InlineMarkdown(model, b.text, if (b.level <= 1) theme.title() else theme.body(FontWeight.SemiBold))
            is ChatBlock.Paragraph -> InlineMarkdown(model, b.text, theme.body())
            is ChatBlock.ListBlock -> Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                b.items.forEachIndexed { i, item ->
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                        Text(if (b.ordered) "${i + 1}." else "•", style = theme.body(color = theme.muted))
                        InlineMarkdown(model, item, theme.body())
                    }
                }
            }
            is ChatBlock.Code -> SelectionContainer { Text(b.text, style = theme.mono()) }
        }
    }
}

@Composable
private fun InlineMarkdown(model: MonitorModel, s: String, style: androidx.compose.ui.text.TextStyle) {
    val theme = LocalTheme.current
    val base = remember(s, theme.dark) { inlineMarkdown(s, theme.surface) }
    LinkedText(model, s, style, Modifier, selectable = true, base = base)
}

@Composable
internal fun NewProjectPlanSection(model: MonitorModel, state: NewProjectState) {
    val theme = LocalTheme.current
    val plan = state.plan ?: NewProjectPlan()
    SectionBox(NewProjectWords.plan) {
        if (plan.failed) {
            SelectionContainer {
                Text(plan.why ?: "The planning session failed.", style = theme.small(color = theme.attention), modifier = Modifier.testTag("new-project-plan-failed"))
            }
            Pill(NewProjectWords.retryPlanning, enabled = state.canRetryPlan, modifier = Modifier.testTag("new-project-plan-retry")) { model.retryNewProjectPlan() }
        } else if (plan.tasks.isEmpty()) {
            Text(NewProjectWords.planning, style = theme.small(color = theme.muted), modifier = Modifier.testTag("new-project-planning"))
        }
        if (plan.session != null) {
            Text(
                NewProjectWords.openPlanningChat, style = theme.small(color = theme.link),
                modifier = Modifier.clickable { model.openNewProjectPlanChat() }.testTag("new-project-plan-chat"),
            )
        }
        plan.firstIteration?.takeIf { it.number == 1L }?.let {
            Text(it.label, style = theme.small(FontWeight.SemiBold), modifier = Modifier.testTag("new-project-plan-progress"))
        }
        plan.milestones.forEach { m ->
            Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Text(NewProjectWords.milestone(m.number), style = theme.body(FontWeight.SemiBold))
                m.tasks.forEach { t ->
                    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), modifier = Modifier.testTag("new-project-plan-task:${t.id}")) {
                        LinkedText(model, "#${t.id}", theme.small(color = theme.ok))
                        Text(t.title, style = theme.body(), modifier = Modifier.weight(1f))
                        t.state?.let { st -> Text(st.replace('_', ' '), style = theme.small(color = if (st == "landed") theme.ok else theme.muted)) }
                    }
                }
            }
        }
    }
}

@Composable
internal fun CreateSection(model: MonitorModel, state: NewProjectState) {
    val theme = LocalTheme.current
    val uri = LocalUriHandler.current
    SectionBox(NewProjectWords.create) {
        val c = state.created
        if (c != null) {
            Text("Created ${c.project}", style = theme.body(FontWeight.SemiBold), modifier = Modifier.testTag("new-project-created"))
            SelectionContainer { Text(c.dir, style = theme.mono()) }
            c.url?.let { u -> Text(u, style = theme.small(color = theme.link), modifier = Modifier.clickable { runCatching { uri.openUri(u) } }) }
            c.warnings.forEach { Text(it, style = theme.small(color = theme.attention)) }
            Pill(NewProjectWords.openProject, modifier = Modifier.testTag("new-project-open")) { model.openNewProjectCreated() }
        } else {
            Pill(NewProjectWords.create, prominent = true, enabled = state.canCreate, modifier = Modifier.testTag("new-project-create")) {
                model.createNewProject()
            }
            state.createDisabledReason?.let { Text(it, style = theme.small(color = if (state.createReasonNeedsOwner) theme.attention else theme.muted), modifier = Modifier.testTag("new-project-why-not")) }
        }
        state.progress.forEach { Text(it, style = theme.small()) }
        state.error?.let {
            SelectionContainer { Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("new-project-error")) }
        }
    }
}

@Composable
internal fun StarterTasksSection(model: MonitorModel, state: NewProjectState, edit: (Int, StarterTask) -> Unit) {
    val theme = LocalTheme.current
    SectionBox(NewProjectWords.starterTasks) {
        state.tasks.tasks.forEachIndexed { i, t -> StarterTaskRow(model, state, i + 1, t, edit) }
        if (state.approved.isNotEmpty()) {
            LinkedText(model, "Filed: " + state.approved.joinToString(", ") { "#$it" }, theme.small(color = theme.ok))
        }
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            Pill(NewProjectWords.approveAll, enabled = state.canApprove, modifier = Modifier.testTag("new-project-approve-all")) {
                model.approveStarterTasks(all = true)
            }
            Pill(
                NewProjectWords.approveSelected, enabled = state.canApprove && state.selectedTasks.isNotEmpty(),
                modifier = Modifier.testTag("new-project-approve-selected"),
            ) { model.approveStarterTasks() }
        }
        if (state.created == null) Text("Create the project first; then approve.", style = theme.small())
    }
}

@Composable
private fun StarterTaskRow(model: MonitorModel, state: NewProjectState, n: Int, t: StarterTask, edit: (Int, StarterTask) -> Unit) {
    val theme = LocalTheme.current
    val open = t.key in state.expandedTasks
    Column(
        Modifier.padding(start = theme.spacingLarge * state.tasks.depth(t)).testTag("new-project-task:$n"),
        verticalArrangement = Arrangement.spacedBy(2.dp),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically) {
            Text(
                if (t.key in state.selectedTasks) "☑" else "☐", style = theme.body(),
                modifier = Modifier.clickable(enabled = t.filed == null) { model.selectStarterTask(t.key) }.testTag("new-project-task:$n:select"),
            )
            Text(
                (if (open) "▾ " else "▸ ") + "$n. ${t.title}", style = theme.body(FontWeight.SemiBold),
                modifier = Modifier.weight(1f).clickable { model.expandStarterTask(t.key) }.testTag("new-project-task:$n:expand"),
            )
            val f = t.filed
            if (f != null) LinkedText(model, "#$f", theme.small(color = theme.ok))
            else {
                Text("Edit", style = theme.small(FontWeight.SemiBold, theme.link), modifier = Modifier.clickable { edit(n, t) }.testTag("new-project-task:$n:edit"))
                Text("Remove", style = theme.small(FontWeight.SemiBold, theme.link), modifier = Modifier.clickable { model.removeStarterTask(n) }.testTag("new-project-task:$n:remove"))
            }
        }
        if (open) SelectionContainer { Text(t.body, style = theme.small(), modifier = Modifier.testTag("new-project-task:$n:body")) }
    }
}

@Composable
private fun StarterTaskEditDialog(model: MonitorModel, n: Int, task: StarterTask, close: () -> Unit) {
    var title by remember { mutableStateOf(task.title) }
    var text by remember { mutableStateOf(task.body) }
    val theme = LocalTheme.current
    AlertDialog(
        onDismissRequest = close,
        modifier = Modifier.testTag("new-project-task-edit").widthIn(min = 560.dp),
        properties = androidx.compose.ui.window.DialogProperties(usePlatformDefaultWidth = false),
        title = { Text("Edit task $n", style = theme.title()) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                OutlinedTextField(title, { title = it }, singleLine = true, label = { Text("Title") }, modifier = Modifier.fillMaxWidth().testTag("new-project-task-edit:title"))
                OutlinedTextField(text, { text = it }, minLines = 8, maxLines = 14, modifier = Modifier.fillMaxWidth().testTag("new-project-task-edit:body"))
            }
        },
        confirmButton = {
            Pill("Save", prominent = true, enabled = title.isNotBlank() && text.isNotBlank(), modifier = Modifier.testTag("new-project-task-edit:save")) {
                model.editStarterTask(n, title, text); close()
            }
        },
        dismissButton = { TextButton(onClick = close) { Text("Cancel") } },
    )
}

/**
 * The Instructions dialog for the session's own steps: the same sections as `InstructionsDialog`
 * (machine badge, directory, command with Copy, why, expect), plus the step's page and the last
 * result of its check. The chat below is the window's own: it writes to the New Project session.
 */
@Composable
internal fun NewProjectInstructions(model: MonitorModel, close: () -> Unit) {
    val theme = LocalTheme.current
    val state = model.newProject ?: NewProjectState()
    AlertDialog(
        onDismissRequest = close,
        modifier = Modifier.testTag("instructions-dialog").widthIn(min = 640.dp, max = 880.dp),
        properties = androidx.compose.ui.window.DialogProperties(usePlatformDefaultWidth = false),
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                Text(state.steps.label, style = theme.title())
                if (state.steps.why.isNotEmpty()) Text(state.steps.why, style = theme.body(color = theme.muted))
                if (state.stepsRevised) {
                    Text("revised (version ${state.steps.version})", style = theme.small(FontWeight.SemiBold, theme.attention), modifier = Modifier.testTag("instructions-revised"))
                }
                Text(NewProjectWords.secretNote, style = theme.small())
                state.steps.steps.forEach { NewProjectStepView(model, it) }
                HorizontalDivider(color = theme.border)
                ChatView(model, Modifier.fillMaxWidth().heightIn(min = 280.dp, max = 420.dp))
                state.error?.let { Text(it, style = theme.small(color = theme.attention)) }
            }
        },
        confirmButton = {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                Text(NewProjectWords.checks(state.steps.passedCount, state.steps.failed), style = theme.small())
                TextButton(onClick = close, modifier = Modifier.testTag("instructions-close")) { Text("Close") }
            }
        },
    )
}

@Composable
internal fun NewProjectStepView(model: MonitorModel, step: NewProjectStep) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    val uri = LocalUriHandler.current
    val copy = model.copier ?: ::copyToClipboard
    Column(
        Modifier.fillMaxWidth().background(theme.attentionTint.copy(alpha = 0.4f), shape).padding(theme.spacing).testTag("new-project-step:${step.n}"),
        verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically) {
            Text("Step ${step.n}", style = theme.body(FontWeight.SemiBold))
            Text(
                OwnerStepsRules.hostName(step.host), style = theme.small(FontWeight.SemiBold, theme.text),
                modifier = Modifier.background(theme.attentionTint, RoundedCornerShape(50)).border(1.dp, theme.attention, RoundedCornerShape(50))
                    .padding(horizontal = theme.spacingSmall),
            )
        }
        if (step.dir.isNotEmpty()) SelectionContainer { Text("in ${step.dir}", style = theme.mono()) }
        if (step.run.isNotEmpty()) {
            SelectionContainer {
                Text(step.run, style = theme.mono(theme.text), modifier = Modifier.fillMaxWidth().background(theme.surface, shape).padding(theme.spacingSmall))
            }
            Pill("Copy", modifier = Modifier.testTag("new-project-step:${step.n}:copy")) { copy(step.run) }
        }
        if (step.url.isNotEmpty()) {
            Pill("Open in browser", modifier = Modifier.testTag("new-project-step:${step.n}:open")) { runCatching { uri.openUri(step.url) } }
        }
        if (step.why.isNotEmpty()) Text(step.why, style = theme.small())
        if (step.expect.isNotEmpty()) Text("Expect: ${step.expect}", style = theme.small())
        if (step.hasCheck) Text("Check: ${step.check}", style = theme.mono())
        step.checkWords?.let { w ->
            SelectionContainer {
                Text(
                    w, modifier = Modifier.testTag("new-project-step:${step.n}:check"),
                    style = theme.small(
                        FontWeight.SemiBold,
                        when (step.checkStatus) { "ok" -> theme.ok; "failed" -> theme.attention; else -> theme.slow },
                    ),
                )
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
            Pill("Done", prominent = true, modifier = Modifier.testTag("new-project-step:${step.n}:done")) { model.markNewProjectStep(step.n, "done") }
            Pill("Skip", modifier = Modifier.testTag("new-project-step:${step.n}:skip")) { model.markNewProjectStep(step.n, "skipped") }
            if (step.state != "pending") Text(step.state, style = theme.small())
        }
    }
}
