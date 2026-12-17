// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import kotlin.test.*

/** Task 3058: each desktop window has its own model; only the primary speaks. */
class WindowsTest {
    private class CountingSink : SpeechSink {
        var sounds = 0
        override fun play(sound: String, volume: Double, then: () -> Unit) { sounds++; then() }
        override fun speak(sentence: String, voice: String, volume: Double, then: () -> Unit) = then()
        override fun stop() {}
        override fun voices(): List<String> = emptyList()
    }

    @Test fun navigatingOneWindowLeavesTheOtherAlone() {
        val r = WindowRegistry()
        val a = r.open().model
        val b = r.open(a).model
        a.go(Page.Landing)
        a.go(Page.Timeline)
        assertEquals(Page.Home, b.page)
        assertFalse(b.canGoBack)
        b.go(Page.Health)
        assertEquals(Page.Timeline, a.page)
        assertTrue(a.canGoBack)
        a.goBack()
        assertEquals(Page.Landing, a.page)
        assertEquals(Page.Health, b.page)
    }

    @Test fun aNewWindowOpensOnTheOpenersPageAndProject() {
        val r = WindowRegistry()
        val a = r.open().model
        a.project = "mason"
        a.go(Page.Landing)
        val b = r.open(a).model
        assertEquals(Page.Landing, b.page)
        assertEquals("mason", b.project)
        b.project = "star"
        assertEquals("mason", a.project)
    }

    @Test fun eachWindowSubscribesWithItsOwnProjectAndView() {
        val r = WindowRegistry()
        val a = r.open().model
        val b = r.open().model
        a.project = "mason"; a.go(Page.Landing)
        b.project = "star"; b.go(Page.Timeline)
        val sa = MonitorConnection.subscribeMessage(a).subscribe!!
        val sb = MonitorConnection.subscribeMessage(b).subscribe!!
        assertEquals("mason", sa.project)
        assertEquals("star", sb.project)
        assertTrue(mason.v1.ViewKind.LANDING in sa.views)
        assertFalse(mason.v1.ViewKind.LANDING in sb.views)
        assertTrue(mason.v1.ViewKind.TIMELINE in sb.views)
    }

    @Test fun perWindowKeysDoNotCollideAndTextScaleIsShared() {
        val shared = MemoryPreferences()
        val r = WindowRegistry(shared)
        val a = r.open().model
        val b = r.open().model
        a.setSidebarWidth(340.0)
        b.setSidebarWidth(420.0)
        a.toggleSidebar()
        assertEquals(340.0, a.sidebarBase)
        assertEquals(420.0, b.sidebarBase)
        assertTrue(a.sidebarHidden)
        assertFalse(b.sidebarHidden)
        // The primary keeps the stored keys; the secondary never writes them.
        assertEquals(340.0, shared.double("sidebarWidth"))
        assertEquals(true, shared.bool("sidebarHidden"))
        a.zoomIn()
        assertEquals(a.textScale, shared.double("textScale"))
        assertEquals(a.textScale, r.open().model.textScale)
        assertTrue(MonitorModel.isPerWindow(LandingCards.widthKey("p")))
        assertTrue(MonitorModel.isPerWindow("taskCard.size.landing"))
        assertFalse(MonitorModel.isPerWindow("textScale"))
        assertFalse(MonitorModel.isPerWindow("muted"))
    }

    @Test fun secondaryCardWidthsStayInTheWindow() {
        val shared = MemoryPreferences()
        val r = WindowRegistry(shared)
        r.open()
        val b = r.open().model
        b.setCardWidth("p", 500.0)
        assertNull(shared.double(LandingCards.widthKey("p")))
    }

    @Test fun onlyThePrimarySpeaksAndTheNextOneTakesOver() {
        val sink = CountingSink()
        var chimes = 0
        val r = WindowRegistry(voice = sink, chime = { chimes++ })
        val w1 = r.open(); val w2 = r.open(); val w3 = r.open()
        assertSame(sink, w1.model.announcer.sink)
        assertNotSame(sink, w2.model.announcer.sink)
        assertNull(w2.model.onAttention)
        assertTrue(w1.model.claimsToSpeak)
        assertFalse(w2.model.claimsToSpeak)
        w1.model.onAttention?.invoke()
        assertEquals(1, chimes)
        r.close(w1)
        assertTrue(r.isPrimary(w2))
        assertSame(sink, w2.model.announcer.sink)
        assertTrue(w2.model.claimsToSpeak)
        assertNotNull(w2.model.onAttention)
        assertNotSame(sink, w3.model.announcer.sink)
        assertNull(w3.model.onAttention)
    }

    @Test fun roleChangesAreReported() {
        val r = WindowRegistry()
        val log = mutableListOf<Boolean>()
        r.roleChanged = { _, primary -> log += primary }
        val w1 = r.open()
        r.open()
        assertEquals(listOf(true), log)
        r.close(w1)
        assertEquals(listOf(true, false, true), log)
    }

    @Test fun mostRecentlyFocusedWindow() {
        val r = WindowRegistry()
        val w1 = r.open(); val w2 = r.open()
        assertSame(w1, r.lastFocused)
        r.focus(w2)
        assertSame(w2, r.lastFocused)
        r.close(w2)
        assertSame(w1, r.lastFocused)
    }

    @Test fun menuCommandsActOnTheFocusedWindowsModel() {
        val r = WindowRegistry()
        val a = r.open().model
        val b = r.open().model
        a.go(Page.Landing)
        b.go(Page.Timeline)
        WindowCommand.Back.perform(b)
        assertEquals(Page.Home, b.page)
        assertEquals(Page.Landing, a.page)
        WindowCommand.ToggleSidebar.perform(a)
        assertTrue(a.sidebarHidden)
        assertFalse(b.sidebarHidden)
        WindowCommand.Home.perform(a)
        assertEquals(Page.Home, a.page)
        WindowCommand.Back.perform(null)
        assertFalse(WindowCommand.Back.isEnabled(null))
        assertTrue(WindowCommand.Forward.isEnabled(b))
    }
}
