// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.Downloads

/**
 * The Downloads page (D6): downloads over time by day, week or month, the platforms, and a table
 * per release. The daemon computes every number; [DownloadsRules] words and lays them out.
 * [readOnly] is the phone: the chart and the table, without expanding a row to its assets.
 */
@Composable
fun DownloadsPage(model: MonitorModel, readOnly: Boolean = false) {
    val theme = LocalTheme.current
    Scrolling(model) {
        Column(Modifier.testTag(DownloadsRules.PAGE_ID), verticalArrangement = Arrangement.spacedBy(theme.spacing)) {
            Text("Downloads", style = theme.title())
            val d = model.downloads
            when {
                model.project.isEmpty() -> Text("Pick a project to see its downloads", style = theme.body(color = theme.muted))
                d == null -> Text("Loading downloads…", style = theme.body(color = theme.muted))
                else -> DownloadsContent(model, d, readOnly)
            }
        }
    }
}

@Composable
private fun DownloadsContent(model: MonitorModel, d: Downloads, readOnly: Boolean) {
    val theme = LocalTheme.current
    val other = model.downloadsOther
    if (!d.has_repo) {
        Text(DownloadsRules.emptyText(d, other) ?: "", style = theme.body(color = theme.muted), modifier = Modifier.testTag("downloads:empty"))
        return
    }
    Column(Modifier.semantics(mergeDescendants = true) {}.testTag(DownloadsRules.HEADER_ID)) {
        DownloadsRules.headerLine(d, other)?.let { Text(it, style = theme.body(FontWeight.SemiBold)) }
        Text(
            listOfNotNull(DownloadsRules.trackingLine(d), DownloadsRules.asOfText(d)).joinToString(" · "),
            style = theme.small(color = theme.muted),
        )
    }
    d.notes.forEach { Text(it, style = theme.small(color = theme.muted)) }
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        DownloadsRules.UNITS.forEach { u ->
            val on = u == model.downloadsBy
            TextButton(onClick = { model.pickDownloadsBy(u) }, modifier = Modifier.testTag(DownloadsRules.byId(u))) {
                Text(u.replaceFirstChar { it.uppercase() }, style = theme.body(if (on) FontWeight.Bold else FontWeight.Normal, if (on) theme.text else theme.accent))
            }
        }
    }
    DownloadsChart(DownloadsRules.bars(d))
    Row(horizontalArrangement = Arrangement.spacedBy(theme.spacing)) {
        DownloadsRules.PLATFORMS.forEach { p ->
            Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                Box(Modifier.size(10.dp).background(downloadsColor(p, theme)))
                Text(p, style = theme.small())
            }
        }
    }
    DownloadsRules.beforeNote(d)?.let { Text(it, style = theme.body(), modifier = Modifier.testTag(DownloadsRules.BEFORE_ID)) }
    val shares = DownloadsRules.shares(d)
    if (shares.isNotEmpty()) {
        Row(horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge)) {
            shares.forEach { s ->
                Text("${s.name} ${s.total} (${s.percent}%)", style = theme.body(), modifier = Modifier.testTag(DownloadsRules.platformId(s.name)))
            }
        }
    }
    DownloadsRules.emptyText(d, other)?.let { Text(it, style = theme.body(color = theme.muted), modifier = Modifier.testTag("downloads:empty")) }
    DownloadsTable(d, other, readOnly)
    TextButton(onClick = { model.pickDownloadsOther(!other) }, modifier = Modifier.testTag(DownloadsRules.OTHER_TOGGLE_ID)) {
        Text(DownloadsRules.toggleLabel(d.hidden_other, other))
    }
}

@Composable
private fun DownloadsTable(d: Downloads, other: Boolean, readOnly: Boolean) {
    val theme = LocalTheme.current
    val cols = if (readOnly) listOf(0, 2, 4) else DownloadsRules.COLUMNS.indices.toList()
    var expanded by remember { mutableStateOf(setOf<String>()) }
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Row(Modifier.fillMaxWidth()) {
            cols.forEach { i -> Text(DownloadsRules.COLUMNS[i], style = theme.small(FontWeight.SemiBold), modifier = Modifier.weight(1f)) }
        }
        DownloadsRules.groups(d, other).forEach { g ->
            g.heading?.let { Text(it, style = theme.body(FontWeight.SemiBold), modifier = Modifier.padding(top = 4.dp)) }
            g.rows.forEach { r -> key(r.tag) {
                Row(
                    Modifier.fillMaxWidth().clickable(enabled = !readOnly) {
                        expanded = if (r.tag in expanded) expanded - r.tag else expanded + r.tag
                    }.testTag(DownloadsRules.releaseId(r.tag)),
                ) {
                    cols.forEach { i -> Text(r.cells[i], style = theme.body(), modifier = Modifier.weight(1f)) }
                }
                Disclosure(!readOnly && r.tag in expanded, 4.dp) {
                    r.assets.forEach { a ->
                        Text(
                            DownloadsRules.assetLine(a), style = theme.small(color = theme.muted),
                            modifier = Modifier.padding(start = theme.spacingLarge).testTag(DownloadsRules.assetId(a.id)),
                        )
                    }
                }
            } }
        }
    }
}

internal fun downloadsColor(platform: String, theme: Theme): Color = when (platform) {
    "macos" -> theme.accent
    "windows" -> theme.link
    "linux" -> theme.ok
    else -> theme.muted
}

/**
 * Stacked bars by platform, one per bucket. No bar is drawn before tracking began (the rules drop
 * those buckets). Tapping a bar shows its date and split.
 */
@Composable
internal fun DownloadsChart(bars: List<DownloadsRules.Bar>, id: String = DownloadsRules.CHART_ID, greyed: Boolean = false) {
    val theme = LocalTheme.current
    var tip by remember(bars) { mutableStateOf<String?>(null) }
    Canvas(
        Modifier.fillMaxWidth().height(theme.cell * 5).background(theme.cpuIdle, RoundedCornerShape(theme.radius))
            .alpha(if (greyed) 0.5f else 1f).testTag(id)
            .pointerInput(bars) {
                detectTapGestures { p ->
                    if (bars.isEmpty()) return@detectTapGestures
                    val i = (p.x / size.width * bars.size).toInt().coerceIn(0, bars.size - 1)
                    tip = bars[i].tip
                }
            },
    ) {
        if (bars.isEmpty()) return@Canvas
        val slot = size.width / bars.size
        val w = maxOf(1f, slot * 0.8f)
        bars.forEachIndexed { i, b ->
            var y = size.height
            val x = slot * i + (slot - w) / 2
            DownloadsRules.PLATFORMS.forEach { p ->
                val f = b.fraction(p).toFloat()
                if (f > 0f) {
                    val h = size.height * f
                    drawRect(downloadsColor(p, theme), topLeft = Offset(x, y - h), size = Size(w, h))
                    y -= h
                }
            }
            // A bar with no platform split (a build's Day / Week / Month) fills whole.
            if (y == size.height && b.total > 0) {
                val h = size.height * b.total.toFloat()
                drawRect(theme.accent, topLeft = Offset(x, size.height - h), size = Size(w, h))
            }
        }
    }
    tip?.let { Text(it, style = theme.small(color = theme.text)) }
}
