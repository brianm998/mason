// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import kotlin.test.*

/** Records what it is asked to do and finishes only when the test says so. */
class FakeSink : SpeechSink {
    val log = mutableListOf<String>()
    private val pending = ArrayDeque<() -> Unit>()
    var stopped = 0
    /** The volume of each play/speak call, in order. */
    val volumes = mutableListOf<Double>()
    override fun play(sound: String, volume: Double, then: () -> Unit) { log += "sound:$sound"; volumes += volume; pending.addLast(then) }
    override fun speak(sentence: String, voice: String, volume: Double, then: () -> Unit) { log += "say:$sentence|$voice"; volumes += volume; pending.addLast(then) }
    override fun stop() { stopped++; pending.clear() }
    override fun voices() = listOf("Samantha", "Daniel")
    /** The current sound or sentence ends. */
    fun finish() = pending.removeFirst()()
}

class SpeechTest {
    private fun ann(id: String, kind: String, s: String) = Announcement(id, kind, s)

    private fun announcer(sink: FakeSink, muted: () -> Boolean = { false }, prefs: Preferences? = MemoryPreferences()) =
        Announcer(sink, muted, prefs)

    @Test fun landingSoundUsesDefaultWhenMissingFromSavedSettings() {
        val prefs = MemoryPreferences()
        prefs.setString("speech.sound.decision", "Glass")
        assertEquals("Ping", announcer(FakeSink(), prefs = prefs).settings.sounds["decision"])
        prefs.setString("speech.sound.decision", "Hero")
        val sink = FakeSink()
        val a = announcer(sink, prefs = prefs)
        assertEquals("Ping", SpeechSettings().sounds["decision"])
        assertEquals("Glass", SpeechSettings().sounds["landed"])
        assertEquals("Hero", a.settings.sounds["decision"])
        assertEquals("Glass", a.settings.sounds["landed"])

        a.handleClaim(
            """{"speaker":true,"announcements":[{"key":"summary:1","kind":"landed","sound_name":"broke","sentence":"One task failed."}]}""",
        )
        assertEquals(listOf("sound:Basso"), sink.log)
        sink.finish()
        assertEquals("say:One task failed.|", sink.log.last())
        a.enqueue(ann("landed:1", "landed", "It landed."))
        sink.finish()
        assertEquals("sound:Glass", sink.log.last())
    }

    @Test fun twoAnnouncementsQueueAndNeverOverlap() {
        val sink = FakeSink()
        val a = announcer(sink)
        a.enqueue(ann("1", "needs_you", "Web API 204 needs a decision on token format."))
        a.enqueue(ann("2", "failed", "Task 7 failed."))
        assertEquals(listOf("sound:Ping"), sink.log)
        assertEquals(1, a.queue.size)
        sink.finish()
        assertEquals(listOf("sound:Ping", "say:Web API 204 needs a decision on token format.|"), sink.log)
        sink.finish()
        assertEquals("sound:Basso", sink.log.last())
        sink.finish()
        assertEquals("say:Task 7 failed.|", sink.log.last())
        sink.finish()
        assertNull(a.speaking)
        assertTrue(a.queue.isEmpty())
    }

    @Test fun volumeDefaultsToFullSavesAndClamps() {
        assertEquals(1.0, SpeechSettings().volume)
        val prefs = MemoryPreferences()
        val a = announcer(FakeSink(), prefs = prefs)
        assertEquals(1.0, a.settings.volume)
        a.update(a.settings.copy(volume = 0.4))
        assertEquals(0.4, announcer(FakeSink(), prefs = prefs).settings.volume)
        prefs.setString("speech.volume", "7")
        assertEquals(1.0, announcer(FakeSink(), prefs = prefs).settings.volume)
        prefs.setString("speech.volume", "-2")
        assertEquals(0.0, announcer(FakeSink(), prefs = prefs).settings.volume)
        prefs.setString("speech.volume", "loud")
        assertEquals(1.0, announcer(FakeSink(), prefs = prefs).settings.volume)
    }

    @Test fun anAnnouncementUsesTheChosenVolumeForSoundAndSentence() {
        val sink = FakeSink()
        val a = announcer(sink)
        a.update(a.settings.copy(volume = 0.3))
        a.enqueue(ann("1", "failed", "Task 7 failed."))
        sink.finish()
        assertEquals(listOf(0.3, 0.3), sink.volumes)
    }

    @Test fun testSpeaksTestEvenMutedAndLeavesTheQueueAlone() {
        val sink = FakeSink()
        var muted = true
        val a = announcer(sink, muted = { muted })
        a.update(a.settings.copy(voice = "Daniel", volume = 0.5))
        a.test()
        assertEquals(listOf("say:test|Daniel"), sink.log)
        assertEquals(listOf(0.5), sink.volumes)
        assertEquals(1, sink.stopped)
        assertNull(a.speaking)
        assertTrue(a.queue.isEmpty())
        muted = false
        a.enqueue(ann("1", "failed", "Task 7 failed."))
        assertEquals("sound:Basso", sink.log.last())
        assertEquals("1", a.speaking?.id)
    }

    @Test fun decisionAndBrokeSoundDifferent() {
        val s = SpeechSettings()
        assertNotEquals(s.sound(ann("a", "needs_you", "x")), s.sound(ann("b", "failed", "x")))
    }

    @Test fun theSameAnnouncementIsVoicedOnce() {
        val sink = FakeSink()
        val a = announcer(sink)
        a.enqueue(ann("1", "failed", "Task 7 failed."))
        a.enqueue(ann("1", "failed", "Task 7 failed."))
        assertTrue(a.queue.isEmpty())
        sink.finish(); sink.finish()
        assertEquals(2, sink.log.size)
    }

    @Test fun mutingSilencesSoundAndSpeech() {
        val sink = FakeSink()
        var muted = false
        val a = announcer(sink, { muted })
        a.enqueue(ann("1", "needs_you", "One."))
        a.enqueue(ann("2", "needs_you", "Two."))
        muted = true
        a.silence()
        assertEquals(1, sink.stopped)
        assertTrue(a.queue.isEmpty())
        a.enqueue(ann("3", "failed", "Three."))
        assertTrue(a.queue.isEmpty())
        assertEquals(listOf("sound:Ping"), sink.log)
    }

    @Test fun mutingLeavesTheVisualAlerts() {
        val m = MonitorModel()
        m.header = HeaderView(status = "2 need you", attention = 2)
        m.connected = true
        m.toggleMute()
        assertTrue(m.muted)
        assertEquals(2, m.header?.attention)
        // The lost connection is still raised while muted.
        m.disconnected(1_000)
        m.pulse(1_000 + 16_000)
        assertTrue(m.announcer.daemonDown)
    }

    @Test fun unlistedKindsStayVisualOnly() {
        val sink = FakeSink()
        val a = announcer(sink)
        a.update(a.settings.copy(kinds = a.settings.kinds - "landed"))
        a.enqueue(ann("1", "landed", "Task 7 landed."))
        assertTrue(sink.log.isEmpty())
    }

    @Test fun theDefaultsSpeakDisk() {
        val sink = FakeSink()
        val a = announcer(sink)
        a.enqueue(ann("1", "disk", "Disk nearly full."))
        assertEquals(listOf("sound:Basso"), sink.log.take(1))
    }

    @Test fun aSavedListGainsTheNewKindsOnceAndALaterUntickStays() {
        val prefs = MemoryPreferences()
        prefs.setString("speech.kinds", "failed,landed,needs_you")
        val sink = FakeSink()
        val a = Announcer(sink, { false }, prefs)
        assertTrue("disk" in a.settings.kinds)
        assertTrue("provider_budget" in a.settings.kinds)
        assertTrue("credentials" !in a.settings.kinds)
        a.update(a.settings.copy(kinds = a.settings.kinds - "disk"))
        val again = Announcer(sink, { false }, prefs)
        assertTrue("disk" !in again.settings.kinds)
        assertTrue("tracker" in again.settings.kinds)
    }

    @Test fun voiceAndSoundsAreConfigurableAndRemembered() {
        val prefs = MemoryPreferences()
        val sink = FakeSink()
        val a = Announcer(sink, { false }, prefs)
        assertEquals(listOf("Samantha", "Daniel"), a.availableVoices())
        a.update(a.settings.copy(voice = "Daniel", sounds = a.settings.sounds + ("decision" to "Hero")))
        a.enqueue(ann("1", "needs_you", "Hello."))
        sink.finish()
        assertEquals(listOf("sound:Hero", "say:Hello.|Daniel"), sink.log)
        val again = Announcer(sink, { false }, prefs)
        assertEquals("Daniel", again.settings.voice)
        assertEquals("Hero", again.settings.sounds["decision"])
    }

    @Test fun daemonDownSentenceIsSpokenAsMasonD() {
        assertTrue(DAEMON_DOWN_SENTENCE.contains("mason D"))
        assertFalse(DAEMON_DOWN_SENTENCE.contains("masond"))
    }

    @Test fun daemonDownIsRaisedAfterFifteenSecondsOnceAndRearms() {
        val sink = FakeSink()
        val a = announcer(sink)
        a.connectionLost(0)
        a.check(14_000)
        assertFalse(a.daemonDown)
        a.check(15_000)
        assertTrue(a.daemonDown)
        assertEquals(listOf("sound:Basso"), sink.log)
        sink.finish()
        assertEquals("say:$DAEMON_DOWN_SENTENCE|", sink.log.last())
        sink.finish()
        a.check(60_000)
        assertEquals(2, sink.log.size)
        a.connectionRestored()
        assertFalse(a.daemonDown)
        a.connectionLost(100_000)
        a.check(120_000)
        assertTrue(a.daemonDown)
        assertEquals(3, sink.log.size)
    }

    @Test fun theNoChannelLineAppearsOnlyWhenTheDaemonSaysNoChannelWorks() {
        val a = announcer(FakeSink())
        assertNull(a.noChannelLine)
        a.handleClaim("""{"speaker":false,"reaches_without_monitor":true,"announcements":[]}""")
        assertNull(a.noChannelLine)
        a.handleClaim("""{"speaker":false,"reaches_without_monitor":false,"announcements":[]}""")
        assertNotNull(a.noChannelLine)
        a.handleClaim("""{"speaker":false,"announcements":[]}""")
        assertNull(a.noChannelLine)
    }

    @Test fun onlyTheSpeakerQueuesWhatTheDaemonSends() {
        val sink = FakeSink()
        val a = announcer(sink)
        a.handleClaim("""{"speaker":false,"announcements":[{"key":"x","kind":"failed","sentence":"No."}]}""")
        assertFalse(a.isSpeaker)
        assertTrue(sink.log.isEmpty())
        a.handleClaim(
            """{"speaker":true,"announcements":[
              {"key":"a","kind":"needs_you","sentence":"First.","sound":true,"speech":true},
              {"key":"b","kind":"failed","sentence":"Second.","sound":true,"speech":true}]}""",
        )
        assertTrue(a.isSpeaker)
        assertEquals(1, a.queue.size)
        sink.finish(); sink.finish()
        assertEquals("sound:Basso", sink.log.last())
    }

    @Test fun theClaimCarriesTheMuteState() {
        val a = announcer(FakeSink(), { true })
        assertTrue(a.claimBody("c1").contains("\"muted\":true"))
        assertTrue(a.claimBody("c1").contains("\"client\":\"c1\""))
    }

    @Test fun theOldChimeStopsOnceTheDaemonSpeaksForItself() {
        val m = MonitorModel()
        var chimes = 0
        m.onAttention = { chimes++ }
        fun sidebar(vararg ids: Long) = SidebarView(sections = listOf(SidebarSection(state = "needs_attention", rows = ids.map { TaskRow(id = it) })))
        m.noteAttention(sidebar())
        m.noteAttention(sidebar(1))
        assertEquals(1, chimes)
        m.announcer.handleClaim("""{"speaker":false,"announcements":[]}""")
        m.noteAttention(sidebar(1, 2))
        assertEquals(1, chimes)
    }
}
