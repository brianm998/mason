// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import mason.monitor.*

/** Settings, first section: where an agent session opens. Kept by this monitor, not the daemon. Not on Android. */
@Composable
internal fun AgentSessionsBody(model: MonitorModel) {
    SettingChoice(
        "Open agent sessions in", "settings:agent-sessions", model.sessionTarget.title,
        options = SessionTarget.entries.map { it.title },
    ) { picked -> model.chooseSessionTarget(SessionTarget.entries.first { it.title == picked }) }
}

/** The one line about a session that was asked for, where its button is, with Copy brief when the app was given no prompt. */
@Composable
internal fun HandoffNoticeLine(model: MonitorModel, shows: (HandoffNotice) -> Boolean) {
    val theme = LocalTheme.current
    val n = model.handoffNotice?.takeIf(shows) ?: return
    Column {
        Text(n.text, style = theme.small(color = theme.muted), modifier = Modifier.testTag("handoff-notice"))
        if (n.briefFile != null) {
            TextButton(onClick = { model.copyBrief() }, modifier = Modifier.testTag("handoff-copy-brief")) { Text("Copy brief") }
        }
    }
}

/** Open again, Done and Continue in MASON, for a handed-off session. */
@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun HandoffControls(model: MonitorModel, session: Long, origin: SessionOrigin) {
    val theme = LocalTheme.current
    FlowRow(horizontalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        if (model.canHandOff) {
            TextButton(onClick = { model.openAgain(session, origin) }, modifier = Modifier.testTag("handoff-open-again:$session")) { Text("Open again") }
        }
        TextButton(enabled = model.canAct, onClick = { model.endHandoff(session) }, modifier = Modifier.testTag("handoff-done:$session")) { Text("Done") }
        TextButton(enabled = model.canAct, onClick = { model.continueInMason(session) }, modifier = Modifier.testTag("handoff-continue:$session")) { Text("Continue in MASON") }
    }
}
