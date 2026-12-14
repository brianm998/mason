// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Button
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import mason.monitor.MonitorModel
import mason.monitor.PairRequest
import mason.monitor.allowPairRequest
import mason.monitor.denyPairRequest
import mason.monitor.mutePairRequests
import mason.v1.Banner

/**
 * A phone asks to pair: "Allow '<name>' to pair a phone?" with Owner, Viewer and Deny. Drawn on
 * owner monitors only; the daemon ends the request when any one of them answers, which clears
 * the banner on all of them. The name is the phone's own word, shown as plain text.
 */
@Composable
fun PairRequestRow(model: MonitorModel, b: Banner, sep: @Composable () -> Unit = {}) {
    val id = PairRequest.id(b.target) ?: return
    if (!model.canAct) return
    val theme = LocalTheme.current
    sep()
    Row(
        modifier = Modifier.fillMaxWidth().background(theme.slow.copy(alpha = 0.18f))
            .padding(horizontal = theme.spacingLarge, vertical = theme.spacing).testTag("pair-request:$id-banner"),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Text(b.text, style = theme.body(FontWeight.Medium), maxLines = 1, overflow = TextOverflow.Ellipsis,
            modifier = Modifier.weight(1f).testTag("pair-request:$id-text"))
        Button(onClick = { model.allowPairRequest(id, "owner") }, modifier = Modifier.testTag("pair-request:$id:owner")) { Text("Owner") }
        Box(Modifier.padding(horizontal = 2.dp))
        Button(onClick = { model.allowPairRequest(id, "viewer") }, modifier = Modifier.testTag("pair-request:$id:viewer")) { Text("Viewer") }
        Box(Modifier.padding(horizontal = 2.dp))
        OutlinedButton(onClick = { model.denyPairRequest(id) }, modifier = Modifier.testTag("pair-request:$id:deny")) { Text("Deny") }
        Box(Modifier.padding(horizontal = 2.dp))
        OutlinedButton(onClick = { model.mutePairRequests() }, modifier = Modifier.testTag("pair-request:$id:mute")) { Text("Mute 1 h") }
    }
}
