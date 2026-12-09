// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import mason.monitor.*
import mason.v1.LandedColumn

/** The Landed page: one resizable column per project (as on the Landing page), release headings, newest cards first. */
@Composable
fun LandedPage(model: MonitorModel) {
    val theme = LocalTheme.current
    Scrolling(model) {
        Text("Landed", style = theme.title())
        val v = model.landed
        when {
            v == null -> Text("Loading…", style = theme.body(color = theme.muted), modifier = Modifier.testTag("landed:loading"))
            v.columns.isEmpty() -> Text(LandedPageData.EMPTY, style = theme.body(color = theme.muted), modifier = Modifier.testTag("landed:empty"))
            else -> Row(
                Modifier.horizontalScroll(rememberScrollState()).testTag("landed:columns"),
                horizontalArrangement = Arrangement.spacedBy(theme.spacingLarge),
                verticalAlignment = Alignment.Top,
            ) { v.columns.forEach { LandedColumnView(model, it) } }
        }
    }
}

@Composable
private fun LandedColumnView(model: MonitorModel, c: LandedColumn) {
    val theme = LocalTheme.current
    val density = LocalDensity.current
    fun drag(left: Boolean) = { px: Float -> model.setCardWidth(c.project, LandingCards.dragged(model.cardWidth(c.project), px / density.density.toDouble(), left)) }
    Row(Modifier.width(model.cardWidth(c.project).dp).testTag("landed:column:${c.project}")) {
        LandedDragEdge(drag(true), "landed:edge-left:${c.project}")
        Column(
            Modifier.weight(1f).background(theme.surface, RoundedCornerShape(theme.radius)).padding(theme.spacingLarge),
            verticalArrangement = Arrangement.spacedBy(theme.spacing),
        ) {
            Text(c.project, style = theme.title())
            c.groups.forEachIndexed { i, g ->
                LandedPageData.heading(g)?.let {
                    Text(it, style = theme.body(FontWeight.SemiBold), modifier = Modifier.testTag("landed:heading:${c.project}:$i"))
                }
                LandedPageData.cards(g).forEach { card ->
                    Text(LandedPageData.cardText(card), style = theme.body(color = theme.muted),
                        modifier = Modifier.fillMaxWidth().clickable { model.go(Page.Task(card.id)) }
                            .testTag("landed:card:${card.id}"))
                }
            }
            LandedPageData.olderFooter(c)?.let {
                Text(it, style = theme.small(), modifier = Modifier.testTag("landed:older:${c.project}"))
            }
        }
        LandedDragEdge(drag(false), "landed:edge-right:${c.project}")
    }
}

@Composable
private fun LandedDragEdge(onDelta: (Float) -> Unit, tag: String) {
    val state = rememberDraggableState { onDelta(it) }
    Box(Modifier.width(6.dp).fillMaxHeight().draggable(state, Orientation.Horizontal).testTag(tag))
}
