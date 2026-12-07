// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.DecisionCard
import mason.v1.OwnerStep

/**
 * The Instructions dialog (s1685): the steps a decision-card option needs the owner to run on
 * MASON's machines, one section each, with a chat below for when they turn out to be wrong.
 * The rules are in core (`InstructionsState`, `OwnerStepsRules`); this draws them.
 */
@Composable
fun InstructionsDialog(model: MonitorModel) {
    val theme = LocalTheme.current
    val s = model.instructions ?: return
    var showPrevious by remember { mutableStateOf(false) }
    var confirming by remember { mutableStateOf(false) }
    // The card as it stands now, to follow a revision.
    val live: DecisionCard? = model.home?.attention?.firstOrNull { it.task?.id == s.task && it.card != null }?.card
        ?: model.taskDetail?.card
    val liveVersion = live?.options?.getOrNull(s.option)?.steps_version ?: 0
    LaunchedEffect(liveVersion, live?.hash) { live?.let { model.followInstructions(it) } }
    AlertDialog(
        onDismissRequest = { model.closeInstructions() },
        modifier = Modifier.testTag("instructions-dialog").widthIn(min = 640.dp, max = 880.dp),
        properties = androidx.compose.ui.window.DialogProperties(usePlatformDefaultWidth = false),
        text = {
            Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
                InstructionsHeader(s)
                s.steps.forEachIndexed { i, step -> InstructionStepView(model, i, step, s.progress[i]) }
                s.previous?.let { p ->
                    Text(
                        if (showPrevious) "Hide the previous version" else "Show the previous version (${p.version})",
                        style = theme.small(FontWeight.SemiBold, theme.link),
                        modifier = Modifier.clickable { showPrevious = !showPrevious }.testTag("instructions-previous"),
                    )
                    if (showPrevious) SelectionContainer {
                        Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
                            p.steps.forEachIndexed { i, st -> Text("${i + 1}. ${OwnerStepsRules.hostName(st.host)}: ${OwnerStepsRules.oneLine(st)}", style = theme.mono()) }
                        }
                    }
                }
                InstructionsChatArea(model, s)
                model.instructionsError?.let { Text(it, style = theme.small(color = theme.attention), modifier = Modifier.testTag("instructions-error")) }
            }
        },
        dismissButton = {
            TextButton(onClick = { confirming = true }, modifier = Modifier.testTag("instructions-without")) { Text("Answer without doing them") }
        },
        confirmButton = {
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.CenterVertically) {
                if (!s.canSend) Text("${s.remaining} to go", style = theme.small())
                TextButton(onClick = { model.closeInstructions() }, modifier = Modifier.testTag("instructions-close")) { Text("Close") }
                Pill("Done: send answer", prominent = true, enabled = s.canSend, modifier = Modifier.testTag("instructions-done")) { model.sendInstructionsAnswer() }
            }
        },
    )
    if (confirming) AlertDialog(
        onDismissRequest = { confirming = false },
        title = { Text("Answer without doing them?") },
        text = { Text("The agent is told you picked this option and did none of its steps.", style = theme.body()) },
        confirmButton = { TextButton(onClick = { confirming = false; model.answerWithoutSteps() }) { Text("Answer without doing them") } },
        dismissButton = { TextButton(onClick = { confirming = false }) { Text("Keep the instructions") } },
    )
}

@Composable
private fun InstructionsHeader(s: InstructionsState) {
    val theme = LocalTheme.current
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        Text(s.question, style = theme.title(), modifier = Modifier.testTag("instructions-question"))
        Text("Your choice: ${s.label}", style = theme.body(FontWeight.SemiBold), modifier = Modifier.testTag("instructions-option"))
        if (s.revised) Text("revised (version ${s.version})", style = theme.small(FontWeight.SemiBold, theme.attention), modifier = Modifier.testTag("instructions-revised"))
    }
}

@Composable
private fun InstructionStepView(model: MonitorModel, index: Int, step: OwnerStep, progress: OwnerStepProgress) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    val copy = model.copier ?: ::copyToClipboard
    Column(
        Modifier.fillMaxWidth().background(theme.attentionTint.copy(alpha = 0.4f), shape).padding(theme.spacing).testTag("instructions-step:$index"),
        verticalArrangement = Arrangement.spacedBy(theme.spacingSmall),
    ) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall), verticalAlignment = Alignment.CenterVertically) {
            Text("Step ${index + 1}", style = theme.body(FontWeight.SemiBold))
            Text(
                OwnerStepsRules.hostName(step.host), style = theme.small(FontWeight.SemiBold, theme.text),
                modifier = Modifier.background(theme.attentionTint, RoundedCornerShape(50)).border(1.dp, theme.attention, RoundedCornerShape(50))
                    .padding(horizontal = theme.spacingSmall).testTag("instructions-step:$index:host"),
            )
        }
        if (step.dir.isNotEmpty()) SelectionContainer { Text("in ${step.dir}", style = theme.mono()) }
        SelectionContainer {
            Text(step.run, style = theme.mono(theme.text), modifier = Modifier.fillMaxWidth().background(theme.surface, shape).padding(theme.spacingSmall))
        }
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            Pill("Copy", modifier = Modifier.testTag("instructions-step:$index:copy")) { copy(step.run) }
            Pill("Copy as one line", modifier = Modifier.testTag("instructions-step:$index:copy-line")) { copy(OwnerStepsRules.oneLine(step)) }
        }
        if (step.why.isNotEmpty()) Text(step.why, style = theme.small())
        if (step.expect_.isNotEmpty()) Text("Expect: ${step.expect_}", style = theme.small())
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
            tick(model, index, "Done", StepStatus.DONE, progress)
            tick(model, index, "Skipped", StepStatus.SKIPPED, progress)
            tick(model, index, "I changed it", StepStatus.CHANGED, progress)
        }
        if (progress.status == StepStatus.CHANGED || progress.note.isNotEmpty()) {
            BasicTextField(
                value = progress.note,
                onValueChange = { n -> model.mutateInstructions { it.setNote(index, n) } },
                textStyle = theme.body(),
                decorationBox = { inner ->
                    Box(Modifier.fillMaxWidth().background(theme.background, shape).border(1.dp, theme.border, shape).padding(theme.spacing)) {
                        if (progress.note.isEmpty()) Text("What did you change?", style = theme.body(color = theme.muted))
                        inner()
                    }
                },
                modifier = Modifier.fillMaxWidth().testTag("instructions-step:$index:note"),
            )
        }
    }
}

@Composable
private fun tick(model: MonitorModel, index: Int, title: String, status: StepStatus, progress: OwnerStepProgress) {
    val theme = LocalTheme.current
    val on = progress.status == status
    Row(
        Modifier.clickable { model.mutateInstructions { it.set(index, status) } }.testTag("instructions-step:$index:${status.wire}"),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Text(if (on) "☑" else "☐", style = theme.body())
        Text(title, style = theme.body())
    }
}

/**
 * The chat under the steps: a plain box until the owner writes (no agent turn is spent on a
 * dialog that is simply followed), then the chat on the option's steps session.
 */
@Composable
private fun InstructionsChatArea(model: MonitorModel, s: InstructionsState) {
    val theme = LocalTheme.current
    val shape = RoundedCornerShape(theme.radius)
    var draft by remember { mutableStateOf("") }
    fun send() { val t = draft; draft = ""; model.writeToStepsChat(t) }
    Column(verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        HorizontalDivider(color = theme.border)
        val id = s.session
        if (id != null && model.ownerSessionDialog == id) {
            ChatView(model, Modifier.fillMaxWidth().heightIn(min = 280.dp, max = 420.dp))
        } else {
            Text("Something wrong or unclear? Ask the agent; it can correct the steps.", style = theme.small())
            Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing), verticalAlignment = Alignment.Top) {
                BasicTextField(
                    value = draft,
                    onValueChange = { draft = it },
                    textStyle = theme.body(),
                    decorationBox = { inner ->
                        Box(Modifier.fillMaxWidth().background(theme.background, shape).border(1.dp, theme.border, shape).padding(theme.spacing)) {
                            if (draft.isEmpty()) Text("Write to the agent…", style = theme.body(color = theme.muted))
                            inner()
                        }
                    },
                    modifier = Modifier.weight(1f).testTag("instructions-chat-draft"),
                )
                Pill("Send", enabled = draft.isNotBlank(), modifier = Modifier.testTag("instructions-chat-send")) { send() }
            }
        }
    }
}
