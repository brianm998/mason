// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import androidx.compose.runtime.snapshots.Snapshot
import mason.v1.*
import kotlin.test.*

/** s321: every project-scoped view is stamped with its project; the model drops one for another filter. */
class ProjectScopeTest {
    private fun header(project: String, attention: Int) = View(header_ = HeaderView(project = project, attention = attention, projects = listOf("a", "b")))

    @Test fun aViewStampedForAnotherProjectIsDropped() {
        val m = MonitorModel()
        m.project = "b"
        m.apply(header("a", 3))
        assertNull(m.header)
        m.apply(header("b", 1))
        assertEquals(1, m.header?.attention)
        m.apply(View(home = HomeView(project = "a")))
        m.apply(View(sidebar = SidebarView(project = "a")))
        m.apply(View(landing = LandingView(project = "a")))
        assertNull(m.home); assertNull(m.sidebar); assertNull(m.landing)
    }

    @Test fun changingTheSelectionClearsCountsUntilTheNewViewArrives() {
        val m = MonitorModel()
        m.apply(View(header_ = HeaderView(project = "", attention = 4, status = "4 need you", projects = listOf("a", "b"), counts = listOf(StateCount(state = "queued", count = 2)), candidates = listOf(IntakeCandidate()), pending_issues = listOf(PendingIssue()))))
        assertEquals(2, m.intakeEntries().size)
        m.apply(View(home = HomeView(project = "")))
        m.project = "b"
        assertEquals(0, m.header?.attention)
        assertTrue(m.header?.counts.orEmpty().isEmpty())
        assertEquals(listOf("a", "b"), m.header?.projects, "the picker keeps its list")
        assertEquals(0, m.intakeEntries().size)
        assertNull(m.home)
        m.apply(header("", 4)) // a rebuild that was in flight for the old filter
        assertEquals(0, m.header?.attention)
        m.apply(header("b", 1))
        assertEquals(1, m.header?.attention)
    }

    @Test fun homeLandingQueueIgnoresAStaleLandingView() {
        val m = MonitorModel()
        m.apply(View(landing = LandingView(project = "", queue = listOf(TaskRow(id = 9)))))
        m.project = "b"
        assertNull(m.landing)
        m.apply(View(landing = LandingView(project = "", queue = listOf(TaskRow(id = 9)))))
        assertNull(m.landing)
    }

    @Test fun aChangedProjectSubscribesOnceForTheNewOne() {
        val m = MonitorModel()
        m.apply(View(sidebar = SidebarView(project = "")))
        val sent = mutableListOf<Pair<String, SidebarView?>>()
        m.subscribe = { sent += m.project to m.sidebar }
        m.project = "b"
        assertEquals(listOf<Pair<String, SidebarView?>>("b" to null), sent)
        m.project = "b"
        assertEquals(1, sent.size, "the same project again sends nothing")
    }

    /** A composition that observed these reads and then wrote a view would be run again without end. */
    @Test fun notingWhatIsAwaitedObservesNoState() {
        val m = MonitorModel()
        var reads = 0
        Snapshot.observe(readObserver = { reads++ }) {
            m.noteAwaited()
            m.noteArrived()
        }
        assertEquals(0, reads)
    }

    @Test fun aMissingViewIsHiddenThenLoadingThenSlowUntilTheNewOneArrives() {
        var time = 1_000_000L
        val m = MonitorModel(now = { time })
        m.connected = true
        m.go(Page.Landing)
        val old = View(landing = LandingView(project = ""))
        m.apply(old)
        assertNull(m.loadState(AwaitedView.Landing))
        time += 60_000
        m.project = "b"
        assertEquals(ViewLoadState.Hidden, m.loadState(AwaitedView.Landing))
        time += 999
        assertEquals(ViewLoadState.Hidden, m.loadState(AwaitedView.Landing))
        time += 1
        assertEquals(ViewLoadState.Loading, m.loadState(AwaitedView.Landing))
        assertEquals("Loading Landing for b…", m.loadingText(AwaitedView.Landing))
        assertNull(m.slowText(AwaitedView.Landing))
        time += 9_000
        assertEquals(ViewLoadState.Slow, m.loadState(AwaitedView.Landing))
        assertEquals("10 s, masond is slow to answer", m.slowText(AwaitedView.Landing))
        m.connected = false
        assertEquals(ViewLoadState.Loading, m.loadState(AwaitedView.Landing))
        m.connected = true
        // A late view of the old project does not end it.
        m.apply(old)
        assertEquals(ViewLoadState.Slow, m.loadState(AwaitedView.Landing))
        m.apply(View(landing = LandingView(project = "b")))
        assertNull(m.loadState(AwaitedView.Landing))
        assertEquals(ViewLoadState.Slow, m.loadState(AwaitedView.Sidebar))
        // A new connection asks again for what is still missing.
        m.apply(ServerMessage(welcome = Welcome()))
        assertEquals(ViewLoadState.Hidden, m.loadState(AwaitedView.Sidebar))
    }
}
