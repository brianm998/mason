// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.*
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import mason.monitor.GraphLayout
import mason.monitor.ProviderGauge
import mason.monitor.ProviderGpuGraph
import mason.monitor.ProviderLiveLines

/** The live lines of a local model's card, top to bottom. */
@Composable
internal fun ProviderLiveBlock(name: String, lines: ProviderLiveLines) {
    val theme = LocalTheme.current
    @Composable fun line(id: String, text: String?, muted: Boolean = false, failed: Boolean = false) {
        if (text == null) return
        val color = if (failed) theme.attention else if (muted) theme.muted else theme.text
        Text(text, style = theme.small(color = color), modifier = Modifier.testTag("providers:live-$id:$name"))
    }

    @Composable fun gauge(id: String, g: ProviderGauge?) {
        if (g == null) return
        val color = if (g.caution) theme.attention else theme.accent
        Column(Modifier.testTag("providers:live-$id:$name").semantics(mergeDescendants = true) {}) {
            Text(g.text, style = theme.small(color = if (g.caution) theme.attention else theme.text))
            g.fraction?.let { f ->
                LinearProgressIndicator(progress = { f.toFloat() }, color = color, modifier = Modifier.fillMaxWidth().height(4.dp))
            }
        }
    }

    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(theme.spacingSmall)) {
        line("state", lines.state, failed = lines.failed)
        line("server-note", lines.serverNote, failed = lines.serverFailed)
        lines.graph?.let { ProviderGpuGraphView(it, Modifier.testTag("providers:gpu-graph:$name")) }
        line("not-measured", lines.notMeasured, muted = true)
        line("gpu", lines.gpu)
        line("shared", lines.shared, muted = true)
        line("cpu", lines.cpu)
        gauge("memory", lines.memory)
        gauge("context", lines.context)
        line("speed", lines.speed)
        line("waiting", lines.waiting)
    }
}

/** The GPU line graph: the last 10 minutes across the card's width, 0 to 100 % up it. */
@Composable
private fun ProviderGpuGraphView(graph: ProviderGpuGraph, modifier: Modifier) {
    val theme = LocalTheme.current
    Canvas(modifier.fillMaxWidth().height(40.dp).border(1.dp, theme.border).semantics { contentDescription = graph.label }) {
        val inset = 2.dp.toPx()
        val pts = GraphLayout.fixedScale(
            graph.samples, 100.0, (size.width - 2 * inset).toDouble(), (size.height - 2 * inset).toDouble(),
        ).map { Offset(it.x.toFloat() + inset, it.y.toFloat() + inset) }
        if (pts.size == 1) {
            drawCircle(theme.accent, radius = 2.dp.toPx(), center = pts.first())
        } else {
            val path = Path()
            pts.forEachIndexed { i, p -> if (i == 0) path.moveTo(p.x, p.y) else path.lineTo(p.x, p.y) }
            drawPath(path, theme.accent, style = Stroke(width = 1.5.dp.toPx()))
        }
    }
}
