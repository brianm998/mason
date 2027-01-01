// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import java.io.File
import java.util.concurrent.Executor
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertNull
import kotlin.test.assertTrue

class AttachmentTest {
    /** Runs nothing until told to, so a running upload is a state the test can look at. */
    private class Held : Executor {
        val waiting = ArrayDeque<Runnable>()
        override fun execute(command: Runnable) { waiting.add(command) }
        fun run() { while (waiting.isNotEmpty()) waiting.removeFirst().run() }
    }

    private class Daemon(var refuse: String? = null) : AttachmentTransport {
        val calls = mutableListOf<AttachmentRequest>()
        override fun send(r: AttachmentRequest): AttachmentResponse {
            calls += r
            refuse?.let { return AttachmentResponse(413, "{\"error\":\"$it\"}".toByteArray()) }
            val json = if (r.path == "/tasks") "{\"task\":7}" else "{\"attachment\":{\"name\":\"a b.png\",\"bytes\":3}}"
            return AttachmentResponse(200, json.toByteArray())
        }
    }

    private val file = AttachmentSource.Bytes("a b.png", byteArrayOf(1, 2, 3))

    private fun store(daemon: Daemon, io: Executor = Executor { it.run() }) =
        AttachmentStore().also { it.transport = daemon; it.io = io }

    @Test fun anUploadPostsTheBytesAndListsTheFileOnTheCard() {
        val daemon = Daemon()
        val s = store(daemon)
        s.attach(5, listOf(file), fromCard = true)
        val r = daemon.calls.single()
        assertEquals("POST", r.method)
        assertEquals("/tasks/5/attachments?name=a%20b.png", r.path)
        assertEquals("application/octet-stream", r.contentType)
        assertEquals(listOf<Byte>(1, 2, 3), r.body!!.toList())
        assertEquals(listOf(AttachmentInfo("a b.png", 3)), s.cardFiles(5))
        assertFalse(s.isUploading(5))
    }

    @Test fun theRequestCarriesTheSecretAndNeverLeavesThisMachine() {
        val t = LoopbackAttachmentTransport({ "owner" }) { null }
        val r = t.httpRequest(AttachmentRequest("POST", "/tasks/5/approve"), DaemonInfo(81, secret = "s"))!!
        assertEquals("http://127.0.0.1:81/tasks/5/approve", r.url.toString())
        assertEquals("s", r.header("x-mason-secret"))
        assertEquals("owner", r.header("x-mason-as"))
        assertNull(t.httpRequest(AttachmentRequest("GET", "/x"), DaemonInfo(81, host = "far")))
    }

    @Test fun anAnswerWaitsForARunningUpload() {
        val io = Held()
        val s = store(Daemon(), io)
        var sent = 0
        s.attach(5, listOf(file), fromCard = true)
        s.whenIdle(5) { sent++ }
        assertEquals(0, sent)
        assertTrue(s.isWaiting(5))
        io.run()
        assertEquals(1, sent)
        assertFalse(s.isWaiting(5))
    }

    @Test fun aRefusedUploadSaysWhyAndDoesNotSendTheAnswerSoTheTextStays() {
        val io = Held()
        val s = store(Daemon(refuse = "the file is too large"), io)
        var typed = "my words"
        s.attach(5, listOf(file), fromCard = true)
        s.whenIdle(5) { typed = "" }
        io.run()
        assertEquals("my words", typed)
        assertEquals("the file is too large", s.errors[5])
        assertFalse(s.isWaiting(5))
        assertTrue(s.cardFiles(5).isEmpty())
    }

    @Test fun aPasteWithTextStaysATextPaste() {
        val f = File("/tmp/shot.png")
        assertTrue(PasteContent(text = "hello", image = byteArrayOf(1)).attachments.isEmpty())
        assertEquals("pasted image.png", PasteContent(image = byteArrayOf(1)).attachments.single().name)
        assertEquals("shot.png", PasteContent(text = "shot.png", files = listOf(f)).attachments.single().name)
    }

    @Test fun aNewTaskIsFiledHeldAndTheLastFileReleasesIt() {
        val daemon = Daemon()
        val s = store(daemon)
        val filing = NewTaskFiling()
        var done = false
        filing.add(listOf(file, file))
        filing.file("p", "t", "b", s) { done = true }
        assertTrue(done)
        assertTrue("\"hold_for_attachments\":true" in String(daemon.calls[0].body!!))
        assertEquals(
            listOf("/tasks", "/tasks/7/attachments?name=a%20b.png", "/tasks/7/attachments?name=a%20b.png&release=1"),
            daemon.calls.map { it.path },
        )
    }

    @Test fun aRefusedFileKeepsTheFiledTaskAndDoesNotFileItAgain() {
        val daemon = Daemon()
        val refusing = AttachmentTransport { r ->
            if ("attachments" in r.path && daemon.refuse == null) {
                daemon.calls += r
                AttachmentResponse(413, "{\"error\":\"too many files\"}".toByteArray())
            } else daemon.send(r)
        }
        val s = AttachmentStore().also { it.transport = refusing; it.io = Executor { r -> r.run() } }
        val filing = NewTaskFiling()
        filing.add(listOf(file))
        filing.file("p", "t", "b", s) { error("not done") }
        assertEquals("Task #7 is filed and waits as proposed: too many files", filing.error)
        filing.remove(0)
        var done = false
        filing.file("p", "t", "b", s) { done = true }
        assertTrue(done)
        assertEquals("/tasks/7/approve", daemon.calls.last().path)
        assertEquals(1, daemon.calls.count { it.path == "/tasks" })
    }
}
