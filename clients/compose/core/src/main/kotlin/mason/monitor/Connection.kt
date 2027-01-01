// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import mason.v1.*
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executor
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/**
 * The monitor's one WebSocket to `masond`. It says hello with the last sequence
 * number it saw, so a reconnect costs only what was missed. It reconnects by
 * itself: 1, 2, 4, 8 seconds, then every 10, re-reading `daemon.json` each time,
 * so a restarted daemon is found on its new port. A changed pid or start time,
 * or 15 seconds of silence, also reconnects. The protocol is the JSON encoding.
 *
 * Frames are decoded on the socket's own thread ([decode]); only the finished message goes to
 * [ui], an executor that runs on the UI thread, which is where the model's state is written.
 * The default [ui] runs at once, for headless tools and tests with no UI thread.
 */
class MonitorConnection(
    private val model: MonitorModel,
    private val discover: () -> DaemonInfo?,
    private val timing: ConnectionTiming = ConnectionTiming(),
    private val factory: SocketFactory = OkHttpSocketFactory(),
    private val decode: (String) -> ServerMessage? = Codec::decode,
    private val ui: Executor = Executor { it.run() },
    /** Called when an attempt ends; true if the daemon welcomed us (a remote link moves to its next address on false). */
    private val onAttemptEnd: ((Boolean) -> Unit)? = null,
    /** Called with the HTTP status when the daemon refused the upgrade with 401; the connection then stops. */
    private val onRefused: ((Int) -> Unit)? = null,
    /** Called on the socket's thread when the daemon welcomes an attempt. */
    private val onWelcome: (() -> Unit)? = null,
) {
    /** A fixed port, for callers that were given one. */
    constructor(model: MonitorModel, port: Int) : this(model, { DaemonInfo(port) })

    @Volatile private var socket: MonitorSocket? = null
    /** The socket whose greeting is out: null until then and once it closes. [write] uses no other. */
    @Volatile private var greetedSocket: MonitorSocket? = null
    @Volatile private var running = false
    @Volatile private var lastRefusal: Int? = null
    private var nextId = 1
    private var pings = 0L

    init {
        model.sender = { send(it) }
        model.deliver = ::send
        model.subscribe = ::sendSubscription
        model.chatLinkDown = true  // until the first welcome
        if (model.attachments.transport == null) {
            model.attachments.ui = ui
            model.attachments.transport = LoopbackAttachmentTransport({ model.identity }, discover)
        }
    }

    fun start() {
        if (running) return
        running = true
        thread(isDaemon = true, name = "mason-connection") { loop() }
    }

    fun stop() {
        running = false
        socket?.close()
    }

    private fun loop() {
        val policy = ReconnectPolicy(timing.pauseScale)
        while (running) {
            val info = discover()
            if (info == null) {
                ui.execute { model.disconnected() }
            } else {
                val welcomed = session(info)
                if (welcomed) policy.reset()
                onAttemptEnd?.invoke(welcomed)
                val refused = lastRefusal
                if (refused == 401 && onRefused != null) {
                    running = false
                    ui.execute { model.disconnected() }
                    onRefused.invoke(refused)
                    break
                }
                // A daemon that answered and said no is not a daemon that is down (#2547).
                if (refused != null && MonitorModel.isClientRefusal(refused)) ui.execute { model.refused(refused) }
                else ui.execute { model.disconnected() }
            }
            if (!running) break
            var pauseMs = (policy.nextPauseSeconds() * 1000).toLong().coerceAtLeast(1)
            // A planned restart: try once right when the daemon is due back.
            model.restartRetryWaitMs(System.currentTimeMillis())?.let { if (it < pauseMs) pauseMs = it.coerceAtLeast(1) }
            Thread.sleep(pauseMs)
        }
    }

    /** One connection, from open to the first failure. True if the daemon welcomed us. */
    private fun session(info: DaemonInfo): Boolean {
        val closed = CountDownLatch(1)
        val heard = java.util.concurrent.atomic.AtomicLong(System.nanoTime())
        val welcomed = java.util.concurrent.atomic.AtomicBoolean(false)
        val mine = java.util.concurrent.atomic.AtomicReference<MonitorSocket?>(null)
        val ready = CountDownLatch(1)
        // Nothing but the hello may be first on the socket: OkHttp queues a send made before the
        // open, so a ping from the loop would reach the daemon ahead of the hello.
        val greeted = java.util.concurrent.atomic.AtomicBoolean(false)
        fun say(m: ClientMessage): Boolean = mine.get()?.send(Codec.encode(m)) ?: false
        val events = object : SocketEvents {
            override fun onOpen() {
                ready.await()  // the session's socket is registered before the hello goes out
                val hello = say(ClientMessage(hello = Hello(
                    protocol = 2,
                    last_seq = model.lastSeq,
                    client = "mason-monitor-compose",
                    client_version = model.ownVersion,
                    actor = model.identity,
                )))
                if (hello) greetedSocket = mine.get()
                greeted.set(true)
            }

            override fun onMessage(text: String) {
                heard.set(System.nanoTime())
                val msg = decode(text) ?: return  // decoded here, on the socket's thread
                if (msg.welcome != null) {
                    welcomed.set(true)
                    onWelcome?.invoke()
                    ui.execute {
                        model.apply(msg)
                        say(subscriptionMessage())
                    }
                } else {
                    ui.execute { model.apply(msg) }
                }
            }

            override fun onClosed() {
                if (greetedSocket === mine.get()) greetedSocket = null
                closed.countDown()
            }
        }
        val s = factory.open(info, events)
        mine.set(s)
        socket = s
        ready.countDown()
        val tickMs = (minOf(timing.watchEverySeconds, timing.pingEverySeconds) * 1000).toLong().coerceAtLeast(1)
        var lastPing = System.nanoTime()
        while (running && !closed.await(tickMs, TimeUnit.MILLISECONDS)) {
            val now = discover()
            if (now != null && now.replaces(info)) break  // restarted: start over from the last seq
            // Ask first, then give up: a late tick must not skip the ping that was due.
            if (greeted.get() && (System.nanoTime() - lastPing) / 1e9 >= timing.pingEverySeconds) {
                lastPing = System.nanoTime()
                say(ClientMessage(ping = Ping(nonce = ++pings)))
            }
            val quiet = (System.nanoTime() - heard.get()) / 1e9
            if (quiet > timing.stallAfterSeconds) break  // a stall: show reconnecting
        }
        lastRefusal = s.refusal
        greetedSocket = null
        s.close()
        return welcomed.get()
    }

    /** Which views to keep sending, given the page being shown. Refused before the greeting, which
     *  loses nothing: the welcome sends the subscription as the model then stands. */
    fun sendSubscription() {
        model.noteAwaited()
        write(subscriptionMessage())
    }

    private fun subscriptionMessage(): ClientMessage = subscribeMessage(model)

    companion object {
    /** The views [page] is drawn from, without those a dialog asks for. */
    internal fun subscribedViews(page: Page): MutableList<ViewKind> {
        val views = mutableListOf(ViewKind.HEADER, ViewKind.SIDEBAR, ViewKind.HOME, ViewKind.USAGE)
        when (page) {
            is Page.Task -> views += ViewKind.TASK_DETAIL
            Page.Landing -> views += ViewKind.LANDING
            Page.Landed -> views += ViewKind.LANDED
            Page.Releases -> views += ViewKind.RELEASES
            is Page.Release -> views += ViewKind.RELEASE
            Page.Downloads -> views += ViewKind.DOWNLOADS
            Page.Home, Page.Section("cpu"), Page.Section("disk") -> { views += ViewKind.CPU_HISTORY; views += ViewKind.DISK_HISTORY; views += ViewKind.TASK_GRAPH }
            Page.Graph -> views += ViewKind.TASK_GRAPH
            Page.Timeline -> views += ViewKind.TIMELINE
            Page.Hosts -> { views += ViewKind.CPU_HISTORY; views += ViewKind.DISK_HISTORY }
            Page.Projects -> { views += ViewKind.PROJECTS; views += ViewKind.LANDING }
            Page.Pipeline -> views += ViewKind.EDITOR
            is Page.Section -> if (LandingPages.route(page.name) is LandingRoute.Queue) views += ViewKind.LANDING
            else -> {}
        }
        if (page == Page.Home) views += ViewKind.LANDING
        // The sidebar's Releases block needs the releases (of the selected project, or of all) on every page: its row
        // is the way onto the Releases page, so asking only from that page left it unreachable.
        if (ViewKind.RELEASES !in views) views += ViewKind.RELEASES
        return views
    }

    /** What to subscribe to, given the model: a pure read, so tests can check what would be sent. */
    fun subscribeMessage(model: MonitorModel): ClientMessage {
        val views = subscribedViews(model.page)
        var task = 0L
        var release = 0L
        when (val p = model.page) {
            is Page.Task -> task = p.id
            is Page.Release -> release = p.id
            Page.Health -> {
                model.raw("GET", "/resources", id = "health")
                model.raw("GET", "/health", id = "introspection")
            }
            Page.Settings -> model.loadSettings()
            else -> {}
        }
        // The pause dialog asks for what it would cover, for its one project, only while it is open.
        val pause = model.testingPauseAsk
        // A diagnosis page, or the Make fixes sheet once its diagnosis is stored, asks for that diagnosis.
        val diagnosis = model.diagnosisSubscription
        if (diagnosis != null) views += ViewKind.DIAGNOSIS
        if (pause != null) views += ViewKind.TESTING_PAUSE_OPTIONS
        return ClientMessage(subscribe = Subscribe(views = views, project = model.project, projects = if (pause != null && model.project.isEmpty()) listOf(pause.project) else emptyList(), task = task, release = release, editor_step = model.editorStep, cpu_span_ms = model.cpuSpan.ms, disk_span_ms = model.diskSpan.ms, row_bodies = model.search.wantsRowBodies, session = model.ownerSessionDialog ?: 0L, downloads_by = model.downloadsBy, downloads_other = model.downloadsOther, timeline_span_ms = if (model.page == Page.Timeline) model.timelineSpanMs else 0L, graph_layout = if (model.page == Page.Graph) model.graphLayout.wire else "", diagnosis = diagnosis.orEmpty()))
    }
    }

    private fun send(c: Command): Boolean =
        write(ClientMessage(command = if (c.id.isEmpty()) c.copy(id = "m${nextId++}") else c))

    /** True when the message was handed to a greeted socket; a send ahead of the greeting ends the connection. */
    private fun write(m: ClientMessage): Boolean = greetedSocket?.send(Codec.encode(m)) ?: false
}
