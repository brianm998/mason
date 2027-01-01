// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import java.io.File
import java.net.URLEncoder
import java.util.concurrent.Executor
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject

/*
 * Files attached to a task (the daemon's `/tasks/{id}/attachments` routes). The monitor's commands
 * carry JSON only, so the bytes go as plain HTTP on the daemon's loopback listener.
 */

/** The daemon's largest file. One byte more is read, so a huge file is refused in its words without being read whole. */
const val ATTACHMENT_READ_LIMIT = 25 * 1024 * 1024 + 1

/** One file the daemon holds for a task. */
data class AttachmentInfo(val name: String, val bytes: Long) {
    val isImage: Boolean
        get() = name.substringAfterLast('.', "").lowercase() in setOf("png", "jpg", "jpeg", "gif", "bmp", "webp")
}

/** Why a call failed, in the daemon's words when it gave any. */
class AttachmentFailure(message: String) : Exception(message)

/** A file the owner chose, not yet sent: one on disk, or an image from the clipboard or a drag. */
sealed class AttachmentSource {
    abstract val name: String

    data class OnDisk(val file: File) : AttachmentSource() {
        override val name: String get() = file.name
    }

    class Bytes(override val name: String, val data: ByteArray) : AttachmentSource()

    /** The bytes to send, or the reason they cannot be read. */
    fun load(): ByteArray = when (this) {
        is Bytes -> data
        is OnDisk -> {
            if (file.isDirectory) throw AttachmentFailure("$name is a folder, not a file")
            try {
                file.inputStream().use { it.readNBytesCompat(ATTACHMENT_READ_LIMIT) }
            } catch (e: java.io.IOException) {
                throw AttachmentFailure("cannot read $name: ${e.message}")
            }
        }
    }
}

// `InputStream.readNBytes` is missing on Android, which compiles this file too.
private fun java.io.InputStream.readNBytesCompat(limit: Int): ByteArray {
    val out = java.io.ByteArrayOutputStream()
    val buffer = ByteArray(64 * 1024)
    while (out.size() < limit) {
        val n = read(buffer, 0, minOf(buffer.size, limit - out.size()))
        if (n < 0) break
        out.write(buffer, 0, n)
    }
    return out.toByteArray()
}

/** What the clipboard holds, as far as a paste is concerned. */
class PasteContent(val text: String? = null, val files: List<File> = emptyList(), val image: ByteArray? = null) {
    /**
     * The files this paste attaches; empty when it is a text paste (or nothing), which is left to the
     * text field. Finder puts the copied files' names on the clipboard as text too: that is not text
     * the owner copied.
     */
    val attachments: List<AttachmentSource>
        get() {
            if (!text.isNullOrEmpty()) {
                val lines = text.split('\n', '\r').filter { it.isNotEmpty() }
                val names = files.isNotEmpty() && lines.size == files.size &&
                    lines.zip(files).all { (l, f) -> l == f.name || l == f.path }
                if (!names) return emptyList()
            }
            if (files.isNotEmpty()) return files.map { AttachmentSource.OnDisk(it) }
            return image?.let { listOf(AttachmentSource.Bytes("pasted image.png", it)) } ?: emptyList()
        }
}

class AttachmentRequest(val method: String, val path: String, val body: ByteArray? = null, val contentType: String? = null)

class AttachmentResponse(val status: Int, val body: ByteArray)

/** HTTP to the daemon; blocks, so it is never called on the UI thread. */
fun interface AttachmentTransport {
    fun send(r: AttachmentRequest): AttachmentResponse
}

/** The daemon on this machine, with the owner's secret from its data directory. */
class LoopbackAttachmentTransport(private val actor: () -> String, private val info: () -> DaemonInfo?) : AttachmentTransport {
    private val http = OkHttpClient.Builder().callTimeout(120, TimeUnit.SECONDS).build()

    /** The request as sent, or null for a daemon on another machine. */
    fun httpRequest(r: AttachmentRequest, info: DaemonInfo): Request? {
        if (info.host != null) return null
        val type = r.contentType?.toMediaType()
        val body = r.body?.toRequestBody(type)
            ?: if (r.method == "POST") ByteArray(0).toRequestBody(type) else null
        val headers = okhttp3.Headers.Builder()
            .addUnsafeNonAscii("x-mason-as", actor().replace("\n", " "))
            .add("x-mason-client", "mason-monitor-compose")
        info.secret?.let { headers.add("x-mason-secret", it) }
        return Request.Builder().url("http://127.0.0.1:${info.port}${r.path}").headers(headers.build()).method(r.method, body).build()
    }

    override fun send(r: AttachmentRequest): AttachmentResponse {
        val request = info()?.let { httpRequest(r, it) } ?: throw AttachmentFailure("masond on this machine is not found")
        return http.newCall(request).execute().use { AttachmentResponse(it.code, it.body?.bytes() ?: ByteArray(0)) }
    }
}

private fun encoded(s: String): String = URLEncoder.encode(s, "UTF-8").replace("+", "%20")

private val attachmentThreads: Executor = Executors.newCachedThreadPool { r ->
    Thread(r, "mason-attachments").apply { isDaemon = true }
}

/**
 * The attachments of the tasks a monitor shows: the lists, the uploads running, what failed, and an
 * answer that waits for an upload. Calls run on [io]; the state is written only on [ui].
 */
class AttachmentStore {
    var transport by mutableStateOf<AttachmentTransport?>(null)
    var io: Executor = attachmentThreads
    var ui: Executor = Executor { it.run() }

    var files by mutableStateOf<Map<Long, List<AttachmentInfo>>>(emptyMap())
        private set
    /** The names being sent, per task. */
    var uploading by mutableStateOf<Map<Long, List<String>>>(emptyMap())
        private set
    var errors by mutableStateOf<Map<Long, String>>(emptyMap())
        private set
    /** The names attached from a task's question card since its last answer. */
    private var cardNames by mutableStateOf<Map<Long, Set<String>>>(emptyMap())
    private var queued by mutableStateOf<Map<Long, () -> Unit>>(emptyMap())
    private var contents by mutableStateOf<Map<String, ByteArray>>(emptyMap())

    private fun call(r: AttachmentRequest): ByteArray {
        val transport = transport ?: throw AttachmentFailure("this monitor cannot send files")
        val answer = try {
            transport.send(r)
        } catch (e: AttachmentFailure) {
            throw e
        } catch (e: Exception) {
            throw AttachmentFailure("cannot reach masond: ${e.message}")
        }
        if (answer.status !in 200..299) {
            val said = runCatching { JSONObject(String(answer.body)).getString("error") }.getOrNull()
            throw AttachmentFailure(said ?: "masond answered HTTP ${answer.status}")
        }
        return answer.body
    }

    private fun <T> parsed(data: ByteArray, read: (JSONObject) -> T): T =
        runCatching { read(JSONObject(String(data))) }.getOrElse { throw AttachmentFailure("masond's answer could not be read") }

    private fun info(o: JSONObject) = AttachmentInfo(o.getString("name"), o.getLong("bytes"))

    /** Send one file, on the calling thread; [release] starts a new task that waits for its files. */
    fun upload(task: Long, source: AttachmentSource, release: Boolean = false): AttachmentInfo {
        val data = call(AttachmentRequest(
            "POST", "/tasks/$task/attachments?name=${encoded(source.name)}${if (release) "&release=1" else ""}",
            source.load(), "application/octet-stream",
        ))
        return parsed(data) { info(it.getJSONObject("attachment")) }
    }

    /** File a new task that waits, proposed, for its files; its number. */
    fun fileHeldTask(project: String, title: String, body: String): Long {
        val json = JSONObject().put("project", project).put("title", title).put("body", body)
            .put("priority", "normal").put("hold_for_attachments", true)
        val data = call(AttachmentRequest("POST", "/tasks", json.toString().toByteArray(), "application/json"))
        return runCatching { JSONObject(String(data)).getLong("task") }
            .getOrElse { throw AttachmentFailure("masond did not say which task it filed") }
    }

    fun approve(task: Long) {
        call(AttachmentRequest("POST", "/tasks/$task/approve"))
    }

    /** Upload files as soon as they are chosen. [fromCard] lists them on the task's card. */
    fun attach(task: Long, sources: List<AttachmentSource>, fromCard: Boolean = false) {
        if (sources.isEmpty()) return
        errors = errors - task
        // Counted at once, so an answer sent right after waits.
        uploading = uploading + (task to (uploading[task].orEmpty() + sources.map { it.name }))
        io.execute {
            for (s in sources) {
                val result = runCatching { upload(task, s) }
                ui.execute { finished(task, s.name, result, fromCard) }
            }
        }
    }

    private fun finished(task: Long, name: String, result: Result<AttachmentInfo>, fromCard: Boolean) {
        result.onSuccess { a ->
            files = files + (task to (files[task].orEmpty().filter { it.name != a.name } + a))
            if (fromCard) cardNames = cardNames + (task to (cardNames[task].orEmpty() + a.name))
        }.onFailure { e ->
            errors = errors + (task to (e.message ?: "upload failed"))
            // The waiting answer is not sent without its file; the typed text stays.
            queued = queued - task
        }
        val left = uploading[task].orEmpty().toMutableList().apply { remove(name) }
        if (left.isNotEmpty()) {
            uploading = uploading + (task to left)
        } else {
            uploading = uploading - task
            val send = queued[task]
            queued = queued - task
            send?.invoke()
        }
    }

    fun isUploading(task: Long): Boolean = !uploading[task].isNullOrEmpty()

    /** Whether an answer is waiting for an upload to end. */
    fun isWaiting(task: Long): Boolean = task in queued

    /** Run [send] now, or when the task's uploads have all succeeded. A later call replaces it. */
    fun whenIdle(task: Long, send: () -> Unit) {
        if (isUploading(task)) queued = queued + (task to send) else send()
    }

    /** The card was answered: the next card starts with an empty list. */
    fun cardAnswered(task: Long) {
        cardNames = cardNames - task
        errors = errors - task
    }

    fun cardFiles(task: Long): List<AttachmentInfo> {
        val mine = cardNames[task].orEmpty()
        return files[task].orEmpty().filter { it.name in mine }
    }

    private fun <T> background(task: Long, work: () -> T, done: (T) -> Unit) = io.execute {
        val result = runCatching(work)
        ui.execute {
            result.onSuccess(done).onFailure { errors = errors + (task to (it.message ?: "failed")) }
        }
    }

    fun refresh(task: Long) = background(task, {
        parsed(call(AttachmentRequest("GET", "/tasks/$task/attachments"))) { o ->
            val list = o.getJSONArray("attachments")
            (0 until list.length()).map { info(list.getJSONObject(it)) }
        }
    }) { files = files + (task to it) }

    fun remove(task: Long, name: String) = background(task, {
        call(AttachmentRequest("DELETE", "/tasks/$task/attachments/${encoded(name)}"))
    }) {
        files = files + (task to files[task].orEmpty().filter { it.name != name })
        cardNames = cardNames + (task to (cardNames[task].orEmpty() - name))
        contents = contents.filterKeys { !it.startsWith("$task/$name/") }
        errors = errors - task
    }

    private fun contentKey(task: Long, a: AttachmentInfo) = "$task/${a.name}/${a.bytes}"

    /** A file's bytes if already read. */
    fun cachedContent(task: Long, a: AttachmentInfo): ByteArray? = contents[contentKey(task, a)]

    /** A file's bytes, for a thumbnail or to open it; kept once read. */
    fun content(task: Long, a: AttachmentInfo, then: (ByteArray) -> Unit = {}) {
        cachedContent(task, a)?.let { then(it); return }
        background(task, { call(AttachmentRequest("GET", "/tasks/$task/attachments/${encoded(a.name)}")) }) {
            contents = contents + (contentKey(task, a) to it)
            then(it)
        }
    }
}

/**
 * The files of a task that is being added. The task is filed held, then each file is sent, the last
 * one releasing it, so it does not start without them. After a failure the same task is carried on
 * with, not filed again.
 */
class NewTaskFiling {
    var pending by mutableStateOf<List<AttachmentSource>>(emptyList())
        private set
    /** The task, once filed. */
    var filed by mutableStateOf<Long?>(null)
        private set
    var busy by mutableStateOf(false)
        private set
    var error by mutableStateOf<String?>(null)
        private set

    fun add(sources: List<AttachmentSource>) {
        if (busy) return
        pending = pending + sources
        error = null
    }

    fun remove(i: Int) {
        if (busy || i !in pending.indices) return
        pending = pending.filterIndexed { n, _ -> n != i }
        error = null
    }

    /** [done] runs when the task is filed and every file is with it. */
    fun file(project: String, title: String, body: String, store: AttachmentStore, done: () -> Unit) {
        if (busy) return
        busy = true
        error = null
        val toSend = pending
        val before = filed
        store.io.execute {
            var task = before
            val result = runCatching {
                val t = task ?: store.fileHeldTask(project, title, body).also { n ->
                    task = n
                    store.ui.execute { filed = n }
                }
                // Every remaining file was removed after a failure: start the task as it is.
                if (toSend.isEmpty()) store.approve(t)
                toSend.forEachIndexed { i, s ->
                    store.upload(t, s, release = i == toSend.lastIndex)
                    store.ui.execute { pending = pending.drop(1) }
                }
            }
            store.ui.execute {
                busy = false
                result.onSuccess { done() }.onFailure { e ->
                    error = if (task == null) e.message else "Task #$task is filed and waits as proposed: ${e.message}"
                }
            }
        }
    }
}
