// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.ui.Modifier
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.graphics.toPixelMap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.test.ExperimentalTestApi
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.filterToOne
import androidx.compose.ui.test.hasTestTag
import androidx.compose.ui.test.onChildren
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.onAllNodesWithTag
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.assertIsNotEnabled
import androidx.compose.ui.test.assertTextEquals
import androidx.compose.ui.test.performClick
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.performMouseInput
import androidx.compose.ui.test.runComposeUiTest
import mason.monitor.*
import mason.v1.GraphEdge
import mason.v1.SidebarSection
import mason.v1.SidebarView
import mason.v1.TaskRow
import androidx.compose.ui.test.click
import androidx.compose.ui.test.performTouchInput
import androidx.compose.ui.test.swipeLeft
import androidx.compose.ui.test.doubleClick
import mason.v1.GraphNode
import mason.v1.GraphGroup
import mason.v1.GraphBand
import mason.v1.GraphZone
import mason.v1.TaskGraphView
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.layout.width
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNotEquals

/** Task #2093: the graph page and the home strip, rendered offscreen from a fixed view. */
@OptIn(ExperimentalTestApi::class)
class TaskGraphPageTest {
    private fun node(id: Long, slot: Int, lane: Int, status: String) =
        GraphNode(id = id, key = "#$id", title = "Task $id", slot = slot, lane = lane, status = status, status_text = "text $id")

    private fun view() = TaskGraphView(
        nodes = listOf(
            node(1, 0, 0, "waiting"), node(2, 1, 0, "running"), node(3, 2, 0, "problem"),
            node(4, 3, 1, "done"), node(5, 4, 0, "running"),
        ),
        // The straight edge 1 -> 4 crosses the middle of slots 1 and 2 only when drawn over cards.
        edges = listOf(GraphEdge(from = 1, to = 4), GraphEdge(from = 1, to = 3, arc = true)),
        zones = listOf(GraphZone("Queued", 0, 0, 1, "queued"), GraphZone("Developing", 1, 2, 2, "developing"), GraphZone("Landed", 3, 4, 2, "landed")),
    )

    private val theme = Theme(dark = false, scale = 1.0)

    private fun ImageBitmap.at(x: Double, y: Double, density: Float): Color =
        toPixelMap()[(x * density).toInt(), (y * density).toInt()]

    @Test fun cardsCoverTheEdgesThatRunBehindThem() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view()
        var density = 1f
        setContent {
            density = LocalDensity.current.density
            CompositionLocalProvider(LocalTheme provides theme) { TaskGraphCanvas(model.taskGraph!!) { model.go(Page.Task(it)) } }
        }
        val img = onNodeWithTag("graph:canvas").captureToImage()
        val g = TaskGraphGeometry.of(view(), 1.0, false, 1.0, TaskCardSize.S)
        // Edge 1 -> 4 runs from card 1's right side to card 4's left side: through cards 2 and 3's column band.
        val path = g.edges(view())[0]
        val c2 = g.cardRect(1, 0)
        // A point of that path that lies inside card 2: sample the line at card 2's centre column.
        val t = (c2.midX - path.start.x) / (path.end.x - path.start.x)
        val onPath = GPoint(c2.midX, path.start.y + t * (path.end.y - path.start.y))
        assertEquals(true, onPath.y >= c2.minY && onPath.y <= c2.maxY, "the edge passes behind card 2")
        // Card 2 is running: green, not the edge colour.
        assertEquals(theme.graph(GraphTone.Running).toArgb(), img.at(onPath.x, onPath.y, density).toArgb())
        assertEquals(theme.graph(GraphTone.Waiting).toArgb(), img.at(g.cardRect(0, 0).minX + 4, g.cardRect(0, 0).maxY - 3, density).toArgb())
        assertEquals(theme.graph(GraphTone.Problem).toArgb(), img.at(g.cardRect(2, 0).minX + 4, g.cardRect(2, 0).maxY - 3, density).toArgb())
        assertEquals(theme.graph(GraphTone.Done).toArgb(), img.at(g.cardRect(3, 1).minX + 4, g.cardRect(3, 1).maxY - 3, density).toArgb())
        // In the gap between cards 1 and 2 the edge is drawn: not the page's blank background.
        val gapX = (g.cardRect(0, 0).maxX + g.cardRect(1, 0).minX) / 2
        val gapY = path.start.y + ((gapX - path.start.x) / (path.end.x - path.start.x)) * (path.end.y - path.start.y)
        assertNotEquals(theme.graph(GraphTone.Running).toArgb(), img.at(gapX, gapY, density).toArgb())
    }

    @Test fun everyZoneHeadingHoldsItsIconAboveTheText() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphCanvas(model.taskGraph!!) { model.go(Page.Task(it)) } } }
        for (i in 0..1) {
            val zone = onNodeWithTag("graph:zone:$i")
            val icon = zone.onChildren().filterToOne(hasTestTag("graph:zone-icon")).fetchSemanticsNode().boundsInRoot
            val text = zone.onChildren().filterToOne(hasTestTag("graph:zone-text")).fetchSemanticsNode().boundsInRoot
            assertEquals(true, icon.bottom <= text.top, "zone $i: the icon sits above the text")
            assertEquals(icon.left, text.left, "zone $i: left-aligned")
        }
    }

    /** Task #2174: the icon is wholly above the text, the text is inside the heading and is the full title. */
    @Test fun zoneHeadingsKeepTheFullTitleBelowTheIcon() = runComposeUiTest {
        val titles = listOf("Developing 3", "Testing 1", "Landing 1", "Landed 10 >", "Proposed 128")
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                androidx.compose.foundation.layout.Column {
                    titles.forEachIndexed { i, t -> ZoneHeading("developing", t, androidx.compose.ui.Modifier.width(120.dp).testTag("h:$i")) }
                }
            }
        }
        titles.forEachIndexed { i, t ->
            val zone = onNodeWithTag("h:$i")
            val box = zone.fetchSemanticsNode().boundsInRoot
            val icon = zone.onChildren().filterToOne(hasTestTag("graph:zone-icon")).fetchSemanticsNode().boundsInRoot
            val text = zone.onChildren().filterToOne(hasTestTag("graph:zone-text"))
            val tb = text.fetchSemanticsNode().boundsInRoot
            text.assertTextEquals(t)
            assertEquals(true, icon.bottom <= tb.top, "$t: icon above text")
            assertEquals(true, tb.top >= box.top && tb.bottom <= box.bottom && tb.right <= box.right, "$t: text inside heading")
        }
    }

    @Test fun clickingACardOpensItsTask() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        onNodeWithTag("graph:card:2").performClick()
        assertEquals(Page.Task(2), model.page)
    }

    @Test fun theMiniGraphDrawsXsCardsAndHeadingsInAFixedHeight() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view()
        var density = 1f
        setContent {
            density = LocalDensity.current.density
            CompositionLocalProvider(LocalTheme provides theme) { androidx.compose.foundation.layout.Box(androidx.compose.ui.Modifier.width(600.dp)) { MiniTaskGraph(model) } }
        }
        onNodeWithTag("graph:zone:0").assertExists()
        val card = onNodeWithTag("graph:card:1").fetchSemanticsNode().boundsInRoot
        assertEquals(true, card.width <= (TaskCardSize.XS.width + 1.0).toFloat() * density, "card is xs sized: ${card.width}")
        val h = onNodeWithTag("home:graph-strip").fetchSemanticsNode().boundsInRoot.height
        assertEquals(MINI_GRAPH_HEIGHT * theme.scale.toFloat() * density, h, 1f)
    }

    @Test fun clickingAMiniGraphCardOpensItsTask() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { androidx.compose.foundation.layout.Box(androidx.compose.ui.Modifier.width(600.dp)) { MiniTaskGraph(model) } } }
        onNodeWithTag("graph:card:2").performClick()
        assertEquals(Page.Task(2), model.page)
    }

    private fun needyView() = view().let { v ->
        v.copy(nodes = v.nodes.map {
            if (it.id == 1L) it.copy(summary = "The summary", needs = listOf(
                mason.v1.GraphNeed(id = 4, key = "#4", title = "Task 4", state = "landed"),
                mason.v1.GraphNeed(id = 9, key = "#9", title = "Gone", state = "failed"),
            )) else it
        })
    }

    private fun androidx.compose.ui.test.ComposeUiTest.heightOf(tag: String) = onNodeWithTag(tag).fetchSemanticsNode().size.height

    @Test fun plusAndMinusResizeTheCardsAndStopAtTheEnds() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        val h0 = heightOf("graph:card:2")
        onNodeWithTag("graph:bigger").performClick()
        assertEquals(TaskCardSize.M, model.graphSize)
        assertEquals(true, heightOf("graph:card:2") > h0)
        onNodeWithTag("graph:smaller").performClick()
        onNodeWithTag("graph:smaller").performClick()
        assertEquals(TaskCardSize.XS, model.graphSize)
        assertEquals(true, heightOf("graph:card:2") < h0)
        onNodeWithTag("graph:smaller").assertIsNotEnabled()
        repeat(5) { onNodeWithTag("graph:bigger").performClick() }
        assertEquals(TaskCardSize.XXL, model.graphSize)
        onNodeWithTag("graph:bigger").assertIsNotEnabled()
        onNodeWithTag("graph:smaller").assertIsEnabled()
    }

    @Test fun theProjectIsOnTheKeyLineOfEveryCardEvenWithOneProject() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view().let { v -> v.copy(nodes = v.nodes.map { it.copy(project = "mason") }) }
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        for (n in model.taskGraph!!.nodes) onNodeWithTag("graph:card:${n.id}:project", useUnmergedTree = true).assertExists()
    }

    @Test fun theControlsStayOnScreenWithACanvasWiderThanTheWindow() = runComposeUiTest {
        val model = MonitorModel()
        val wide = view().let { v -> v.copy(nodes = v.nodes + (5..40).map { mason.v1.GraphNode(id = it.toLong(), key = "#$it", slot = it, lane = 0, status = "running") }) }
        model.taskGraph = wide
        setContent {
            CompositionLocalProvider(LocalTheme provides theme) {
                Box(Modifier.size(400.dp, 300.dp)) { TaskGraphPage(model) }
            }
        }
        for (vertical in listOf(false, true)) {
            if (model.graphVertical != vertical) onNodeWithTag("graph:rotate").performClick()
            val window = androidx.compose.ui.geometry.Rect(0f, 0f, 400f * density(), 300f * density())
            for (tag in listOf("graph:smaller", "graph:bigger", "graph:rotate")) {
                val b = onNodeWithTag(tag).fetchSemanticsNode().boundsInRoot
                assertEquals(true, b.left >= window.left && b.right <= window.right && b.top >= window.top && b.bottom <= window.bottom, "$tag in window, vertical=$vertical")
            }
        }
    }

    private fun androidx.compose.ui.test.ComposeUiTest.density() = 1f

    @Test fun rotateMakesQueuedSitAboveDeveloping() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        fun top(tag: String) = onNodeWithTag(tag).fetchSemanticsNode().boundsInRoot
        assertEquals(true, top("graph:zone:0").left < top("graph:zone:1").left)
        assertEquals(top("graph:zone:0").top, top("graph:zone:1").top)
        onNodeWithTag("graph:rotate").performClick()
        assertEquals(true, model.graphVertical)
        assertEquals(true, top("graph:zone:0").bottom <= top("graph:zone:1").top, "Queued is above Developing")
        assertEquals(top("graph:zone:0").left, top("graph:zone:1").left)
        onNodeWithTag("graph:rotate").performClick()
        assertEquals(false, model.graphVertical)
    }

    @Test fun orientationAndSizeAreKept() {
        val prefs = MemoryPreferences()
        val a = MonitorModel(prefs)
        a.stepTaskCardSize("graph", true, MonitorModel.KEY_GRAPH_SCALE); a.toggleGraphOrientation()
        val b = MonitorModel(prefs)
        assertEquals(TaskCardSize.M, b.graphSize)
        assertEquals(true, b.graphVertical)
    }

    @Test fun hoveringACardShowsThePanelAndANeedLinkOpensThatTask() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = needyView()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        onNodeWithTag("graph:panel").assertDoesNotExist()
        onNodeWithTag("graph:card:1").performMouseInput { moveTo(center) }
        onNodeWithTag("graph:panel:status").assertTextEquals("Waiting")
        onNodeWithTag("graph:panel:summary").assertTextEquals("The summary")
        onNodeWithTag("graph:panel:need:4").assertExists()
        onNodeWithTag("graph:panel:need:9").assertExists()
        onNodeWithTag("graph:panel:need:4").performClick()
        assertEquals(Page.Task(4), model.page)
    }

    private fun withCells(): MonitorModel {
        val model = MonitorModel()
        model.taskGraph = view()
        val cells = listOf(
            mason.v1.ProgressCell(step = "develop", state = mason.v1.CellState.FILLED),
            mason.v1.ProgressCell(step = "test", state = mason.v1.CellState.PART, done = 50, total = 200,
                done_source = mason.v1.ProgressSource.SOURCE_REPORTED, total_source = mason.v1.ProgressSource.SOURCE_REPORTED, run = 1),
            mason.v1.ProgressCell(step = "land", state = mason.v1.CellState.EMPTY),
        )
        model.sidebar = mason.v1.SidebarView(sections = listOf(mason.v1.SidebarSection(state = "testing",
            rows = listOf(mason.v1.TaskRow(id = 2, state = "testing", progress = cells)))))
        return model
    }

    @Test fun aCardWithCellsShowsOneSegmentPerStepAndOthersNone() = runComposeUiTest {
        val model = withCells()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphCanvas(model.taskGraph!!, model = model) { model.go(Page.Task(it)) } } }
        onNodeWithTag("graph:card:2:bar", useUnmergedTree = true).assertExists()
        for (i in 0..2) onNodeWithTag("graph:card:2:bar:$i", useUnmergedTree = true).assertExists()
        onNodeWithTag("graph:card:2:bar:3", useUnmergedTree = true).assertDoesNotExist()
        onNodeWithTag("graph:card:1:bar", useUnmergedTree = true).assertDoesNotExist()
        onNodeWithTag("graph:card:2:count", useUnmergedTree = true).assertDoesNotExist()
    }

    @Test fun theCountShowsFromSizeM() = runComposeUiTest {
        val model = withCells()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphCanvas(model.taskGraph!!, size = TaskCardSize.M, model = model) { model.go(Page.Task(it)) } } }
        onNodeWithTag("graph:card:2:count", useUnmergedTree = true).assertExists()
    }

    private fun zoneModel(n: Int, connected: Boolean = true): MonitorModel {
        val m = MonitorModel()
        m.connected = connected
        m.taskGraph = view()
        m.sidebar = SidebarView(sections = listOf("queued", "developing", "failed", "landed").map { st ->
            SidebarSection(state = st, title = st, count = n, rows = (0 until n).map { TaskRow(id = 100L + it, key = "#${100 + it}", title = "t", project = "web", state = st) })
        })
        return m
    }

    @Test fun zoneHeadingDoubleClickLeadsWhereTheTileDoubleClickLeads() {
        val states = listOf("exploring", "developing", "testing", "review", "landing", "proposed", "failed", "landed")
        for (n in listOf(0, 1, 3)) for (connected in listOf(true, false)) for (st in states) {
            val tile = zoneModel(n, connected); tile.tileDoubleClicked(st)
            val heading = zoneModel(n, connected); zoneHeadingClicked(heading, st, 2)
            assertEquals(tile.page, heading.page, "$st n=$n connected=$connected")
            val single = zoneModel(n, connected); zoneHeadingClicked(single, st, 1)
            assertEquals(Page.Home, single.page, "$st single click")
        }
        val one = zoneModel(1); zoneHeadingClicked(one, "developing", 2)
        assertEquals(Page.Task(100), one.page)
        val none = zoneModel(0); zoneHeadingClicked(none, "failed", 2)
        assertEquals(Page.Home, none.page)
    }

    @Test fun doubleClickOnTheDevelopingHeadingOpensItsPage() = runComposeUiTest {
        val model = zoneModel(3)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphCanvas(model.taskGraph!!, model = model) { model.go(Page.Task(it)) } } }
        onAllNodesWithTag("graph:zone")[1].performMouseInput { doubleClick() }
        assertEquals(Page.Section("developing"), model.page)
    }

    @Test fun singleClickOnTheDevelopingHeadingChangesNothing() = runComposeUiTest {
        val model = zoneModel(3)
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphCanvas(model.taskGraph!!, model = model) { model.go(Page.Task(it)) } } }
        onAllNodesWithTag("graph:zone")[1].performMouseInput { click() }
        assertEquals(Page.Home, model.page)
    }

    // Task #2983: the pinned layers drawn at the scroll offsets the page would give them.
    private fun bandedView() = view().copy(
        bands = listOf(mason.v1.GraphBand(priority = "high", first_lane = 0, count = 4), mason.v1.GraphBand(priority = "low", first_lane = 1, count = 1)),
    )

    private fun androidx.compose.ui.test.ComposeUiTest.pinned(
        v: TaskGraphView, vertical: Boolean, scrollX: Double, scrollY: Double, size: TaskCardSize = TaskCardSize.S,
    ): Float {
        var density = 1f
        setContent {
            density = LocalDensity.current.density
            CompositionLocalProvider(LocalTheme provides theme) {
                Box(Modifier.size(360.dp, 260.dp)) { TaskGraphPinnedLayers(v, scrollX, scrollY, size, vertical) }
            }
        }
        return density
    }

    private fun androidx.compose.ui.test.ComposeUiTest.bounds(tag: String) = onNodeWithTag(tag).fetchSemanticsNode().boundsInRoot

    @Test fun pinnedHeadingColumnStaysAtTheLeftWhenScrolledSideways() = runComposeUiTest {
        val d = pinned(view(), true, 500.0, 20.0)
        val r = TaskGraphGeometry.of(view(), 1.0, true, 1.0, TaskCardSize.S).zoneRect(1, 2)
        val b = bounds("graph:zone:1")
        assertEquals(r.minX.toFloat() * d, b.left, 1f)
        // It follows the vertical scroll.
        assertEquals((r.minY - 20.0).toFloat() * d, b.top, 1f)
    }

    @Test fun pinnedHeadingRowStaysAtTheTopWhenScrolledDown() = runComposeUiTest {
        val d = pinned(view(), false, 60.0, 400.0)
        val r = TaskGraphGeometry.of(view(), 1.0, false, 1.0, TaskCardSize.S).zoneRect(1, 2)
        val b = bounds("graph:zone:1")
        assertEquals(r.minY.toFloat() * d, b.top, 1f)
        // It follows the sideways scroll.
        assertEquals((r.minX - 60.0).toFloat() * d, b.left, 1f)
    }

    @Test fun miniGraphKeepsItsHeadingRowWhenScrolledSideways() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view().copy(nodes = view().nodes + (6..40).map { GraphNode(id = it.toLong(), key = "#$it", slot = it, lane = 0, status = "running") })
        var density = 1f
        setContent {
            density = LocalDensity.current.density
            CompositionLocalProvider(LocalTheme provides theme) { Box(Modifier.width(300.dp)) { MiniTaskGraph(model) } }
        }
        val strip = bounds("home:graph-strip")
        onNodeWithTag("home:graph-strip").performTouchInput { swipeLeft() }
        waitForIdle()
        // The heading row is a pinned layer: it is still at the top of the strip, over the full width.
        val row = bounds("graph:pinned-headings")
        assertEquals(strip.top, row.top, 1f)
        assertEquals(strip.left, row.left, 1f)
        assertEquals(strip.width, row.width, 1f)
    }

    @Test fun pinnedBandLabelRowStaysAtTheTopWhenScrolledDown() = runComposeUiTest {
        val d = pinned(bandedView(), true, 60.0, 300.0)
        val g = TaskGraphGeometry.of(bandedView(), 1.0, true, 1.0, TaskCardSize.S)
        val r = g.bandLabelRect(bandedView().bands[1])
        val b = bounds("graph:band:low")
        assertEquals(r.minY.toFloat() * d, b.top, 1f)
        // It follows the sideways scroll.
        assertEquals((r.minX - 60.0).toFloat() * d, b.left, 1f)
    }

    @Test fun pinnedBandLabelColumnStaysAtTheLeftWhenScrolledSideways() = runComposeUiTest {
        val d = pinned(bandedView(), false, 400.0, 30.0)
        val g = TaskGraphGeometry.of(bandedView(), 1.0, false, 1.0, TaskCardSize.S)
        val r = g.bandLabelRect(bandedView().bands[1])
        val b = bounds("graph:band:low")
        assertEquals(r.minX.toFloat() * d, b.left, 1f)
        // It follows the vertical scroll.
        assertEquals((r.minY - 30.0).toFloat() * d, b.top, 1f)
    }

    private fun boardView() = TaskGraphView(
        nodes = listOf(node(1, 0, 0, "running"), node(2, 1, 1, "waiting"), node(3, 0, 2, "done")),
        zones = listOf(GraphZone("Queued", 0, 1, 3, "queued")),
        groups = listOf(
            GraphGroup(label = "#1 · 2", first_lane = 0, last_lane = 1, count = 2, kind = "cluster"),
            GraphGroup(label = "mason", first_lane = 2, last_lane = 2, count = 1, kind = "pool"),
        ),
        layout = "board",
    )

    @Test fun aBoardViewShowsGroupLabelsAndNoBandLabels() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = boardView()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        onNodeWithTag("graph:group:0").assertTextEquals("#1 · 2")
        onNodeWithTag("graph:group:1").assertTextEquals("No dependencies · mason")
        assertEquals(0, onAllNodesWithTag("graph:band:normal").fetchSemanticsNodes().size)
    }

    @Test fun aTimelineViewShowsBandLabelsAndNoGroupLabels() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = view().copy(bands = listOf(GraphBand(priority = "normal", first_lane = 0, last_lane = 1, count = 5)))
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        onNodeWithTag("graph:band:normal").assertExists()
        assertEquals(0, onAllNodesWithTag("graph:group:0").fetchSemanticsNodes().size)
    }

    @Test fun thePickerChangesTheSubscriptionsGraphLayoutOnlyOnThePage() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = boardView()
        model.go(Page.Graph)
        val sent = mutableListOf<mason.v1.ClientMessage>()
        model.subscribe = { sent += MonitorConnection.subscribeMessage(model) }
        setContent { CompositionLocalProvider(LocalTheme provides theme) { TaskGraphPage(model) } }
        assertEquals("auto", MonitorConnection.subscribeMessage(model).subscribe!!.graph_layout)
        onNodeWithTag("graph:layout").performClick()
        onNodeWithTag("graph:layout:board").performClick()
        assertEquals("board", sent.last().subscribe!!.graph_layout)
        assertEquals(GraphLayoutChoice.Board, model.graphLayout)
        model.go(Page.Home)
        assertEquals("", MonitorConnection.subscribeMessage(model).subscribe!!.graph_layout)
    }

    @Test fun theMiniGraphHasNoPicker() = runComposeUiTest {
        val model = MonitorModel()
        model.taskGraph = boardView()
        setContent { CompositionLocalProvider(LocalTheme provides theme) { androidx.compose.foundation.layout.Box(androidx.compose.ui.Modifier.width(600.dp)) { MiniTaskGraph(model) } } }
        assertEquals(0, onAllNodesWithTag("graph:layout").fetchSemanticsNodes().size)
    }
}
