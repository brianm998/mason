// SPDX-License-Identifier: GPL-3.0-or-later
package mason.monitor

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import mason.MasonTokens
import mason.v1.*
import kotlin.math.max
import kotlin.math.min
import kotlin.math.roundToInt

/**
 * What the monitor knows and what the user has done to it. The client draws this
 * and sends commands; it never re-derives pipeline rules: counts, sorting, allowed
 * actions and waiting text all arrive from the daemon.
 */
class MonitorModel(
    private val prefs: Preferences = MemoryPreferences(),
    /** The clock the loading states are measured by, ms (task #4214). */
    internal val now: () -> Long = System::currentTimeMillis,
) {
    // From the daemon.
    private var headerState by mutableStateOf<HeaderView?>(null)
    var header: HeaderView?
        get() = headerState
        set(v) {
            headerState = v
            prunePauseCollapse()
        }
    /** The connection and project of the header last received: banners do not animate across a change of either. */
    var headerStamp by mutableStateOf<Pair<Int, String>?>(null)
        private set
    var sidebar by mutableStateOf<SidebarView?>(null)
    /** Which connection [sidebar] and [releases] came over: the sidebar animates nothing across a reconnect. */
    var sidebarFrom by mutableStateOf(0)
        private set
    var releasesFrom by mutableStateOf(0)
        private set
    /** The project selection [sidebar] was computed for: its cards' bars animate nothing across a change of it. */
    var sidebarProject by mutableStateOf("")
        private set
    /** Which connection [taskDetail] came over: the task page's cells animate nothing across a reconnect. */
    var detailFrom by mutableStateOf(0)
        private set
    var home by mutableStateOf<HomeView?>(null)
    /** The Project view's cards, one per registered project (decision 2889); sent only while that page shows. */
    var projectCards by mutableStateOf<mason.v1.ProjectsView?>(null)
    /** The CPU shares, apart from `home` so the CPU section reads only this. Null from an older daemon. */
    var cpu by mutableStateOf<CpuUsage?>(null)
    /** Each task's colour in the CPU bar while it is among the shares. */
    var cpuColors by mutableStateOf<Map<Long, Int>>(emptyMap())
    private val cpuPalette = CpuColors()
    /** The latest CPU history for [cpuSpan]; the graph is built from it off the main thread. */
    var cpuHistory by mutableStateOf<mason.v1.CpuHistory?>(null)
    var cpuSpan by mutableStateOf(CpuSpan.Hour)
    /** The latest disk history for [diskSpan]; null until it arrives (and just after a new span is picked). */
    var diskHistory by mutableStateOf<mason.v1.DiskHistory?>(null)
    /** The latest task graph (#2093); null until it arrives and after the project selection changes. */
    var taskGraph by mutableStateOf<mason.v1.TaskGraphView?>(null)
    /** Which connection [taskGraph] came over, and the latest view of any kind: nothing animates across a reconnect. */
    var taskGraphFrom by mutableStateOf(0)
        private set
    /** Which connection [home] came over, for the same reason. */
    var homeFrom by mutableStateOf(0)
        private set
    var viewsFrom by mutableStateOf(0)
        private set
    /** Like [viewsFrom], for the Landing view alone: its cards animate only within one connection. */
    var landingFrom by mutableStateOf(0)
        private set
    private var connections = 0

    /** The latest landed tasks, one column per project; null until it arrives and after the project selection changes. */
    var landed by mutableStateOf<mason.v1.LandedView?>(null)
    /** The Timeline page's view (#2622); sent only while that page shows. */
    var timeline by mutableStateOf<mason.v1.TimelineView?>(null)
    var diskSpan by mutableStateOf(DiskSpan.Hour)
    /** True once the daemon has sent any disk history; an older daemon never does, which hides the section. */
    var diskSeen by mutableStateOf(false)
    /** The volume ids whose line is off, kept across restarts. */
    var hiddenVolumes by mutableStateOf(decodeHiddenVolumes(prefs.string(KEY_HIDDEN_VOLUMES)))
        private set
    private val diskPalette = DiskColors()
    /** Each listed volume's colour slot, stable while it is listed. */
    var diskColors by mutableStateOf<Map<String, Int>>(emptyMap())
        private set
    var taskDetail by mutableStateOf<TaskDetailView?>(null)
    var landing by mutableStateOf<LandingView?>(null)
    /** The project to reveal once on entering Landing from its Home preview. */
    var landingFocus by mutableStateOf<String?>(null)
        private set
    /** The release trains of the current project (#1691); the sidebar block and the Releases page read it. */
    var releases by mutableStateOf<ReleasesView?>(null)
    /** The release build page's view (#1702), for the build the page shows. */
    var releaseBuild by mutableStateOf<mason.v1.ReleaseView?>(null)
    /** The Downloads page's view (D6), for [downloadsBy] and [downloadsOther]. */
    var downloads by mutableStateOf<mason.v1.Downloads?>(null)
    /** The bucket width the Downloads page asks for: `day`, `week` or `month`. */
    var downloadsBy by mutableStateOf("day")
        private set
    /** Whether the Downloads page also lists the releases that are no train's or version's. */
    var downloadsOther by mutableStateOf(false)
        private set
    /** Superseded drafts the daemon listed and the owner has not yet confirmed deleting; null: no list asked. */
    var releaseCleanupList by mutableStateOf<List<String>?>(null)
    /** What the last cleanup said. */
    var releaseCleanupResult by mutableStateOf<String?>(null)
    /** The daemon's answer to the last retry of a release build, by build id. */
    var releaseRetryReplies by mutableStateOf(mapOf<Long, String>())
    var usage by mutableStateOf<UsageView?>(null)
    /** How many LLM accounts exist; task rows name their account only when this is above one. */
    val accountCount: Int get() = ProviderServing.accounts(usage?.providers.orEmpty())
    /** The Providers screen's + dialog while it is open, the spend policy, and the last refusal. */
    var addProvider by mutableStateOf<AddProviderForm?>(null)
    var providerPolicy by mutableStateOf("")
    var providerRouting by mutableStateOf("")
    var providerNotice by mutableStateOf<String?>(null)
    /** The live figures of the local model accounts (`GET /providers/live`). */
    val providerLive = ProviderLiveStore()
    /**
     * The wait between two asks of the live view. It waits off the caller's dispatcher: a wait on the
     * composition's clock would keep a UI test of the page from ever going idle.
     */
    var providerLivePause: suspend () -> Unit = {
        kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Default) { kotlinx.coroutines.delay(5_000) }
    }
    /** An account is, or was last listed as, a local model: there are live figures to keep asking for. */
    val hasLocalProviders: Boolean
        get() = providerLive.listsAccounts || usage?.providers.orEmpty().any { it.location == "local" }
    /** The Provider settings dialog: open or not, and each account's model view as last read. */
    var providerSettingsOpen by mutableStateOf(false)
    val providerModels = androidx.compose.runtime.mutableStateMapOf<String, ProviderModels>()
    /** What the last mapping edit said (the effort it dropped), shown in the dialog. */
    var providerSettingsNote by mutableStateOf<String?>(null)
    /** The daemon's refusal of a click on "Move to another provider", by task: shown on that task's row until the next sidebar replaces it. */
    val moveRefusals = androidx.compose.runtime.mutableStateMapOf<Long, String>()
    var editor by mutableStateOf<EditorView?>(null)
    var health by mutableStateOf<HealthSnapshot?>(null)
    var introspection by mutableStateOf<IntrospectionSnapshot?>(null)
    /** The Settings page (s430): the picked project's settings, the notification routes, and what the last change said. */
    var settings by mutableStateOf<SettingsSnapshot?>(null)
    var notifySettings by mutableStateOf<NotifySettings?>(null)
    var settingsNotice by mutableStateOf<String?>(null)
    /** Counts the answers to settings saves, so a control showing a pending number drops it when its save is refused. */
    var settingsAnswers by mutableStateOf(0)
    /** The test groups being edited, for [testGroupsProject]; null while nothing is changed. */
    var testGroupsDraft by mutableStateOf<TestGroupsDraft?>(null)
    var testGroupsProject by mutableStateOf("")
    /** The daemon's refusal of the last save. */
    var testGroupsError by mutableStateOf<String?>(null)
    /** What a save means, while it waits for the owner's yes. */
    var testGroupsAsk by mutableStateOf<String?>(null)
    var testGroupsSaving by mutableStateOf(false)
    /** The release settings sheet (the gear on a configured project, #1703) is showing. */
    var releaseSettingsOpen by mutableStateOf(false)
    /** The preview of the trigger change the sheet asked for (a unified diff), and the answer to a confirmed one. */
    var releaseTriggerDiff by mutableStateOf<String?>(null)
    var releaseTriggerNotice by mutableStateOf<String?>(null)
    /** A tab the Pipeline editor opens on when it next shows ("Release" from the sheet's link). */
    var editorTabRequest by mutableStateOf<String?>(null)
    /** An extension notice's button is running its action (s1789), and what it answered. */
    var noticeWorking by mutableStateOf(false)
    var noticeResult by mutableStateOf<String?>(null)
    var remoteSettings by mutableStateOf<RemoteSettings?>(null)
    var reviewSettings by mutableStateOf<ReviewSettings?>(null)
    /** The Devices section (s433): LAN state, paired devices, the code on show, and what the last action said. */
    var lanStatus by mutableStateOf<LanStatus?>(null)
    var devices by mutableStateOf<DeviceList?>(null)
    var pairOffer by mutableStateOf<PairOffer?>(null)
    /** Set when this monitor's Allow on a pairing request worked: the role the "Pair a device" dialog opens with. */
    var pairSheetRole by mutableStateOf<String?>(null)
    var devicesNotice by mutableStateOf<String?>(null)
    var lastSeq by mutableStateOf(0L)
    /** Highest seq of a view update actually applied; events and stale views never move it. */
    var lastViewSeq = 0L
    /** Whether the daemon said it is a demo, which resends every view at each new seq. */
    var demo = false
    /** The highest sequence number of a view applied so far; an older one is dropped. */
    private val appliedViewSeq = HashMap<String, Long>()

    /** The kinds of view applied at least once, for tools that wait for every subscribed view. */
    fun appliedKinds(): Set<String> = appliedViewSeq.keys.toSet()

    /** One key per kind of view: views of different kinds do not arrive in one order. */
    private fun viewKind(v: View): String = when {
        v.header_ != null -> "header"
        v.sidebar != null -> "sidebar"
        v.home != null -> "home"
        v.task_detail != null -> "task"
        v.landing != null -> "landing"
        v.usage != null -> "usage"
        v.editor != null -> "editor"
        v.cpu_history != null -> "cpu_history"
        v.disk_history != null -> "disk_history"
        v.releases != null -> "releases"
        v.release != null -> "release"
        v.downloads != null -> "downloads"
        v.task_graph != null -> "task_graph"
        v.landed != null -> "landed"
        v.timeline != null -> "timeline"
        v.testing_pause_options != null -> "testing_pause_options"
        v.projects != null -> "projects"
        v.diagnosis != null -> "diagnosis"
        else -> "other"
    }
    var connected by mutableStateOf(false)
    /** masond said it is restarting on purpose (task 2987); null otherwise. */
    var restarting by mutableStateOf<RestartNotice?>(null)
        private set
    /** This monitor's clock as of the last `pulse`, which the restart countdown reads. */
    var clockMs by mutableStateOf(System.currentTimeMillis())
        private set
    /** Down and being retried: the daemon is restarting or has not answered. Shown as "reconnecting", never as an error. */
    var reconnecting by mutableStateOf(false)

    /**
     * The daemon's clock minus this device's, ms, as of the last message that carried the daemon's
     * time (the welcome, each StepProgress): "updated 4 s ago" counts on the local clock, corrected by this.
     */
    var clockOffsetMs by mutableStateOf(0L)
        private set

    /** The open task's live log: its last 40 lines, followed from the stream. */
    var liveLog by mutableStateOf<List<String>>(emptyList())
        private set

    /**
     * Whether the daemon took this connection's identity for the owner's (its welcome says).
     * Only then are the answer, approve and reject buttons drawn: anyone else sees the card.
     */
    var isOwner by mutableStateOf(false)
    val canAct: Boolean get() = isOwner && readOnlyReason == null

    /** The files attached to tasks, their uploads and failures. */
    val attachments = AttachmentStore()
    /** Files go over the local daemon's HTTP listener, so only a monitor on its machine sends them. */
    val canAttach: Boolean get() = canAct && localDaemon && attachments.transport != null

    /** Add Project is offered by the desktop monitors only; the Android app has no such control. */
    val addProjectAvailable: Boolean get() = !System.getProperty("java.vm.vendor").orEmpty().contains("Android") &&
        !System.getProperty("java.runtime.name").orEmpty().contains("Android")

    // About versions (Part 15).
    /** This monitor's own build: a commit, or "dev" for a build nobody versioned. */
    var ownVersion: String = System.getenv("MASON_MONITOR_VERSION") ?: System.getProperty("mason.monitor.version") ?: "dev"

    /** The daemon's build, from its welcome. */
    var daemonVersion by mutableStateOf("")

    /** Set when the daemon needs a newer protocol than this monitor speaks: nothing can be sent. */
    var readOnlyReason by mutableStateOf<String?>(null)

    /** What this monitor's update is doing, while the user has asked for one. */
    var updating by mutableStateOf<String?>(null)

    /** Why the last update of this monitor did not happen. */
    var updateError by mutableStateOf<String?>(null)

    /**
     * Starts the finished build (a path on this machine) and quits. Only the desktop app
     * sets this; a phone has no way to replace itself.
     */
    var onInstall: ((String) -> Unit)? = null

    /** The daemon said this monitor's build is on its way. */
    private var monitorAsked = false

    /** The connection is to a daemon on this machine, so a path it gives is one we can open. */
    var localDaemon by mutableStateOf(true)
        private set

    private val updateInfo: UpdateInfo? get() = header?.update
    private val monitorBuild: MonitorBuild? get() = updateInfo?.monitors?.firstOrNull { it.kind == MONITOR_KIND }

    /**
     * Has this monitor's own source changed on the update channel? Never for a build
     * nobody stamped, so development builds do not nag.
     */
    val updateAvailable: Boolean
        get() {
            if (!canAct || !localDaemon || onInstall == null || ownVersion == "dev") return false
            val latest = monitorBuild?.latest ?: return false
            return latest.isNotEmpty() && latest != ownVersion
        }

    /** The commit a monitor update would go to. */
    val latestMonitor: String get() = monitorBuild?.latest ?: ""

    /** How many commits behind develop the daemon says it is (parsed from its sentence); null when it does not say. */
    val daemonCommitsBehind: Int?
        get() = Regex("""(\d+) commits? behind""").find(daemonUpdateText)?.groupValues?.get(1)?.toIntOrNull()

    /** Home's version line: masond's short commit (or "unversioned build"), how far behind develop, and this monitor's own commit. Empty before a welcome. */
    val versionLine: String
        get() {
            if (daemonVersion.isEmpty()) return ""
            var d = if (daemonVersion == "dev") "masond (unversioned build)" else "masond ${daemonVersion.take(8)}"
            daemonCommitsBehind?.let { d += " ($it commit${if (it == 1) "" else "s"} behind develop)" }
            val o = if (ownVersion == "dev") "monitor (unversioned build)" else "monitor ${ownVersion.take(8)}"
            return "$d · $o"
        }

    /** The full hashes, for the tooltip. */
    val versionTip: String get() = if (daemonVersion.isEmpty()) "" else "masond $daemonVersion\nmonitor $ownVersion"

    /** What to say about the daemon's own version; empty when there is nothing to say. */
    val daemonUpdateText: String get() = updateInfo?.daemon_text ?: ""
    /** Whether the pending masond update matters: "none", "wait", "soon", "now" or "" (masond is not behind). */
    val daemonAdvice: String get() = updateInfo?.advice ?: ""
    /** The badge's words for [daemonAdvice]; empty when there is no advice. */
    val daemonAdviceBadge: String get() = adviceBadge(daemonAdvice)
    /** The line beside the badge, including whether there is a regular update cycle. */
    val daemonAdviceHeadline: String get() = updateInfo?.advice_headline ?: ""
    /** The text of the (i) dialog, exactly as the daemon sent it. */
    val daemonAdviceWhy: String get() = updateInfo?.advice_why ?: ""
    /** When the regular update cycle next runs; empty when none is configured. */
    val daemonNextCycle: String get() = updateInfo?.next_cycle ?: ""

    /** The masond update is only progressing (fetching, building, testing, restarting): not a bar row. */
    val daemonUpdateIsInfo: Boolean get() = updateInfo?.daemon_level == "info"

    /** Everything the notification bar leaves out, one line each. An older daemon sends no level: a warning. */
    val infoNotices: List<String>
        get() = buildList {
            if (daemonUpdateText.isNotEmpty() && daemonUpdateIsInfo) add(daemonUpdateText)
            header?.banners?.filter { it.level == "info" }?.forEach { add(it.text) }
        }

    /** The top bar's status line: "masond updating · 2 CI jobs being fixed". Empty when nothing is quiet. */
    val infoSummary: String
        get() {
            val parts = mutableListOf<String>()
            if (daemonUpdateText.isNotEmpty() && daemonUpdateIsInfo) parts += "masond updating"
            var jobs = 0
            var other = 0
            header?.banners?.filter { it.level == "info" }?.forEach {
                val n = Regex("""(\d+) red CI jobs? being fixed""").find(it.text)?.groupValues?.get(1)?.toIntOrNull()
                if (n != null) jobs += n else other++
            }
            if (jobs > 0) parts += "$jobs CI job${if (jobs == 1) "" else "s"} being fixed"
            if (other > 0) parts += if (other == 1) "1 notice" else "$other notices"
            return parts.joinToString(" · ")
        }

    val canUpdateDaemon: Boolean get() = canAct && updateInfo?.daemon_can_update == true

    /** On the `release` channel (a packaged install) there is no source to build from: the button opens the download page. */
    val downloadUrl: String get() = updateInfo?.download_url ?: ""
    var onOpenUrl: ((String) -> Unit)? = null
    fun openDownloadPage() {
        val u = downloadUrl
        if (u.startsWith("https://") || u.startsWith("http://")) onOpenUrl?.invoke(u)
    }


    /** The button's label, as the daemon words it ("Update masond", or "Update now" while a finished update waits for landing batches). */
    val daemonUpdateButton: String get() = updateInfo?.daemon_button?.takeIf { it.isNotEmpty() } ?: "Update masond"

    /** What to ask before the button acts; empty when it acts at once. */
    val daemonUpdateConfirm: String get() = updateInfo?.daemon_confirm ?: ""

    /** The confirmation dialog is open. */
    var confirmingDaemonUpdate by mutableStateOf(false)

    /** The Land now the owner pressed and has not yet confirmed (the landing queue's one-line confirm). */
    var landNowAsk by mutableStateOf<LandNowTarget?>(null)
    /** The Express dialog (#2820); null when closed. */
    var expressAsk by mutableStateOf<ExpressDialog?>(null)
    /** The Resume testing dialog; null when closed. */
    var resumeTestingAsk by mutableStateOf<ResumeTestingDialog?>(null)
    /** The Close window the owner pressed and has not yet confirmed. */
    var closeWindowAsk by mutableStateOf<CloseWindowAsk?>(null)
    /** The Testing pause dialog (#2816); null when closed. Its options come from `TESTING_PAUSE_OPTIONS`. */
    var testingPauseAsk by mutableStateOf<TestingPauseDialog?>(null)
    /** The project whose End the testing pause awaits its confirm. */
    var endTestingPauseAsk by mutableStateOf<String?>(null)
    /** The Release now dialog and the release-plan picker (#1701); null when closed. */
    var releaseDialog by mutableStateOf<ReleaseDialogState?>(null)
    var releasePlan by mutableStateOf<ReleasePlanState?>(null)
    /** The placement change the owner chose and has not yet confirmed (#834). */
    var placementAsk by mutableStateOf<PlacementAsk?>(null)
    /** The restart the owner pressed and has not yet confirmed. */
    var restartAsk by mutableStateOf<RestartAsk?>(null)

    /** Retry was pressed: a running step is asked about first, anything else is retried at once. */
    fun pressRetry(task: Long, state: String, seen: Long) {
        if (RestartAsk.needed(state)) restartAsk = RestartAsk(task, state, seen) else retry(task, seen = seen)
    }

    fun cancelRestart() { restartAsk = null }

    /** "Restart" in the dialog: the retry carries the confirmation. */
    fun confirmRestart() {
        val ask = restartAsk ?: return
        restartAsk = null
        retry(ask.task, seen = ask.seen, restart = true)
    }

    /** The button was pressed: ask first if the daemon says to, else act. */
    fun pressUpdateDaemon() {
        if (daemonUpdateConfirm.isEmpty()) updateDaemon() else confirmingDaemonUpdate = true
    }

    /** "Keep waiting". */
    fun cancelDaemonUpdate() { confirmingDaemonUpdate = false }

    /** "Update now" in the dialog. */
    fun confirmDaemonUpdate() {
        confirmingDaemonUpdate = false
        updateDaemon()
    }

    /**
     * The owner's button: the daemon builds its newest version, proves it and takes over; while an
     * update waits for landing batches it takes over now. A refusal lands in [updateError].
     */
    fun updateDaemon() {
        updateError = null
        val now = daemonUpdateButton == "Update now"
        raw("POST", if (now) "/update/now" else "/update", id = "update-daemon", json = "{}")
    }

    /** The owner's button: the daemon builds the newest monitor; [noteMonitorBuild] takes it from there. */
    fun updateMonitor() {
        updateError = null
        updating = "Building the new monitor…"
        raw("POST", "/update/monitor", id = "update-monitor", json = "{\"kind\":\"$MONITOR_KIND\"}")
    }

    /** The update of this monitor stopped; this one keeps running. */
    fun monitorUpdateFailed(why: String) {
        monitorAsked = false
        updating = null
        updateError = why
    }

    /** Follow the build the owner asked for, from each new header. */
    private fun noteMonitorBuild() {
        if (!monitorAsked) return
        val b = monitorBuild
        when (b?.phase) {
            "building" -> {}
            "ready" -> {
                monitorAsked = false
                updating = "Starting the new monitor…"
                onInstall?.invoke(b.path)
            }
            "failed" -> monitorUpdateFailed("The new monitor did not build: ${b.error}")
            else -> monitorUpdateFailed("The daemon restarted during the build. Press Update to start it again.")
        }
    }

    // The user's.
    var history by mutableStateOf(NavHistory())
        private set
    private var searchState by mutableStateOf(SearchState())
    /** The sidebar search. Turning body search on or off re-subscribes: the daemon sends history-row bodies only then. */
    var search: SearchState
        get() = searchState
        set(v) {
            val was = searchState.wantsRowBodies
            searchState = v
            if (was != v.wantsRowBodies) subscribe?.invoke()
        }
    var textScale by mutableStateOf(prefs.double(KEY_SCALE) ?: 1.0)
        private set
    /** The panel's width before text-zoom scaling; always inside the token limits. */
    var sidebarBase by mutableStateOf(clampSidebar(prefs.double(KEY_SIDEBAR) ?: MasonTokens.sizeSidebarWidth.toDouble()))
        private set
    /** The left panel is hidden (View > Hide Sidebar); the stored width is kept. */
    var sidebarHidden by mutableStateOf(prefs.bool(KEY_SIDEBAR_HIDDEN) ?: false)
        private set
    var muted by mutableStateOf(prefs.bool(KEY_MUTE) ?: false)
        private set
    /** The task graph's card size step and orientation; both are kept in the preferences. */
    var graphScale by mutableStateOf(TaskGraphGeometry.snapScale(prefs.double(KEY_GRAPH_SCALE) ?: 1.0))
        private set
    var graphVertical by mutableStateOf(prefs.bool(KEY_GRAPH_VERTICAL) ?: false)
        private set
    /** The task graph's layout choice (#2757), kept in the preferences: `auto`, `timeline` or `board`. */
    var graphLayout by mutableStateOf(GraphLayoutChoice.of(prefs.string(KEY_GRAPH_LAYOUT)))
        private set
    /** The Timeline page's span (24 h unless the kept value is one of the offered) and hidden states (#2622). */
    var timelineSpanMs by mutableStateOf(
        (prefs.double(KEY_TIMELINE_SPAN)?.toLong() ?: 0L).takeIf { v -> TimelineRules.spans.any { it.ms == v } } ?: TimelineRules.DEFAULT_SPAN_MS)
        private set
    /** Kept as the hidden states, not the shown ones, so a state added later shows. */
    var timelineHidden by mutableStateOf(
        prefs.string(KEY_TIMELINE_HIDDEN)?.split(',')?.filter { it.isNotEmpty() }?.toSet() ?: TimelineGeometry.defaultHidden)
        private set
    val timelineVisible: Set<String> get() = TimelineGeometry.barStates.toSet() - timelineHidden
    fun setTimelineSpan(ms: Long) {
        if (TimelineRules.spans.none { it.ms == ms } || ms == timelineSpanMs) return
        timelineSpanMs = ms
        prefs.setDouble(KEY_TIMELINE_SPAN, ms.toDouble())
        timeline = null
        noteAwaited()
        subscribe?.invoke()
    }
    fun toggleTimelineState(state: String) {
        timelineHidden = if (state in timelineHidden) timelineHidden - state else timelineHidden + state
        prefs.setString(KEY_TIMELINE_HIDDEN, timelineHidden.sorted().joinToString(","))
    }
    /** "Show all": every state visible. */
    fun showAllTimelineStates() {
        timelineHidden = emptySet()
        prefs.setString(KEY_TIMELINE_HIDDEN, "")
    }
    var project: String
        get() = projectState
        set(v) {
            val changed = v != projectState
            projectState = v
            attentionSeen = null
            if (changed) {
                clearProjectScoped()
                subscribe?.invoke() // here, so no caller can leave the cleared views unasked for
            }
        }
    private var projectState by mutableStateOf("")
    /** Called when something new needs the owner and the monitor is not muted: a task asked a
     *  question, waits for approval, was proposed, or failed. The app plays its sound here. */
    var onAttention: (() -> Unit)? = null
    /** The tasks that needed the owner at the last update; null until the first one, so what
     *  was already waiting when the monitor opened (or the project changed) is silent. */
    private var attentionSeen: Set<Long>? = null
    private var overrides by mutableStateOf(mapOf<String, Boolean>())

    /** Where the sidebar should scroll to (a tile was clicked). */
    var scrollTarget by mutableStateOf<String?>(null)
    var lastResult by mutableStateOf<String?>(null)
    /** What the last Skip testing click did; kept apart from [lastResult] so the next ok result does not wipe it. */
    var skipNotice by mutableStateOf<String?>(null)
    /** The tasks the last Skip testing for all click sent a skip for (task #1971). */
    var skipBatch by mutableStateOf<List<Long>>(emptyList())
    internal var skipBatchOpen = false
    /** What the last Land now for all click did, apart from [lastResult]. */
    var landNotice by mutableStateOf<String?>(null)
    /** The batch, history and debt pages' data (#1572); see [LandingPageData]. */
    var batchDetail by mutableStateOf<BatchDetail?>(null)
    var batchError by mutableStateOf<String?>(null)
    var batchHistory by mutableStateOf(HistoryPages())
    var historyError by mutableStateOf<String?>(null)
    var debtList by mutableStateOf<DebtList?>(null)
    /** The project whose debts are shown. */
    var debtProject by mutableStateOf("")
    var debtError by mutableStateOf<String?>(null)
    /** What the last Pay now or Waive said. */
    var debtNotice by mutableStateOf<String?>(null)
    /** Commands sent and not yet settled, by id (task #522). */
    var pending by mutableStateOf<Map<String, PendingCommand>>(emptyMap())
        internal set
    /** The daemon's refusal of the last command about a task, by task id (0: not about a task). */
    var actionErrors by mutableStateOf<Map<Long, String>>(emptyMap())
        internal set
    /** The daemon's refusal of the last command about a named target (`kind:name`), shown beside its control. */
    var namedErrors by mutableStateOf<Map<String, String>>(emptyMap())
        internal set
    internal var nextActionId = 0
    /** A long command opened from a Compilation row; null: the dialog is closed. */
    var commandDialog by mutableStateOf<CommandDialog?>(null)
        private set
    fun openCommand(label: String, command: String) {
        Format.commandDialog(label, command)?.let { commandDialog = it }
    }
    fun closeCommand() { commandDialog = null }
    /** Open session found the step running: the task to ask about. Answer with [answerSessionPrompt]. */
    var sessionPrompt by mutableStateOf<Long?>(null)
        private set
    /** What Open session did or could not do, in words, until the next click. */
    var sessionNotice by mutableStateOf<String?>(null)
        private set
    /** Starts a terminal running this argument vector; false when it could not. The app sets it. */
    var launcher: ((List<String>) -> Boolean)? = null
    /** Runs `mason` to its end and returns what it said; blocking. The desktop app sets it. */
    var cliRunner: ((List<String>) -> CliResult)? = null
    /** Settings, Agent sessions: kept in this monitor's preferences and applied at once. */
    var sessionTarget by mutableStateOf(SessionTarget.of(prefs.string(KEY_SESSION_TARGET)))
        private set
    /** The window registry tells the other windows' models. */
    internal var sessionTargetChanged: (() -> Unit)? = null
    fun chooseSessionTarget(target: SessionTarget) {
        if (target == sessionTarget) return
        sessionTarget = target
        prefs.setString(KEY_SESSION_TARGET, target.wire)
        sessionTargetChanged?.invoke()
    }
    internal fun reloadSessionTarget() { sessionTarget = SessionTarget.of(prefs.string(KEY_SESSION_TARGET)) }
    /** The one line about the last session asked for, shown where the button was pressed. */
    var handoffNotice by mutableStateOf<HandoffNotice?>(null)
    /** Sessions asked for and not answered yet. */
    internal val handingOff = HashMap<Long, HandoffRequest>()
    /** Tasks whose Chat was confirmed beside a running step. */
    private val confirmedChats = HashSet<Long>()
    /** Where process launches run. The app sets a worker pool; the default runs inline. */
    var background: java.util.concurrent.Executor = java.util.concurrent.Executor { it.run() }
    /** Where results of [background] work come back (the UI thread). The app sets it; the default runs inline. */
    var ui: java.util.concurrent.Executor = java.util.concurrent.Executor { it.run() }
    /** Puts text on the clipboard. The app sets it. */
    var copier: ((String) -> Unit)? = null
    /** The CLI by its full path. */
    var cliPath: String = OpenSession.defaultCli()
    /** What `mason proposal publish --preview` would send, once asked for. */
    var publishPreview by mutableStateOf<PublishPreview?>(null)

    /** The SSH key sheet after a refused push: its project (null: closed), the keys, what choosing said. */
    var sshKeyProject by mutableStateOf<String?>(null)
    var sshKeys by mutableStateOf<SshKeyList?>(null)
    var sshKeyResult by mutableStateOf<String?>(null)
    var sshKeyBusy by mutableStateOf(false)

    /** The owner session whose dialog is open (null: closed) and what the daemon last said of it (s364, s432). */
    var ownerSessionDialog by mutableStateOf<Long?>(null)

    /** The project whose "set up releases?" confirmation is showing (#1692); null: none is. */
    var releaseSetupAsk by mutableStateOf<String?>(null)
    /** The daemon's answer to the last request on the Tonight card (task 4299). */
    var releaseNightAnswer by mutableStateOf<String?>(null)
    /** The "set up CI?" confirmation that is showing; null: none is. */
    var ciSetupAsk by mutableStateOf<CiSetupAsk?>(null)
    var ownerSession by mutableStateOf<OwnerSessionTranscript?>(null)
    var ownerSessionError by mutableStateOf<String?>(null)

    /** Fixes just pressed, by "project/key", with the time (ms): they read Diagnosing… until a view says so (task 3294). */
    var problemsStarting by mutableStateOf<Map<String, Long>>(emptyMap())
    /** The Make fixes sheet (null: closed), and the last refusal or notice of a Fix or answer. */
    var problemSheet by mutableStateOf<ProblemSheet?>(null)
    var problemNotice by mutableStateOf<String?>(null)
    /** The diagnosis the page or the sheet shows, and its transcript merged by line id. */
    var diagnosisView by mutableStateOf<mason.v1.DiagnosisView?>(null)
    var diagnosisMessages by mutableStateOf<List<ChatMessage>>(emptyList())
    var diagnosisChatError by mutableStateOf<String?>(null)
    /** The chat's composer (s1661), the picker's choices, the ended sessions and the task whose Chat button found its step running (it needs the owner's confirm). */
    var chatComposer by mutableStateOf(ChatComposer())
    var chatChoices by mutableStateOf<ChatChoices?>(null)

    /** The wand's Review tab (#2083): null while the popup is closed. */
    var reviewPopup by mutableStateOf<ReviewPopup?>(null)
    var sessionHistory by mutableStateOf<List<SessionHistoryEntry>?>(null)
    var sessionHistoryOpen by mutableStateOf(false)
    var chatStepRunning by mutableStateOf<Long?>(null)
    var chatOpenError by mutableStateOf<String?>(null)
    /** An owner-action task's refused Done, by "task:item" (#2252). */
    var ownerActionErrors by mutableStateOf<Map<String, String>>(emptyMap())
    /** The card option the Instructions dialog is open on (s1685), the ticks kept per card while the monitor runs, and the owner's first words to a steps session. */
    var instructions by mutableStateOf<InstructionsState?>(null)
    private val instructionTicks = HashMap<String, InstructionsState>()
    private var stepsChatFirstMessage: String? = null
    var instructionsError by mutableStateOf<String?>(null)

    /** The step selected in the pipeline editor (for its inspector). */
    var editorStep by mutableStateOf("")
        private set

    var sender: ((Command) -> Unit)? = null
    /** The connection's sender, which says whether the command was handed over; used instead of [sender] when set. */
    internal var deliver: ((Command) -> Boolean)? = null
    var subscribe: (() -> Unit)? = null

    /** Called with every command result (the tools read them). */
    var onResult: ((CommandResult) -> Unit)? = null

    /**
     * Who is acting. Only the owner's identity counts as an answer (Part 10), so
     * every command says who sent it: `MASON_AS`, else the operating-system user.
     */
    var identity: String = System.getenv("MASON_AS") ?: System.getProperty("user.name") ?: ""

    // ---- navigation ----

    val page: Page get() = history.current
    val canGoBack get() = history.canGoBack
    val canGoForward get() = history.canGoForward

    /**
     * Where the shown page is scrolled now. Plain, not state: it changes every frame of a
     * scroll, and is saved into the history only when the page is left.
     */
    var liveScroll: Int = 0
        private set
    fun reportScroll(y: Int) { liveScroll = maxOf(0, y) }

    private fun navigate(f: (NavHistory, Int) -> NavHistory) {
        val before = history.visit
        history = f(history, liveScroll)
        if (history.visit != before) liveScroll = history.restore
        if (page != Page.Landing) landingFocus = null
        noteAwaited()
        subscribe?.invoke()
    }

    fun go(p: Page) = navigate { h, s -> h.go(p, s) }

    fun openLanding(project: String) {
        landingFocus = project
        go(Page.Landing)
    }

    fun consumeLandingFocus(project: String) {
        if (landingFocus == project) landingFocus = null
    }

    /** Whether [n] is a task this monitor has heard of (in the sidebar, or named by the open task's page). */
    fun isKnownTask(n: Long): Boolean = n in knownIds()

    /** How many times the known-id set was rebuilt (tests). */
    internal var knownRebuilds = 0
        private set
    private var knownSidebar: SidebarView? = null
    private var knownDetail: TaskDetailView? = null
    private var knownSet: Set<Long>? = null

    /** The ids this monitor has heard of, rebuilt only when the sidebar or the task page is a new value. */
    private fun knownIds(): Set<Long> {
        val sb = sidebar
        val d = taskDetail
        knownSet?.let { if (sb === knownSidebar && d === knownDetail) return it }
        knownRebuilds++
        val ids = HashSet<Long>()
        sb?.sections?.forEach { sec -> sec.rows.forEach { ids += it.id } }
        d?.row?.let { r ->
            ids += r.id; ids += r.blockers; ids += r.blocks
            d.debts.forEach { ids += it.task }
            d.proposal?.filed_by?.let { ids += it }
        }
        knownSidebar = sb; knownDetail = d; knownSet = ids
        return ids
    }

    /** [text] as plain text, task links and URL links, for the open task's page. */
    fun linkify(text: String): List<LinkSegment> =
        Linkify.segments(text, { isKnownTask(it) }, taskDetail?.ci_links ?: emptyList())

    /** Pick the CPU graph's span and ask the daemon for that range. */
    fun pickCpuSpan(s: CpuSpan) {
        if (s == cpuSpan) return
        cpuSpan = s
        cpuHistory = null
        subscribe?.invoke()
    }
    /** Pick the Downloads chart's bucket width and ask the daemon for it. */
    fun pickDownloadsBy(by: String) {
        if (by !in DownloadsRules.UNITS || by == downloadsBy) return
        downloadsBy = by
        downloads = null
        noteAwaited()
        subscribe?.invoke()
    }
    /** Show or hide the releases that are no train's or version's, and ask the daemon. */
    fun pickDownloadsOther(on: Boolean) {
        if (on == downloadsOther) return
        downloadsOther = on
        downloads = null
        noteAwaited()
        subscribe?.invoke()
    }
    /** Pick the disk graph's span and ask the daemon for that range. */
    fun pickDiskSpan(s: DiskSpan) {
        if (s == diskSpan) return
        diskSpan = s
        diskHistory = null
        subscribe?.invoke()
    }

    /** Show or hide a volume's line; remembered. */
    fun toggleVolume(id: String) {
        hiddenVolumes = if (id in hiddenVolumes) hiddenVolumes - id else hiddenVolumes + id
        prefs.setString(KEY_HIDDEN_VOLUMES, encodeHiddenVolumes(hiddenVolumes))
    }

    private fun noteDisk(h: mason.v1.DiskHistory) {
        diskHistory = h
        diskSeen = true
        diskColors = diskPalette.assign(h.volumes.map { it.id })
        if (h.volumes.isNotEmpty()) {
            val kept = pruneHiddenVolumes(hiddenVolumes, h)
            if (kept != hiddenVolumes) {
                hiddenVolumes = kept
                prefs.setString(KEY_HIDDEN_VOLUMES, encodeHiddenVolumes(kept))
            }
        }
    }

    fun goBack() = navigate { h, s -> h.goBack(s) }
    fun goForward() = navigate { h, s -> h.goForward(s) }
    fun goHome() = navigate { h, s -> h.goHome(s) }
    fun open(url: String) { Page.from(url)?.let(::go) }

    // ---- text scale ----

    private fun setScale(v: Double) {
        textScale = v
        prefs.setDouble(KEY_SCALE, v)
    }

    private fun round1(v: Double) = (v * 10).roundToInt() / 10.0
    fun zoomIn() = setScale(min(SCALE_MAX, round1(textScale + SCALE_STEP)))
    fun zoomOut() = setScale(max(SCALE_MIN, round1(textScale - SCALE_STEP)))
    fun zoomReset() = setScale(1.0)
    fun graphBigger() = storeGraphScale(TaskGraphGeometry.biggerScale(graphScale))
    fun graphSmaller() = storeGraphScale(TaskGraphGeometry.smallerScale(graphScale))
    private fun storeGraphScale(v: Double) { graphScale = v; prefs.setDouble(KEY_GRAPH_SCALE, v) }

    /** Task #2217: the shared task card's size per view, kept as `taskCard.size.<view>`. */
    private var cardSizes by mutableStateOf(mapOf<String, TaskCardSize>())

    /** The view's card size: [fallback] (S) when none was kept; [legacyScaleKey] names an older scale preference that stands in until the new key is written. */
    fun taskCardSize(view: String, legacyScaleKey: String? = null, fallback: TaskCardSize = TaskCardSize.S): TaskCardSize =
        (if (cardAuto[view] == true) null else cardSizes[view]) ?: TaskCardSize.named(prefs.string("taskCard.size.$view"))
            ?: legacyScaleKey?.let { k -> prefs.double(k)?.let(TaskCardSize::fromLegacyScale) }
            ?: fallback

    /** Task #2990: the views switched to Auto or to a fixed size this run (the preference follows). */
    private var cardAuto by mutableStateOf(mapOf<String, Boolean>())
    /** The size each Auto list shows now, kept by its grid so '-' and '+' start from it (not a preference). */
    private val autoShown = HashMap<String, TaskCardSize>()

    /** Whether the view's card size is Auto (stored as "auto"); a kept fixed size or an older scale means fixed; else [autoDefault]. */
    fun taskCardIsAuto(view: String, legacyScaleKey: String? = null, autoDefault: Boolean = false): Boolean {
        cardAuto[view]?.let { return it }
        val n = prefs.string("taskCard.size.$view")
        if (n == TaskCardGrid.AUTO_NAME) return true
        if (TaskCardSize.named(n) != null) return false
        if (legacyScaleKey != null && prefs.double(legacyScaleKey) != null) return false
        return autoDefault
    }

    /** The size a list shows: the fixed size, or for Auto the one its grid last chose ([fallback] before it chose). */
    fun taskCardShownSize(view: String, legacyScaleKey: String? = null, fallback: TaskCardSize = TaskCardSize.S, autoDefault: Boolean = false): TaskCardSize =
        if (taskCardIsAuto(view, legacyScaleKey, autoDefault)) autoShown[view] ?: fallback else taskCardSize(view, legacyScaleKey, fallback)

    /** The grid tells the model which size Auto shows now. */
    fun reportTaskCardAutoSize(view: String, size: TaskCardSize) { autoShown[view] = size }

    /** Sets the view to a fixed [size]. */
    fun setTaskCardFixed(view: String, size: TaskCardSize) {
        cardSizes = cardSizes + (view to size)
        cardAuto = cardAuto + (view to false)
        prefs.setString("taskCard.size.$view", size.name)
    }

    /** Returns the view to Auto. */
    fun setTaskCardAuto(view: String) {
        cardAuto = cardAuto + (view to true)
        prefs.setString("taskCard.size.$view", TaskCardGrid.AUTO_NAME)
    }

    /** Whether "+" ([up]) or "-" has a next size in this view. */
    fun canStepTaskCardSize(view: String, up: Boolean, legacyScaleKey: String? = null, fallback: TaskCardSize = TaskCardSize.S, autoDefault: Boolean = false): Boolean {
        val s = taskCardShownSize(view, legacyScaleKey, fallback, autoDefault)
        return s.stepped(if (up) 1 else -1) != s
    }

    /** Steps the view's card size up or down one size (from the size Auto shows, which makes it fixed); nothing happens at an end. */
    fun stepTaskCardSize(view: String, up: Boolean, legacyScaleKey: String? = null, fallback: TaskCardSize = TaskCardSize.S, autoDefault: Boolean = false) {
        val n = taskCardShownSize(view, legacyScaleKey, fallback, autoDefault).stepped(if (up) 1 else -1)
        cardSizes = cardSizes + (view to n)
        cardAuto = cardAuto + (view to false)
        prefs.setString("taskCard.size.$view", n.name)
    }

    /** The task graph's card size (S when none was kept; an old `graphScale` maps to the nearest size). */
    val graphSize: TaskCardSize get() = taskCardSize("graph", KEY_GRAPH_SCALE)
    /** Keeps the choice and sends the subscription again, so the daemon lays the graph out anew. */
    fun pickGraphLayout(choice: GraphLayoutChoice) {
        if (choice == graphLayout) return
        graphLayout = choice
        prefs.setString(KEY_GRAPH_LAYOUT, choice.wire)
        subscribe?.invoke()
    }
    fun toggleGraphOrientation() {
        graphVertical = !graphVertical
        prefs.setBool(KEY_GRAPH_VERTICAL, graphVertical)
    }
    /** Take the stored, app-wide mute choice (a window that becomes the primary); nothing is written. */
    fun adoptMute(v: Boolean) { muted = v }
    fun toggleMute() {
        muted = !muted
        prefs.setBool(KEY_MUTE, muted)
        // Muting silences sound and speech at once. Banners and the attention count are drawn
        // from the views, not from here, so they stay.
        if (muted) announcer.silence()
    }

    /** The queue of sounds and sentences (Part 19). The app gives it a sink that plays them. */
    val announcer = Announcer(isMuted = { muted }, prefs = prefs)
    /** Whether a header banner is the row of a spoken alert (same kind, same page): it is marked, not shown twice. */
    fun bannerSpoken(b: mason.v1.Banner): Boolean =
        b.target.isNotEmpty() && announcer.spokenRows.any { it.kind == b.kind && it.target == b.target }

    /** The spoken alerts that have no header banner: each is its own bar row with a speaker mark. */
    fun spokenNotificationRows(): List<SpokenRow> {
        val banners = header?.banners ?: emptyList()
        return announcer.spokenRows.filter { r -> banners.none { it.target.isNotEmpty() && it.kind == r.kind && it.target == r.target } }
    }

    /** This monitor's name when it asks to speak; one per launch. */
    val clientId: String = java.util.UUID.randomUUID().toString()
    private var lastClaim = 0L
    /** False for a secondary window (task 3058): only the primary asks to speak, so the daemon
     *  never picks a silent window as the speaker. */
    var claimsToSpeak = true

    /** A new window opens where [other] is (its page and project filter) and goes its own way from there. */
    fun adoptPlace(other: MonitorModel) {
        if (project != other.project) project = other.project
        if (other.page != Page.Home) go(other.page)
    }

    /**
     * Called about once a second by the app: the lost-connection clock, and every few seconds a
     * claim to speak, whose answer carries what the daemon wants said.
     */
    fun pulse(nowMs: Long = System.currentTimeMillis()) {
        if (clockMs != nowMs) clockMs = nowMs
        announcer.check(nowMs)
        expireUnanswered(nowMs)
        if (connected && claimsToSpeak && nowMs - lastClaim >= CLAIM_EVERY_MS) {
            lastClaim = nowMs
            raw("POST", "/announce/claim", id = "announce", json = announcer.claimBody(clientId))
        }
        if (connected && nowMs - lastStandingRefresh >= STANDING_EVERY_MS) {
            lastStandingRefresh = nowMs
            refreshStandingApprovals()
        }
    }

    // ---- counts and tiles ----

    /** The tile text: the daemon's label, or (older daemon) the state with spaces. */
    fun tileLabel(c: StateCount): String = c.label.ifEmpty { c.state.replace('_', ' ') }

    /** A dash while disconnected: never a stale count, never a false zero. */
    fun tileCount(c: StateCount): String = if (connected) c.count.toString() else "–"

    /** The attention indicator is shown only while something needs a look. */
    val attention: Int get() = if (connected) header?.attention ?: 0 else 0

    // ---- sidebar width ----

    /** Sets and stores the unscaled width, clamped to the limits. */
    fun setSidebarWidth(w: Double) {
        val c = clampSidebar(w)
        if (c == sidebarBase) return
        sidebarBase = c
        prefs.setDouble(KEY_SIDEBAR, c)
    }

    /** Hides or shows the left panel and stores the choice; the width is untouched. */
    fun toggleSidebar() {
        sidebarHidden = !sidebarHidden
        prefs.setBool(KEY_SIDEBAR_HIDDEN, sidebarHidden)
    }

    /** The menu item and tooltip text for the toggle. */
    val sidebarToggleTitle: String get() = if (sidebarHidden) "Show Sidebar" else "Hide Sidebar"

    /** Shows the panel before an action that navigates inside it. */
    fun showSidebar() {
        if (sidebarHidden) toggleSidebar()
    }

    private var cardWidths by mutableStateOf(mapOf<String, Double>())

    /** A landing card's width: the project's own when it was dragged, else a bit wider than the panel. */
    fun cardWidth(project: String): Double =
        cardWidths[project] ?: prefs.double(LandingCards.widthKey(project))?.let(LandingCards::clampWidth) ?: LandingCards.defaultWidth(sidebarBase)

    fun setCardWidth(project: String, w: Double) {
        val c = LandingCards.clampWidth(w)
        cardWidths = cardWidths + (project to c)
        prefs.setDouble(LandingCards.widthKey(project), c)
    }

    /** The stored width as drawn at this text zoom. */
    fun panelWidth(scale: Double): Double = sidebarBase * sidebarFactor(scale)

    // ---- sidebar sections ----

    /** Stored section flags, each read from the store once (the store is a native call on macOS). */
    private val storedExpanded = HashMap<String, Boolean?>()

    fun isExpanded(s: SidebarSection): Boolean {
        val over = overrides[s.state]  // read first: the state read is what recomposes on a change
        val key = sectionKey(s.state)
        val stored = if (storedExpanded.containsKey(key)) storedExpanded[key]
            else prefs.bool(key).also { storedExpanded[key] = it }
        return stored ?: over ?: !s.collapsed
    }

    fun setExpanded(state: String, open: Boolean) {
        overrides = overrides + (state to open)
        storedExpanded[sectionKey(state)] = open
        prefs.setBool(sectionKey(state), open)
    }

    // ---- home stage lists ----

    private var homeFolds by mutableStateOf(mapOf<String, Boolean>())

    private fun homeSectionKey(state: String) = "home.section.$state.expanded"

    /** Whether Home's list for this stage shows its cards; kept apart from the sidebar's fold, expanded by default. */
    fun isHomeSectionExpanded(state: String): Boolean =
        homeFolds[state] ?: prefs.bool(homeSectionKey(state)) ?: true

    fun setHomeSectionExpanded(state: String, open: Boolean) {
        homeFolds = homeFolds + (state to open)
        prefs.setBool(homeSectionKey(state), open)
    }

    // ---- paused banners ----

    /** The pause keys whose banner is collapsed to its icon; kept per device, across launches. */
    var collapsedPauses by mutableStateOf(
        (prefs.string(PAUSE_INDEX) ?: "").split("\n").filter { it.isNotEmpty() }.toSet(),
    )
        private set

    fun isPauseCollapsed(project: String, mode: String) = pauseKey(project, mode) in collapsedPauses

    fun setPauseCollapsed(project: String, mode: String, collapsed: Boolean) {
        val key = pauseKey(project, mode)
        prefs.setBool(key, collapsed)
        storeCollapsedPauses(if (collapsed) collapsedPauses + key else collapsedPauses - key)
    }

    private fun storeCollapsedPauses(keys: Set<String>) {
        collapsedPauses = keys
        prefs.setString(PAUSE_INDEX, keys.joinToString("\n"))
    }

    /** A pause no longer in the header (resumed or expired) forgets its collapse, so a later one starts expanded. */
    private fun prunePauseCollapse() {
        val h = headerState ?: return
        val live = h.banners.filter { it.kind == "paused" }.map { pauseKey(it.project, it.mode) }.toSet()
        val gone = collapsedPauses - live
        if (gone.isEmpty()) return
        gone.forEach { prefs.setBool(it, false) }
        storeCollapsedPauses(collapsedPauses - gone)
    }

    /** One row of the pause group: banner indices. Collapsed icons lead the row; `expanded` null is an icon-only row. */
    data class PauseRow(val collapsed: List<Int>, val expanded: Int?)

    /** Collapsed icons ride in the first expanded pause's row, or share one icon-only row when all are collapsed. */
    fun pauseRows(): List<PauseRow> {
        val all = (header?.banners ?: emptyList()).withIndex().filter { it.value.kind == "paused" }
        val (c, e) = all.partition { isPauseCollapsed(it.value.project, it.value.mode) }
        val collapsed = c.map { it.index }
        if (e.isEmpty()) return if (collapsed.isEmpty()) emptyList() else listOf(PauseRow(collapsed, null))
        return e.mapIndexed { n, x -> PauseRow(if (n == 0) collapsed else emptyList(), x.index) }
    }

    fun toggle(s: SidebarSection) = setExpanded(s.state, !isExpanded(s))

    /** Clicking a tile expands its section and scrolls to it. */
    fun reveal(state: String) {
        setExpanded(state, true)
        showSidebar()
        scrollTarget = state
    }

    /** What a tile click does: reveal on every click; the second click of a double also opens the lone task. */
    fun tileClicked(state: String, clickCount: Int) {
        reveal(state)
        if (clickCount == 2) tileDoubleClicked(state)
    }

    /** A double click: the lone task when the stage holds exactly one, else the stage's page (if it has one). */
    fun tileDoubleClicked(state: String) {
        if (!connected) return
        val n = sidebar?.sections?.firstOrNull { it.state == state }?.rows?.size ?: 0
        if (n == 0 && state == "failed") return
        // The landed tile always opens the Landed page, whatever it holds.
        if (state == "landed") { go(Page.Landed); return }
        if (n == 1) revealAndOpenIfOne(state) else Page.sectionPage(state)?.let { go(it) }
    }

    /** Reveal the section and, if it holds exactly one task right now (search ignored), open it. Nothing while disconnected. */
    fun revealAndOpenIfOne(state: String) {
        if (!connected) return
        reveal(state)
        val sec = sidebar?.sections?.firstOrNull { it.state == state } ?: return
        if (sec.rows.size == 1) go(Page.Task(sec.rows[0].id))
    }

    /**
     * Whether the main view shows one of the tasks behind this tile: the page is a task page and
     * its id is a row of the sidebar section with the tile's state.
     */
    fun tileShowsCurrentTask(c: StateCount): Boolean {
        val p = page as? Page.Task ?: return false
        return sidebar?.sections?.firstOrNull { it.state == c.state }?.rows?.any { it.id == p.id } ?: false
    }

    /** The tile's tooltip; a count of exactly one says a double-click opens it. */
    fun tileTooltip(c: StateCount): String =
        if (connected && c.count == 1) c.tooltip + "\nDouble-click to open it" else c.tooltip

    // ---- search ----

    fun filteredRows(s: SidebarSection): List<TaskRow> = s.rows.filter { search.matches(it) }
    fun visibleCount(s: SidebarSection): Int = if (search.isActive) filteredRows(s).size else s.count

    /** The daemon sends only the newest rows of a long history section; `count` stays the true total. */
    fun isCapped(s: SidebarSection): Boolean = s.count > s.rows.size

    /** The number in a section header: "500 of 2000" when capped; while searching, "3 in newest 500". */
    fun countText(s: SidebarSection): String = when {
        !isCapped(s) -> visibleCount(s).toString()
        search.isActive -> "${filteredRows(s).size} in newest ${s.rows.size}"
        else -> "${s.rows.size} of ${s.count}"
    }

    // ---- commands ----

    /** True when the command was written; false when read-only or refused locally (the reason is shown). */
    fun send(c: Command): Boolean {
        readOnlyReason?.let {
            lastResult = "Read-only: $it"
            return false
        }
        val withActor = if (c.actor.isEmpty()) c.copy(actor = identity) else c
        // Recorded before the write, so the pressed control redraws at once; a second click
        // while one is in flight sends nothing.
        val out = beginPending(withActor) ?: return false
        val handOver = deliver
        if (handOver == null) sender?.invoke(out)
        else if (!handOver(out)) {
            markNotSent(out.id)
            return false
        }
        return true
    }

    fun cancel(task: Long) = send(Command(cancel = TaskRef(task = task)))
    fun retry(task: Long, from: String = "", seen: Long = 0, restart: Boolean = false) =
        send(Command(retry = Retry(task = task, from = from, seen = seen, restart = restart)))
    /** "Send back" on a reviewer's objection: the task goes round again with the concerns as feedback (#2941). */
    fun sendBack(task: Long, a: Approval) =
        send(Command(retry = Retry(task = task, message = a.review?.let { sendBackMessage(it) } ?: "")))
    fun approve(task: Long, priority: String = "") = send(Command(approve = ApproveTask(task = task, priority = priority)))
    /** Change a task's priority (#2585; urgent, high, normal or low); the page follows the daemon's next update, nothing is kept here. */
    fun setPriority(task: Long, level: String) = send(Command(set_task_priority = SetTaskPriority(task = task, priority = level)))
    /** Put a proposed task aside; it comes back only by hand. */
    fun deferTask(task: Long) = send(Command(defer = TaskRef(task = task)))
    /** Move a deferred task back to proposed. */
    fun undefer(task: Long) = send(Command(undefer = TaskRef(task = task)))
    /**
     * The tasks the Add blocker picker offers for [row]: any task in the sidebar that is not itself,
     * not already a blocker, and could still land (not landed, canceled or failed).
     */
    fun blockerCandidates(row: TaskRow): List<TaskRow> =
        (sidebar?.sections ?: emptyList()).flatMap { it.rows }
            .filter { it.id != row.id && it.id !in row.blockers && it.state !in setOf("landed", "canceled", "failed") }
            .distinctBy { it.id }
            .sortedBy { it.id }

    /** Release a task from one blocker (owner only; the daemon refuses anyone else). */
    fun release(task: Long, blocker: Long) = send(Command(unblock = Unblock(task = task, from = listOf(blocker))))
    /** Make a task wait for another one as well (owner only). */
    fun addBlocker(task: Long, after: Long) = send(Command(block = Block(task = task, after = listOf(after))))
    /** Put a canceled task whose branch was kept back in the queue (owner only). */
    fun revive(task: Long) = send(Command(revive = TaskRef(task = task)))
    /** Approve a held self-change: the exact diff the owner was shown. */
    fun approveHold(task: Long, diffHash: String) =
        send(Command(approve_hold = ApproveHold(task = task, diff_hash = diffHash)))

    /** What Approve sends for an approval: the held diff's hash when there is one, else a plain approve. */
    fun approve(task: Long, a: Approval, priority: String = MonitorModel.DEFAULT_APPROVAL_PRIORITY) = if (a.diff_hash.isEmpty()) approve(task, priority) else approveHold(task, a.diff_hash)

    /** The first task that needs the owner, in the Home queue's order. */
    val firstNeedingYou: Long? get() = if (connected) home?.attention?.firstOrNull()?.task?.id else null

    /** What clicking the attention count does: open the first task that needs the owner. */
    fun openFirstNeedingYou() {
        val t = firstNeedingYou
        if (t != null) go(Page.Task(t)) else goHome()
    }

    fun reject(task: Long, reason: String = "") = send(Command(reject = Reject(task = task, reason = reason)))
    fun exploreAnyway(task: Long) = send(Command(explore_anyway = TaskRef(task = task)))
    fun landNow(task: Long) = send(Command(land_now = TaskRef(task = task)))
    /** Land now for a whole running batch: every member lands past its remaining tests, which run on the base after the merge. */
    /** Stop waiting for the batch window: the next group forms now and lands with its tests. */
    fun closeWindow(project: String) = send(Command(close_window = ProjectRef(project = project)))
    fun landNowBatch(batch: Long) = send(Command(land_now_batch = BatchRef(batch = batch)))
    fun force(task: Long) = send(Command(force = TaskRef(task = task)))
    fun skipTest(task: Long, step: String) = send(Command(skip = Skip(task = task, step = step)))
    /** Make a task immune to testing (a fast track): no test runs for it through landing; the full run is owed. */
    fun makeTestImmune(task: Long) = send(Command(skip = Skip(task = task, all_tests = true)))
    fun answer(task: Long, text: String, cardHash: String, context: String = "") =
        send(Command(answer = Answer(task = task, answer = text, card_hash = cardHash, context = context)))
    fun answer(task: Long, r: AnswerRequest, cardHash: String) = answer(task, r.answer, cardHash, r.context)
    /** Drop the answer that waits for other tasks: the card is a question again. Owner only. */
    fun dropWait(task: Long) = send(Command(answer = Answer(task = task, cancel_wait = true)))
    /** Ask for a diagnosis of a failed task (owner only). */
    fun diagnose(task: Long) = send(Command(diagnose = TaskRef(task = task)))
    fun addTask(project: String, title: String, body: String) =
        send(Command(add_task = AddTask(project = project, title = title, body = body)))
    /** Sets one provider's own session limit (`llm:<name>`). */
    fun setProviderSessionLimit(name: String, units: Int) =
        send(Command(set_limit = SetLimit(resource = "llm:$name", units = maxOf(0, units))))
    /** A provider card's minus (`by` -1) and plus (1): that provider's own limit moves by [by] and never goes below 0. */
    fun stepProviderSessionLimit(name: String, by: Int) {
        val limit = usage?.providers?.firstOrNull { it.name == name }?.sessions_limit?.toInt() ?: 0
        setProviderSessionLimit(name, maxOf(0, limit + by))
    }
    /** How many compiles may run at once (the daemon refuses 0). */
    fun setCompileLimit(units: Int) =
        send(Command(set_limit = SetLimit(resource = "compile", units = maxOf(1, units))))
    /** Start another compile only below [pct] percent CPU (kept to 10-100; the daemon holds 1-100 and says if it refuses). */
    fun setCompileCpuGate(pct: Int) =
        send(Command(set_gate = SetGate(name = "compile_cpu_max", value_ = pct.coerceIn(CPU_GATE_MIN, CPU_GATE_MAX).toLong())))
    /** Seconds after one compile starts before the next may (0: no wait). */
    fun setCompileSettle(seconds: Int) =
        send(Command(set_gate = SetGate(name = "compile_settle_s", value_ = seconds.coerceIn(0, SETTLE_MAX).toLong())))
    fun pause(mode: String, seconds: Long) =
        send(Command(pause = PauseWork(project = project, mode = mode, for_seconds = seconds)))
    fun resume() = send(Command(resume = ResumeWork(project = project)))

    /** Lift exactly one pause: its project (empty for everything) and its mode. */
    fun resumePause(project: String, mode: String) = send(Command(resume = ResumeWork(project = project, mode = mode)))
    /** MASON's own repository's project, when one is registered: "Improve the pipeline" files there. */
    val selfProject: String get() = header?.self_project ?: ""

    /** Change a proposal's title, body or evidence while it waits for the owner (null: unchanged). */
    fun editProposal(task: Long, title: String?, body: String?, evidence: String?) {
        val o = linkedMapOf<String, Any?>()
        title?.let { o["title"] = it }
        body?.let { o["body"] = it }
        evidence?.let { o["evidence"] = it }
        raw("POST", "/proposals/$task/edit", json = EditorJson.text(o))
    }

    /** "Improve the pipeline": ask MASON to change its own code. */
    fun improve(project: String, text: String) =
        raw("POST", "/projects/$project/improve", json = EditorJson.text(mapOf("text" to text)))

    /** Show the redacted version that would go upstream (`confirm = false`), or send it. */
    fun publish(task: Long, confirm: Boolean) =
        raw("POST", "/proposals/$task/publish", id = "publish:$task", json = EditorJson.text(mapOf("confirm" to confirm)))

    /** Open session: ask the daemon about the task's session first; the result carries on. */
    fun openSession(task: Long) {
        sessionNotice = null
        raw("POST", "/tasks/$task/session", id = "session:$task")
    }

    fun answerSessionPrompt(yes: Boolean) {
        val task = sessionPrompt ?: return
        sessionPrompt = null
        if (yes) launchSession(task, anyway = true)
    }

    private fun launchSession(task: Long, anyway: Boolean) {
        val argv = OpenSession.argv(cliPath, task, anyway)
        val launch = launcher
        val cli = cliPath
        background.execute {
            val ok = runCatching { launch?.invoke(argv) == true }.getOrDefault(false)
            if (!ok) ui.execute {
                val line = OpenSession.commandLine(cli, task, anyway)
                copier?.invoke(line)
                sessionNotice = OpenSession.copiedNotice(line)
            }
        }
    }

    /** The button of a `git_credentials` banner: the daemon's label when the remote can switch to SSH; owner only. */
    fun gitCredentialsButton(b: Banner): String? = if (canAct && b.action_label.isNotEmpty()) b.action_label else null

    /** Switch a GitHub https remote to its SSH form (the daemon derives the URL), then open the key sheet. */
    fun useSshInstead(project: String) {
        raw("POST", "/projects/$project/ssh-remote", id = "use-ssh:$project")
    }

    /** Open the key sheet for [project] and ask the daemon which keys it could use. */
    fun chooseSshKey(project: String) {
        sshKeyProject = project
        sshKeys = null
        sshKeyResult = null
        raw("GET", "/projects/$project/ssh-keys", id = "ssh-keys:$project")
    }

    /** Use this key for the project's remote. The passphrase, if any, is asked for in a dialog on the daemon's Mac, never here. */
    fun useSshKey(project: String, path: String) {
        sshKeyBusy = true
        sshKeyResult = null
        raw("POST", "/projects/$project/ssh-key", id = "ssh-key:$project", json = EditorJson.text(mapOf("path" to path)))
    }

    /**
     * Open the owner-session dialog on a session (the health banner's, the sidebar's and the task
     * page's button). [seed] is a drafted first message, placed in the composer and not sent.
     */
    fun openOwnerSession(id: Long, seed: String? = null) {
        keepQueuedChat()
        ownerSessionDialog = id
        ownerSession = null
        ownerSessionError = null
        chatRefreshing = false
        chatComposer = ChatComposer().let { if (!seed.isNullOrEmpty()) it.seed(seed) else it }
        chatKept.remove(id)?.let { chatComposer = chatComposer.restore(it) }
        sessionHistoryOpen = false
        // Subscribe first, then fetch once: the pushed updates carry the rest.
        subscribe?.invoke()
        refreshOwnerSession()
        if (chatChoices == null) raw("GET", "/sessions/choices", id = "osession-choices")
    }

    fun closeOwnerSession() {
        keepQueuedChat()
        chatRefreshing = false
        if (handoffNotice?.session == ownerSessionDialog) handoffNotice = null
        ownerSessionDialog = null
        ownerSession = null
        ownerSessionError = null
        chatComposer = ChatComposer()
        subscribe?.invoke()
    }

    private fun refreshOwnerSession() {
        val id = ownerSessionDialog ?: return
        raw("GET", "/sessions/$id", id = "osession:$id")
    }

    /**
     * Send a message now (the composer decides whether it is sent or queued: [submitChat]). With no
     * greeted connection it waits in the queue; one that is not handed over goes back to the composer.
     */
    fun sendOwnerMessage(text: String, answers: Long? = null) {
        val id = ownerSessionDialog ?: return
        if (text.isBlank()) return
        if (chatLinkDown || chatRefreshing) {
            chatComposer = chatComposer.enqueue(text, answers)
            return
        }
        val sent = ChatSent("osession-send:$id:${++chatSends}", id, text, answers, after = ownerSession?.takeIf { it.id == id }?.newestId)
        chatSent.add(sent)
        if (raw("POST", "/sessions/$id/messages", id = sent.id, json = EditorJson.text(if (answers == null) mapOf("text" to text) else mapOf("text" to text, "answers" to answers)))) {
            ownerSession = ownerSession?.copy(working = true)
        } else {
            chatSent.remove(sent)
            returnChat(id, listOf(text), readOnlyReason?.let { "Read-only: $it" } ?: CHAT_NOT_SENT)
        }
    }

    /** Return in the composer: send the draft, or queue it while a turn is in flight or the link is down. */
    fun submitChat() {
        val s = ownerSession ?: return
        if (!ChatControls.canWrite(s)) return
        val step = chatComposer.submit(working = s.working || chatHeld())
        chatComposer = step.composer
        step.send?.let { sendOwnerMessage(it) } ?: sendQueuedIfIdle()
    }

    /**
     * An option or Other text of a choices card: the same path as a typed message (queued while a
     * turn is in flight), carrying the card's row id. Only the open card takes an answer, once.
     */
    fun answerChoices(card: Long, text: String) {
        val s = ownerSession ?: return
        if (ChatControls.openCard(s)?.id != card || chatComposer.queued.any { it.answers == card }) return
        val step = chatComposer.submitAnswer(text, card, working = s.working || chatHeld())
        chatComposer = step.composer
        step.send?.let { sendOwnerMessage(it, step.answers) } ?: sendQueuedIfIdle()
    }

    // ---- the chat's messages on their way (#3999) ----

    /**
     * A message handed to the socket and not yet seen in its session. [after] is the newest row the
     * transcript held when it went (null: none was loaded), [accepted] that the daemon said yes, and
     * [lost] that the link dropped since.
     */
    private data class ChatSent(
        val id: String, val session: Long, val text: String, val answers: Long?, val after: Long?,
        val accepted: Boolean = false, val lost: Boolean = false,
    )

    private val chatSent = ArrayList<ChatSent>()
    private var chatSends = 0L
    /** Messages not delivered to a session that is not on screen; its composer gets them when it opens. */
    private val chatKept = HashMap<Long, ChatComposer>()
    /** The paired daemon (its certificate's fingerprint) that the chat state above belongs to. */
    private var chatDaemon: String? = null
    /** No greeted connection: a chat message waits in the queue. */
    internal var chatLinkDown = false
    /** Reconnected, and the open session not yet fetched again: nothing is sent before what was lost is known. */
    private var chatRefreshing = false

    /** A new message goes behind what is already waiting. */
    private fun chatHeld() = chatLinkDown || chatRefreshing || chatComposer.queued.isNotEmpty()

    private fun sendQueuedIfIdle() {
        if (ownerSession?.working == false && !chatLinkDown && !chatRefreshing) sendQueued()
    }

    private fun sendQueued() {
        val step = chatComposer.turnEnded()
        chatComposer = step.composer
        step.send?.let { sendOwnerMessage(it, step.answers) }
    }

    private fun keepQueuedChat() {
        val id = ownerSessionDialog ?: return
        chatComposer.kept()?.let { chatKept[id] = it }
    }

    /** [texts] did not arrive: back to the composer, ahead of what was typed since, with what was queued behind them. */
    private fun returnChat(session: Long, texts: List<String>, why: String?) {
        if (session == ownerSessionDialog) {
            val queued = chatComposer.queued.map { it.text }
            // An ended session returns only its queue.
            val (back, behind) = if (texts.isEmpty()) queued to emptyList<String>() else texts to queued
            chatComposer = chatComposer.clearQueue().putBack(back.joinToString("\n"), behind.joinToString("\n"))
            if (why != null) ownerSessionError = why
        } else {
            chatKept[session] = (chatKept[session] ?: ChatComposer()).putBack(texts.joinToString("\n"))
        }
    }

    /**
     * Session ids mean nothing to another daemon. Paired with another one, or with none (null), the
     * dialog closes and what was kept or in flight for the last one is dropped. [chatSends] goes on,
     * so a late answer never names a new message.
     */
    fun chatBelongsTo(daemon: String?) {
        val old = chatDaemon
        chatDaemon = daemon
        if (old == null || old == daemon) return
        if (ownerSessionDialog != null) closeOwnerSession()
        chatKept.clear()
        chatSent.clear()
        chatRefreshing = false
        handingOff.clear()
        handoffNotice = null
    }

    /**
     * A message arrived when its session holds an owner row newer than the ones seen as it went,
     * with the same text and card. Each row accounts for one message, so of two identical ones the
     * second needs a row of its own.
     */
    private fun matchChat(t: OwnerSessionTranscript) {
        var i = 0
        while (i < chatSent.size) {
            val m = chatSent[i]
            val row = m.after?.takeIf { m.session == t.id }?.let { after ->
                t.messages.filter { it.isOwner && it.id > after && it.text == m.text && (it.meta["answers"] as? Number)?.toLong() == m.answers }.minOfOrNull { it.id }
            }
            if (row == null) { i++; continue }
            chatSent.removeAt(i)
            for (j in i until chatSent.size) {
                val later = chatSent[j]
                if (later.session == m.session && later.text == m.text && later.after != null) chatSent[j] = later.copy(after = maxOf(later.after, row))
            }
        }
    }

    /** The session was fetched after a drop: what is still unaccounted for is not known to have arrived, so it is asked for again. */
    private fun giveUpChat(session: Long) {
        val gone = chatSent.filter { it.session == session && it.lost }
        chatSent.removeAll(gone.toSet())
        val unknown = gone.filter { !it.accepted }.map { it.text }
        if (unknown.isNotEmpty()) returnChat(session, unknown, CHAT_UNKNOWN)
    }

    /** A welcome: fetch the open session, and any other with a message whose fate is unknown. */
    private fun chatReconnected() {
        chatLinkDown = false
        val open = ownerSessionDialog
        chatRefreshing = open != null
        refreshOwnerSession()
        chatSent.filter { it.lost && it.session != open }.map { it.session }.distinct().forEach { raw("GET", "/sessions/$it", id = "osession:$it") }
    }

    private fun chatLost() {
        chatLinkDown = true
        chatRefreshing = false
        for (i in chatSent.indices) chatSent[i] = chatSent[i].copy(lost = true)
    }

    /** Tab in the composer: fill an empty draft with the suggested reply. True when it did. */
    fun useChatSuggestion(): Boolean {
        val s = ownerSession ?: return false
        val next = chatComposer.useSuggestion(ChatControls.currentSuggestion(s)) ?: return false
        chatComposer = next
        return true
    }

    /** The composer's field changed (a paste of terminal output is fenced). */
    fun editChatDraft(new: String) {
        val old = chatComposer.draft
        if (old != new) chatComposer = chatComposer.draftChanged(old, new)
    }

    /** Stop the turn in flight; the session stays open. */
    fun stopOwnerSession() {
        val id = ownerSessionDialog ?: return
        val s = ownerSession ?: return
        if (!ChatControls.canStop(s)) return
        raw("POST", "/sessions/$id/stop", id = "osession-stop:$id", json = "{}")
    }

    /** Change account, model, effort or access between turns (only the keys given). */
    fun changeSessionSettings(account: String? = null, model: String? = null, effort: String? = null, access: String? = null) {
        val id = ownerSessionDialog ?: return
        val s = ownerSession ?: return
        if (!ChatControls.canChangeSettings(s)) return
        raw("POST", "/sessions/$id/settings", id = "osession-settings:$id", json = ChatChoices.settingsBody(account, model, effort, access))
    }

    fun endOwnerSession() {
        val id = ownerSessionDialog ?: return
        raw("POST", "/sessions/$id/end", id = "osession-end:$id", json = "{}")
    }

    /** The task page's Chat button: open the task's session (or create it) and show it. */
    fun openTaskChat(task: Long, confirm: Boolean = false) {
        if (confirm) confirmedChats.add(task) else confirmedChats.remove(task)
        chatStepRunning = null
        chatOpenError = null
        raw("POST", "/tasks/$task/owner-session", id = "osession-open:$task", json = if (confirm) "{\"confirm\":true}" else "{}")
    }

    // ---- the pipeline review popup (#2083) ----

    /** The wand opened the Review tab: ask for the draft (and the picker's choices). Creates nothing. */
    fun beginReview() {
        reviewPopup = ReviewPopup()
        raw("GET", "/sessions/review/draft", id = "review-draft")
        if (chatChoices == null) raw("GET", "/sessions/choices", id = "osession-choices")
    }

    /** Cancel, or close without Start: nothing is sent. */
    fun cancelReview() { reviewPopup = null }

    /** Start: `POST /sessions/review` with the (edited) prompt and the choice. */
    fun startReview() {
        val p = reviewPopup?.takeIf { it.canStart } ?: return
        reviewPopup = p.copy(starting = true, error = null)
        raw("POST", "/sessions/review", id = "review-start", json = p.body(start = !opensInNativeApp))
    }

    /** The Review tab found a review chat already open: show it. */
    fun openReviewChat() {
        val id = reviewPopup?.openSession ?: return
        if (!opensInNativeApp) reviewPopup = null
        openSession(id, SessionOrigin.Review, kind = "review")
    }

    fun changeReview(f: (ReviewPopup) -> ReviewPopup) { reviewPopup = reviewPopup?.let(f) }

    private fun handleReview(r: CommandResult) {
        val p = reviewPopup ?: return
        if (r.id == "review-draft") reviewPopup = if (r.ok) p.applyDraft(r.json) else p.copy(error = r.error, loaded = true)
        if (r.id == "review-start") {
            val opened = if (r.ok) OwnerSessionOpened.parse(r.json) else null
            if (opened != null) {
                // The popup stays for the app's line; MASON's chat closes it.
                val app = opensInNativeApp
                if (!app) reviewPopup = null
                openSession(opened.id, SessionOrigin.Review, kind = "review", startReview = app && opened.created)
            } else {
                reviewPopup = p.copy(starting = false, error = if (r.ok) "The daemon's answer had no session." else r.error)
            }
        }
    }

    /** The Active sessions panel's History entry: the ended sessions. */
    fun showSessionHistory() {
        sessionHistoryOpen = true
        raw("GET", "/sessions?state=all", id = "osession-history")
    }

    /** Press an extension notice's button: run its action on the daemon. */
    fun actOnNotice(action: String) {
        val path = NoticeAction.path(action) ?: return
        if (!canAct || noticeWorking) return
        noticeWorking = true
        noticeResult = null
        raw("POST", path, id = "notice-act", json = "{}")
    }

    fun reopenOwnerSession(id: Long) = raw("POST", "/sessions/$id/reopen", id = "osession-reopen:$id", json = "{}")

    /** The title of a task the sidebar lists ("" when it does not). */
    fun taskTitle(id: Long): String = sidebar?.sections?.firstNotNullOfOrNull { s -> s.rows.firstOrNull { it.id == id } }?.title ?: ""

    /** A pushed `SessionUpdate`: rows by id, the live text, the turn's state. */
    private fun applySessionUpdate(u: SessionUpdate) {
        newProjectObserve(u)
        val t = ownerSession ?: return
        if (u.session != ownerSessionDialog) return
        val applied = t.apply(u)
        ownerSession = applied.transcript
        matchChat(applied.transcript)
        if (!applied.contiguous) refreshOwnerSession()
        chatChanged(t.working)
    }

    /** A session changed in the transcript: send the next queued message when the turn ended. */
    private fun chatChanged(wasWorking: Boolean) {
        val s = ownerSession ?: return
        if (s.ended) {
            if (chatComposer.queued.isNotEmpty()) returnChat(s.id, emptyList(), null)
            return
        }
        if (wasWorking && !s.working && !chatLinkDown && !chatRefreshing) sendQueued()
    }

    private fun handleChat(r: CommandResult) {
        val id = r.id
        handleReview(r)
        if (id == "osession-choices" && r.ok) chatChoices = ChatChoices.parse(r.json)
        if (id == "osession-history") sessionHistory = if (r.ok) SessionHistoryEntry.ended(r.json) else emptyList()
        if (id.startsWith("osession:") && r.ok) {
            // A late answer about another session is not this dialog's.
            val t = OwnerSessionTranscript.parse(r.json)
            matchChat(t)
            giveUpChat(t.id)
            if (t.id == ownerSessionDialog) {
                // After a reconnect the turn may have ended while nothing was heard: an idle session takes the next message.
                val was = chatRefreshing || ownerSession?.working ?: false
                chatRefreshing = false
                ownerSession = t
                chatChanged(was)
            }
        }
        if (id.startsWith("osession:") && !r.ok) {
            val session = id.removePrefix("osession:").toLongOrNull() ?: 0L
            if (session == ownerSessionDialog) chatRefreshing = false
            giveUpChat(session)
        }
        if (!r.ok && listOf("osession:", "osession-stop:", "osession-settings:", "osession-reopen:").any { id.startsWith(it) }) ownerSessionError = r.error
        if (id.startsWith("osession-send:")) {
            val i = chatSent.indexOfFirst { it.id == id }
            val m = chatSent.getOrNull(i)
            if (!r.ok && (m == null || m.session == ownerSessionDialog)) ownerSessionError = r.error
            if (m != null && r.ok) {
                if (m.after == null) chatSent.removeAt(i) else chatSent[i] = m.copy(accepted = true)
            } else if (m != null) {
                chatSent.removeAt(i)
                if (m.session == ownerSessionDialog) ownerSession = ownerSession?.copy(working = false)
                returnChat(m.session, listOf(m.text), r.error)
            }
        }
        // The daemon accepted it (or refused); the truth is one fetch away.
        if (id.startsWith("osession-send:")) refreshOwnerSession()
        if ((id.startsWith("osession-stop:") || id.startsWith("osession-settings:")) && r.ok) {
            ownerSessionError = null
            refreshOwnerSession()
        }
        if (id.startsWith("osession-end:") && r.ok) closeOwnerSession()
        if (id.startsWith("osession-open:")) {
            val opened = if (r.ok) OwnerSessionOpened.parse(r.json) else null
            if (opened != null) {
                val task = id.removePrefix("osession-open:").toLongOrNull() ?: 0L
                openSession(opened.id, SessionOrigin.Task(task), kind = opened.kind,
                    seed = if (opened.created) opened.draft else null, confirm = confirmedChats.remove(task))
            } else if (!r.ok && r.json.contains("\"step_running\"")) {
                chatStepRunning = id.removePrefix("osession-open:").toLongOrNull()
            } else if (!r.ok) {
                ownerSessionError = r.error
                chatOpenError = r.error
            }
        }
        if (id.startsWith("osession-reopen:")) {
            val opened = if (r.ok) OwnerSessionOpened.parse(r.json) else null
            if (opened != null) openSession(opened.id, SessionOrigin.History, kind = opened.kind) else if (!r.ok) chatOpenError = r.error
        }
    }

    // ---- Instructions dialog (s1685) ----

    /** Click on (or Return on) an option: open the dialog when it has steps, and say whether it did. */
    fun openInstructions(task: Long, card: DecisionCard, option: Int): Boolean {
        var s = InstructionsState.open(task, card, option) ?: return false
        instructionTicks[s.key]?.let { s = it.follow(card) }
        instructions = s
        instructionTicks[s.key] = s
        instructionsError = null
        return true
    }

    /** The label of the option whose dialog was opened and not sent for this task's current card, or null. */
    fun waitingOnOwner(task: Long): String? {
        val card = home?.attention?.firstOrNull { it.task?.id == task && it.card != null }?.card
            ?: taskDetail?.takeIf { it.row?.id == task }?.card
            ?: return null
        val s = (instructions?.takeIf { it.task == task && it.cardHash == card.hash })
            ?: instructionTicks.values.firstOrNull { it.task == task && it.cardHash == card.hash }
        return s?.label
    }

    /** Read the card's current steps into the open dialog (a revision replaces the list). */
    fun followInstructions(card: DecisionCard) {
        val s = instructions ?: return
        val next = s.follow(card)
        instructions = next
        instructionTicks[next.key] = next
    }

    /** A tick, skip or change in the dialog. */
    fun mutateInstructions(f: (InstructionsState) -> InstructionsState) {
        val s = instructions ?: return
        val next = f(s)
        instructions = next
        instructionTicks[next.key] = next
    }

    /** Close keeps the ticks for this card; the steps chat, if one is open, is closed with it. */
    fun closeInstructions() {
        instructions?.let { instructionTicks[it.key] = it }
        instructions = null
        stepsChatFirstMessage = null
        if (ownerSessionDialog != null) closeOwnerSession()
    }

    /** The answer box's text; kept with the ticks. */
    fun setInstructionsDraft(text: String) = mutateInstructions { it.copy(draft = text) }

    /** "Send": the answer with `steps_run` (unticked steps as pending) and the box text as context. Needs every step settled or some text. */
    fun sendInstructionsAnswer(context: String = "") {
        val s = instructions ?: return
        if (s.canSend) finishInstructions(s, s.sendsSteps, context.ifBlank { s.draft })
    }

    /** "Answer without doing them", after the dialog's confirmation. */
    fun answerWithoutSteps(context: String = "") {
        val s = instructions ?: return
        finishInstructions(s, false, context)
    }

    private fun finishInstructions(s: InstructionsState, withSteps: Boolean, context: String) {
        val c = Command(id = "answer-steps:${s.task}", answer = s.answer(context, withSteps))
        attachments.whenIdle(s.task) { if (send(c)) attachments.cardAnswered(s.task) }
    }

    /** The owner writes in the dialog's chat: the steps session is opened now (the first time), and the message goes into it once it is open. */
    fun writeToStepsChat(text: String) {
        val s = instructions ?: return
        if (text.isBlank()) return
        val open = s.session
        if (open != null && ownerSessionDialog == open) { sendOwnerMessage(text); return }
        stepsChatFirstMessage = text
        raw("POST", "/cards/${s.task}/${s.option + 1}/steps-session", id = "steps-session:${s.task}", json = "{}")
    }

    private fun handleInstructions(r: CommandResult) {
        if (r.id.startsWith("answer-steps:")) {
            if (r.ok) {
                instructions?.let { instructionTicks.remove(it.key) }
                instructions = null
                instructionsError = null
                if (ownerSessionDialog != null) closeOwnerSession()
            } else {
                instructionsError = r.error
            }
        }
        if (r.id.startsWith("steps-session:")) {
            val opened = if (r.ok) OwnerSessionOpened.parse(r.json) else null
            if (opened != null) {
                mutateInstructions { it.copy(session = opened.id) }
                openOwnerSession(opened.id)
                stepsChatFirstMessage?.let { stepsChatFirstMessage = null; sendOwnerMessage(it) }
            } else if (!r.ok) {
                stepsChatFirstMessage = null
                instructionsError = r.error
            }
        }
    }

    fun closeSshKeys() {
        sshKeyProject = null
        sshKeys = null
        sshKeyResult = null
        sshKeyBusy = false
    }

    // ---- Add Project (desktop monitors only) ----

    /** The open Add Project wizard, if any. */
    var addProject by mutableStateOf<AddProjectWizard?>(null)
        private set

    /** Shows a directory picker and returns the choice; set only where the daemon was found through this machine's daemon.json. */
    var chooseDirectory by mutableStateOf<(() -> String?)?>(null)

    fun openAddProject() {
        if (!canAct || !addProjectAvailable) return
        addProject = AddProjectWizard()
        raw("GET", "/onboarding/candidates", id = "onboard-candidates")
    }

    fun closeAddProject() { addProject = null }

    // ---- New Project (desktop monitors only; the logic is in NewProject.kt) ----

    /** The New Project wizard's state; null before a session is started. Kept while the window is closed. */
    var newProject by mutableStateOf<NewProjectState?>(null)
        internal set

    /** Whether the New Project window is shown. */
    var newProjectWindow by mutableStateOf(false)
        internal set

    /** Ask the daemon for the plan for the wizard's path and answers. */
    fun addProjectPlan() {
        val w = addProject ?: return
        if (w.path.isBlank()) { w.error = "Choose a repository first."; return }
        w.busy = true
        w.error = null
        raw("POST", "/onboarding/plan", id = "onboard-plan", json = w.planBody())
    }

    fun addProjectUseRecommended() {
        val w = addProject ?: return
        w.useRecommended()
        addProjectPlan()
    }

    fun addProjectAnswer(q: WizardQuestion, value: String) {
        val w = addProject ?: return
        w.answer(q, value)
        addProjectPlan()
    }

    fun addProjectBack() {
        val w = addProject ?: return
        if (w.back()) addProjectPlan()
    }

    fun addProjectApply() {
        val w = addProject ?: return
        w.startApply()
        raw("POST", "/onboarding/apply", id = "onboard-apply", json = w.planBody())
    }

    private fun onboardingResult(r: CommandResult) {
        val w = addProject ?: return
        when (r.id) {
            "onboard-candidates" -> if (r.ok) w.candidatesArrived(r.json) else w.error = r.error
            "onboard-plan" -> if (r.ok) { if (w.planArrived(r.json)) addProjectPlan() } else w.planFailed(r.error)
            "onboard-apply" -> w.applyArrived(r.ok, r.json, r.error)?.let { id ->
                project = id
            }
        }
    }

    /** The owner's "approve protected file changes" for one task (#1714). */
    fun setProtectedApproval(task: Long, on: Boolean) =
        raw("POST", "/tasks/$task/approve-protected", json = "{\"on\":$on}")

    // ---- standing approval (#2498) ----

    /** Projects with a standing approval of protected-file changes, as `GET /self` last said. */
    var standingApprovals by mutableStateOf<List<StandingApproval>>(emptyList())
    /** Always allow pressed, not yet confirmed. */
    var standingAsk by mutableStateOf<StandingAsk?>(null)
    var standingNotice by mutableStateOf<String?>(null)
    private var lastStandingRefresh = 0L

    fun standingApproval(project: String): StandingApproval? = standingApprovals.firstOrNull { it.project == project }

    /** Ask the daemon which projects have one (on Settings, and every little while). */
    fun refreshStandingApprovals() = raw("GET", "/self", id = "standing-list")

    /** Always allow was pressed: ask first, send nothing. */
    fun askStandingApproval(project: String, duration: StandingDuration = StandingDuration.DEFAULT) {
        if (canAct) standingAsk = StandingAsk(project, duration)
    }

    fun cancelStandingApproval() { standingAsk = null }

    /** "Always allow" in the confirmation. */
    fun confirmStandingApproval() {
        val a = standingAsk ?: return
        standingAsk = null
        setStandingApproval(a.project, a.duration.hours)
    }

    /** `POST /projects/<p>/standing-approval` with `{"hours": N}` or `{"hours": null}`. */
    fun setStandingApproval(project: String, hours: Int?) {
        if (!canAct) return
        standingNotice = null
        raw("POST", standingPath(project), id = "standing-set", json = "{\"hours\":${hours ?: "null"}}")
    }

    /** Turn it off: no confirmation. */
    fun clearStandingApproval(project: String) {
        if (!canAct) return
        standingNotice = null
        raw("DELETE", standingPath(project), id = "standing-clear")
    }

    private fun standingPath(project: String) =
        "/projects/${java.net.URLEncoder.encode(project, "UTF-8").replace("+", "%20")}/standing-approval"

    private fun handleStanding(r: CommandResult) {
        if (!r.ok) { standingNotice = r.error; return }
        if (r.id == "standing-list") standingApprovals = StandingApproval.list(r.json) else refreshStandingApprovals()
    }

    // ---- Providers screen (the daemon's /providers endpoints) ----

    /** Ask for the policy (the cards themselves come from the usage view). */
    fun refreshProviders() {
        raw("GET", "/providers", id = "prov-list")
        raw("GET", "/llm/routing", id = "prov-routing")
    }

    /**
     * Ask for the live view once, and again after each pause while there is a local model, until the
     * caller is cancelled (the page that shows it leaves the front). The one ask finds a local model
     * that the usage does not call "local".
     */
    suspend fun followProviderLive() {
        do {
            askProviderLive()
            if (!hasLocalProviders) return
            providerLivePause()
        } while (true)
    }

    internal fun askProviderLive() {
        if (connected && readOnlyReason == null) raw("GET", "/providers/live", id = "prov-live")
    }

    fun switchProviderRouting(m: String) {
        if (canAct && ProviderRouting.isKnown(m)) raw("POST", "/llm/routing", id = "prov-routing-set", json = ProviderRouting.body(m))
    }

    /** Open the Provider settings dialog and read every account's models view. */
    fun openProviderSettings() {
        if (!canAct) return
        providerSettingsNote = null
        providerSettingsOpen = true
        usage?.providers.orEmpty().map { it.name }.distinct().forEach { refreshProviderModels(it) }
    }

    fun closeProviderSettings() { providerSettingsOpen = false }

    fun refreshProviderModels(account: String) { raw("GET", "/providers/$account/models", id = "prov-models:$account") }

    /** Choose [model] ("" = the built-in table) for one cell of [adapter]'s mapping, shared by every account of it. */
    fun setTierModel(adapter: String, tier: String, level: String, model: String): Boolean {
        if (!canAct) return false
        providerSettingsNote = null
        return send(Command(id = "prov-tier:$adapter/$tier/$level", set_tier_model = SetTierModel(adapter_ = adapter, tier = tier, level = level, model = model)))
    }

    /** The name an account is shown under; empty clears it. */
    fun setProviderLabel(name: String, label: String): Boolean {
        if (!canAct) return false
        return send(Command(id = "prov-label:$name", set_provider_label = SetProviderLabel(name = name, label = label.trim())))
    }

    fun pauseProvider(name: String) { if (canAct) raw("POST", "/providers/$name/pause", id = "prov-pause", json = "{}") }
    fun resumeProvider(name: String) { if (canAct) raw("POST", "/providers/$name/resume", id = "prov-resume", json = "{}") }
    /** Stop the account's model server: when its sessions have ended, or [now]. */
    fun stopProviderServer(name: String, now: Boolean = false) {
        if (canAct) raw("POST", "/providers/$name/server/stop", json = "{\"now\":$now}")
    }
    fun startProviderServer(name: String) { if (canAct) raw("POST", "/providers/$name/server/start", json = "{}") }
    /** Cancel a stop that still waits for its sessions: the daemon's start call does that. */
    fun keepProviderServer(name: String) {
        if (canAct) raw("POST", "/providers/$name/server/start", json = PendingCommand.KEEP_RUNNING_BODY)
    }

    /** Save the new order, the names top to bottom. */
    fun orderProviders(names: List<String>) {
        if (canAct) raw("POST", "/providers/order", id = "prov-order", json = org.json.JSONObject().put("order", org.json.JSONArray(names)).toString())
    }

    fun switchProviderPolicy(p: String) {
        if (canAct) raw("POST", "/llm/policy", id = "prov-policy", json = org.json.JSONObject().put("policy", p).toString())
    }

    /** End a task's wait at a provider limit and start it on another account. */
    fun moveToAnotherProvider(task: Long) {
        if (canAct) raw("POST", "/tasks/$task/move", id = "prov-move:$task", json = "{}")
    }

    fun openAddProvider() {
        if (!canAct) return
        addProvider = AddProviderForm()
        raw("GET", "/providers/adapters", id = "prov-adapters")
    }

    fun closeAddProvider() { addProvider = null; refreshProviders() }

    /** Add the account as filled in; with [thenTest] run its smoke test as soon as it is there. */
    fun submitAddProvider(thenTest: Boolean) {
        val f = addProvider ?: return
        if (!f.canSubmit) return
        f.refusal = null
        if (f.added) { if (thenTest) testProvider(f.name.trim()); return }
        f.busy = true
        raw("POST", "/providers", id = if (thenTest) "prov-add-test" else "prov-add", json = f.body())
    }

    fun testProvider(name: String) {
        addProvider?.busy = true
        raw("POST", "/providers/$name/test", id = "prov-test-start", json = "{}")
    }

    fun pollProviderTest() {
        val f = addProvider ?: return
        if (f.added) raw("GET", "/providers/${f.name.trim()}/test", id = "prov-test")
    }

    private fun providersResult(r: CommandResult) {
        when (r.id) {
            "prov-list" -> if (r.ok) try {
                org.json.JSONObject(r.json).optString("policy").takeIf { it.isNotEmpty() }?.let { providerPolicy = it }
            } catch (e: org.json.JSONException) { }
            // A daemon from before the call refuses it: the cards then have no live lines.
            "prov-live" -> if (r.ok) Codec.message(r.json, mason.v1.ProviderLiveView::class.java)?.let {
                providerLive.apply(it)
                settleAfterView(usage = true, live = true)
            }
            "prov-adapters" -> addProvider?.let { if (r.ok) it.adapters = AdapterInfo.list(r.json) else it.refusal = r.error }
            "prov-add", "prov-add-test" -> addProvider?.let { f ->
                f.busy = false
                if (r.ok) {
                    f.added = true
                    if (r.id == "prov-add-test") testProvider(f.name.trim()) else closeAddProvider()
                } else f.refusal = r.error
            }
            "prov-test-start" -> addProvider?.let { f ->
                f.busy = false
                if (r.ok) pollProviderTest() else f.refusal = r.error
            }
            "prov-test" -> if (r.ok) addProvider?.test = ProviderTestResult.parse(r.json)
            "prov-routing" -> if (r.ok) try {
                org.json.JSONObject(r.json).optString("routing").takeIf { it.isNotEmpty() }?.let { providerRouting = it }
            } catch (e: org.json.JSONException) { }
            "prov-routing-set" -> if (r.ok) refreshProviders() else providerNotice = r.error
            "prov-policy" -> if (r.ok) refreshProviders() else providerNotice = r.error
            else -> if (r.id.startsWith("prov-models:")) {
                val account = r.id.removePrefix("prov-models:")
                if (r.ok) ProviderModels.parse(r.json)?.let { providerModels[account] = it } else providerSettingsNote = r.error
            } else if (r.id.startsWith("prov-tier:")) {
                if (!r.ok) providerSettingsNote = r.error else {
                    val o = try { org.json.JSONObject(r.json) } catch (e: org.json.JSONException) { null }
                    providerSettingsNote = o?.optString("note")?.takeIf { it.isNotEmpty() }
                    val adapter = r.id.removePrefix("prov-tier:").substringBefore('/')
                    providerModels.values.filter { it.adapter == adapter }.map { it.account }.forEach { refreshProviderModels(it) }
                }
            } else if (r.id.startsWith("prov-label:")) {
                if (!r.ok) providerSettingsNote = r.error
            } else {
                val task = if (r.id.startsWith("prov-move:")) r.id.removePrefix("prov-move:").toLongOrNull() else null
                if (task != null) {
                    if (r.ok) moveRefusals.remove(task) else moveRefusals[task] = r.error
                } else if (!r.ok) providerNotice = r.error
            }
        }
    }

    fun raw(method: String, path: String, id: String = "", json: String = "") =
        send(Command(id = id, raw = Raw(method = method, path = path, json = json)))

    // ---- settings (s430) ----

    /** Ask for the Settings page's data: the project's settings and the notification routes. */
    fun loadSettings() {
        testGroupsSaving = false
        val p = editorProject
        if (p.isNotEmpty()) raw("GET", SettingsPayload.path(p), id = "settings")
        raw("GET", "/notify/settings", id = "notify-settings")
        raw("GET", "/remote", id = "remote")
        raw("GET", "/review", id = "review")
    }

    /** Change one setting of the pipeline review (a body from [SettingsPayload]). */
    fun changeReviewSetting(body: String) {
        settingsNotice = null
        raw("POST", "/review", id = "review-save", json = body)
    }

    /** File a pipeline review now. */
    fun runReview() {
        settingsNotice = null
        raw("POST", "/review/run", id = "review-run", json = "{}")
    }

    /** Change the global placement mode; the page reloads `/remote` on the answer. */
    fun changeGlobalMode(mode: String) {
        settingsNotice = null
        raw("POST", "/remote", id = "remote-save", json = SettingsPayload.remoteMode(mode))
    }

    /** Change the selected project's placement mode. */
    fun changeProjectMode(mode: String) {
        settingsNotice = null
        raw("POST", "/remote", id = "remote-save", json = SettingsPayload.remoteMode(mode, editorProject))
    }

    /** Change one project setting (a body from [SettingsPayload]); the page reloads on the answer. */
    fun changeProjectSetting(body: String) {
        settingsNotice = null
        raw("POST", SettingsPayload.path(editorProject), id = "settings-save", json = body)
    }

    // ---- test groups (docs/test-groups.md) ----

    /** May this client change the groups of the loaded project? */
    val canEditTestGroups: Boolean get() = canAct && settings?.testGroups?.owner != false

    /** The draft of the loaded project, or null while it shows what is saved. */
    val activeTestGroupsDraft: TestGroupsDraft?
        get() = testGroupsDraft?.takeIf { testGroupsProject == settings?.project }

    /** Change the draft, starting it from what is saved. */
    fun editTestGroups(edit: (TestGroupsDraft) -> TestGroupsDraft) {
        val s = settings ?: return
        val saved = s.testGroups ?: return
        if (!canEditTestGroups || testGroupsSaving) return
        val d = edit(activeTestGroupsDraft ?: TestGroupsDraft.of(saved))
        testGroupsProject = s.project
        testGroupsDraft = d
        testGroupsError = null
        testGroupsAsk = null
    }

    fun presetTestGroups() = editTestGroups { TestGroupsDraft.preset(warnSlow = settings?.testGroups?.paired != true) }

    fun cancelTestGroups() {
        testGroupsDraft = null
        testGroupsError = null
        testGroupsAsk = null
    }

    /** Send the draft as one change; asks first when it must be confirmed. */
    fun saveTestGroups(confirmed: Boolean = false) {
        val s = settings ?: return
        val saved = s.testGroups ?: return
        val d = activeTestGroupsDraft ?: return
        if (!canEditTestGroups || testGroupsSaving || !d.isValid || !d.isDirty(saved)) return
        val ask = d.confirmation(saved)
        if (!confirmed && ask != null) {
            testGroupsAsk = ask
            return
        }
        testGroupsAsk = null
        testGroupsError = null
        testGroupsSaving = true
        settingsNotice = null
        raw("POST", SettingsPayload.path(s.project), id = "test-groups-save", json = d.payload(saved, confirmed))
    }

    private fun testGroupsAnswered(r: mason.v1.CommandResult) {
        testGroupsSaving = false
        when {
            r.ok -> {
                cancelTestGroups()
                settingsNotice = SettingsPayload.done(r.id)
                loadSettings()
            }
            // The daemon wants a yes this client did not foresee.
            r.status == 409 && "confirm: true" in r.error -> testGroupsAsk = TestGroupsDraft.ON_RED
            else -> testGroupsError = r.error
        }
    }

    fun changeNotifySetting(body: String) {
        settingsNotice = null
        raw("POST", "/notify/settings", id = "notify-save", json = body)
    }

    fun testNotification(channel: String) {
        settingsNotice = null
        raw("POST", "/notify/test", id = "notify-test", json = SettingsPayload.test(channel))
    }

    /** Ask for the LAN state and the paired devices. */
    fun loadDevices() {
        raw("GET", "/lan", id = "lan")
        raw("GET", "/devices", id = "devices")
    }

    /** Make a pairing code for a new device; [role] is "owner" or "viewer". */
    fun issuePairCode(role: String) {
        devicesNotice = null
        raw("POST", "/pair/codes", id = "pair-code", json = Codec.body(mapOf("role" to role)))
    }

    fun closePairing() { pairOffer = null }
    /** The dialog an Allow on a pairing request opened was dismissed. */
    fun closePairSheet() { pairSheetRole = null; pairOffer = null }

    fun revokeDevice(id: Long) {
        devicesNotice = null
        raw("POST", "/devices/$id/revoke", id = "device-revoke:$id", json = "{}")
    }

    fun runSchedule(name: String) {
        settingsNotice = null
        raw("POST", "/schedules/run", id = "schedule-run", json = SettingsPayload.runSchedule(editorProject, name))
    }

    // ---- the pipeline editor (Part 18) ----

    /** The project the editor is about: the one picked, else the first there is. */
    val editorProject: String get() = project.ifEmpty { header?.projects?.firstOrNull() ?: "" }

    fun selectStep(name: String) {
        editorStep = name
        subscribe?.invoke()
    }

    /** One operation on the draft, as the daemon's editor API takes it. */
    fun editorOp(op: Map<String, Any?>) = raw("POST", "/projects/$editorProject/editor/op", json = EditorJson.text(op))

    /** `undo`, `redo`, `discard`, `simulate` or `apply`. */
    fun editorCall(what: String, body: Map<String, Any?> = emptyMap()) =
        raw("POST", "/projects/$editorProject/editor/$what", json = EditorJson.text(body))

    // ---- live progress ----

    /** The daemon's time now, ms since the epoch, by this device's clock and the offset. */
    fun daemonNow(local: Long = System.currentTimeMillis()): Long = max(0L, local + clockOffsetMs)

    internal fun anchor(daemonNow: Long, local: Long = System.currentTimeMillis()) {
        if (daemonNow > 0) clockOffsetMs = daemonNow - local
    }

    /**
     * How held progress is put off to the next frame: `flush` is to run once, later, on the UI thread.
     * Null (headless tools, tests) applies each progress message at once.
     */
    var scheduleProgressFlush: ((() -> Unit) -> Unit)? = null
    private val pendingProgress = ArrayList<StepProgress>()
    private var flushScheduled = false

    /** A progress message from the stream: held until the next frame, so a burst costs one sidebar publish. */
    internal fun enqueue(p: StepProgress) {
        val schedule = scheduleProgressFlush
        if (schedule == null) {
            apply(p)
            return
        }
        pendingProgress += p
        if (flushScheduled) return
        flushScheduled = true
        schedule { flushProgress() }
    }

    /** Apply what was held, in order, as one batch. Every other message flushes first, so order is kept. */
    fun flushProgress() {
        flushScheduled = false
        if (pendingProgress.isEmpty()) return
        val batch = pendingProgress.toList()
        pendingProgress.clear()
        applyAll(batch)
    }

    /** A step's progress arrived without a view: put it into the task page and the rows, and follow the log. */
    fun apply(p: StepProgress, local: Long = System.currentTimeMillis()) = applyAll(listOf(p), local)

    /** Several progress messages at once: one write to the task page, one to the sidebar, one pass over its rows. */
    private fun applyAll(ps: List<StepProgress>, local: Long = System.currentTimeMillis()) {
        ps.lastOrNull { it.now_ms > 0 }?.let { anchor(it.now_ms, local) }
        val withCell = ps.filter { it.progress != null }
        if (withCell.isEmpty()) return
        fun merged(old: List<ProgressCell>, cell: ProgressCell): List<ProgressCell>? {
            val i = old.indexOfFirst { it.step == cell.step }
            if (i < 0) return null
            // A finished or stopped run says what it ended as on the next view; until then, no "running".
            val c = if (cell.state != CellState.PART && cell.state != CellState.HATCHED) cell.copy(label = "") else cell
            return old.toMutableList().also { it[i] = c }
        }
        taskDetail?.let { d ->
            var row = d.row
            if (row != null) {
                var changed = false
                val lines = ArrayList<String>()
                for (p in withCell) {
                    val cur = row ?: break
                    if (cur.id != p.task) continue
                    val cells = merged(cur.progress, p.progress!!)
                    if (cells != null) { row = cur.copy(progress = cells); changed = true }
                    lines += p.log
                }
                if (changed) taskDetail = d.copy(row = row)
                appendLog(lines)
            }
        }
        sidebar?.let { s ->
            val latest = HashMap<Long, MutableList<ProgressCell>>()
            for (p in withCell) latest.getOrPut(p.task) { ArrayList() }.add(p.progress!!)
            var changed = false
            val sections = s.sections.map { sec ->
                sec.copy(rows = sec.rows.map { row ->
                    val cells = latest[row.id]
                    if (cells == null) row else {
                        var progress = row.progress
                        var hit = false
                        for (c in cells) merged(progress, c)?.let { progress = it; hit = true }
                        if (hit) { changed = true; row.copy(progress = progress) } else row
                    }
                })
            }
            if (changed) sidebar = s.copy(sections = sections)
        }
    }

    internal fun appendLog(lines: List<String>) {
        if (lines.isEmpty()) return
        liveLog = (liveLog + lines).takeLast(LOG_KEEP)
    }

    // ---- updates from the daemon ----

    fun apply(m: ServerMessage) {
        m.step_progress?.let { enqueue(it); return }
        flushProgress()
        m.restarting?.let { noteRestarting(it); return }
        m.welcome?.let { w ->
            // Serving again: a restart announced before is over.
            clearRestarting()
            connected = true; refusedStatus = null
            connections++
            reconnecting = false
            announcer.connectionRestored()
            pending = emptyMap()
            if (w.resume == ResumeKind.SNAPSHOT) { lastSeq = 0; lastViewSeq = 0; appliedViewSeq.clear() }
            daemonVersion = w.version
            demo = w.demo
            localDaemon = w.role.isEmpty()
            // A build asked for on the connection that just went has no answer coming.
            if (!monitorAsked) updating = null
            anchor(w.now_ms)
            isOwner = w.owner
            readOnlyReason = if (w.min_protocol > PROTOCOL)
                "This monitor speaks protocol $PROTOCOL, but the daemon needs ${w.min_protocol} or newer. Update the monitor; until then it can only look."
            else null
            chatReconnected()
            // What is still missing is asked for again on this connection.
            awaitedSince = emptyMap()
            noteAwaited()
        }
        m.snapshot?.let { s ->
            lastSeq = max(lastSeq, s.seq)
            s.views.forEach(::apply)
        }
        m.session_update?.let(::applySessionUpdate)
        m.events?.let { e -> e.events.lastOrNull()?.let { lastSeq = max(lastSeq, it.seq) } }
        m.view?.let { u ->
            // A view older than one already applied (out-of-order arrival) is stale: drop it.
            val kind = u.view?.let(::viewKind)
            val stale = kind != null && u.seq > 0 && u.seq < (appliedViewSeq[kind] ?: 0L)
            lastSeq = max(lastSeq, u.seq)
            if (!stale) {
                lastViewSeq = max(lastViewSeq, u.seq)
                if (kind != null) appliedViewSeq[kind] = max(appliedViewSeq[kind] ?: 0L, u.seq)
                u.view?.let(::apply)
            }
        }
        m.result?.let { r ->
            lastResult = if (r.ok) null else r.error
            settle(r)
            if (r.id.startsWith("session:")) r.id.removePrefix("session:").toLongOrNull()?.let { task ->
                when (val d = OpenSession.decide(r.ok, r.json, r.error)) {
                    OpenSession.Decision.Confirm -> sessionPrompt = task
                    is OpenSession.Decision.Launch -> launchSession(task, d.anyway)
                    is OpenSession.Decision.Failed -> sessionNotice = d.why
                }
            }
            handleChat(r)
            handleHandoff(r)
            handleProblems(r)
            handleOwnerAction(r)
            handleInstructions(r)
            if (r.id.startsWith("release-")) handleReleases(r)
            if (r.id.startsWith("use-ssh:")) {
                val project = r.id.removePrefix("use-ssh:")
                if (r.ok) chooseSshKey(project) else { sshKeyProject = project; sshKeyResult = r.error }
            }
            if (r.id.startsWith("ssh-keys:")) { if (r.ok) sshKeys = SshKeyList.parse(r.json) else sshKeyResult = r.error }
            if (r.id.startsWith("ssh-key:")) {
                sshKeyBusy = false
                if (r.ok) { sshKeyResult = "The remote accepted the key. Landing is released."; sshKeyProject = null } else sshKeyResult = r.error
            }
            if (r.id == "announce" && r.ok) announcer.handleClaim(r.json)
            if (r.id == "update-daemon" && !r.ok) updateError = r.error
            if (r.id == "update-monitor") {
                if (r.ok) monitorAsked = true else monitorUpdateFailed(r.error)
            }
            if (r.id == "health" && r.ok) health = HealthSnapshot.parse(r.json)
            if (r.id == "introspection" && r.ok) introspection = IntrospectionSnapshot.parse(r.json)
            if (r.id == "settings" && r.ok) settings = SettingsSnapshot.parse(r.json)
            if (r.id == "lan" && r.ok) lanStatus = LanStatus.parse(r.json)
            LandingPageData.onResult(this, r)
            if (r.id == "devices" && r.ok) devices = DeviceList.parse(r.json)
            if (r.id.startsWith("pair-allow:")) {
                if (r.ok) {
                    // The request is a doorbell: this monitor makes the code and shows the QR.
                    pairSheetRole = if (r.id.removePrefix("pair-allow:") == "owner") "owner" else "viewer"
                    issuePairCode(pairSheetRole ?: "viewer")
                } else devicesNotice = r.error
            }
            if (r.id == "pair-mute") devicesNotice = if (r.ok) PairRequest.MUTED_NOTICE else r.error
            if (r.id == "pair-code") {
                if (r.ok) {
                    pairOffer = PairOffer.parse(r.json, System.currentTimeMillis())
                    if (pairOffer == null) devicesNotice = "The daemon sent a pairing code this monitor could not read."
                } else devicesNotice = r.error
            }
            if (r.id.startsWith("device-revoke:")) {
                if (r.ok) { devicesNotice = "Revoked."; loadDevices() } else devicesNotice = r.error
            }
            if (r.id == "notify-settings" && r.ok) notifySettings = NotifySettings.parse(r.json)
            if (r.id == "remote" && r.ok) remoteSettings = RemoteSettings.parse(r.json)
            if (r.id == "review" && r.ok) reviewSettings = ReviewSettings.parse(r.json)
            // The answer to a change is the review as it stands; a refusal asks for it again.
            if (r.id == "review-save") {
                settingsAnswers++
                if (r.ok) reviewSettings = ReviewSettings.parse(r.json) else raw("GET", "/review", id = "review")
            }
            if (r.id == "review-run" && r.ok) raw("GET", "/review", id = "review")
            if (r.id == "notice-act") {
                noticeWorking = false
                noticeResult = if (r.ok) NoticeAction.message(r.json) else r.error
            }
            if (r.id == "release-trigger-preview") {
                releaseTriggerDiff = if (r.ok) ReleaseSettings.diff(r.json) else null
                releaseTriggerNotice = if (r.ok) null else r.error
            }
            if (r.id == "release-trigger-save") {
                releaseTriggerDiff = null
                releaseTriggerNotice = if (r.ok) "Saved. The schedule reloaded." else r.error
                if (r.ok) loadSettings()
            }
            if (r.id == "test-groups-save") testGroupsAnswered(r)
            if (r.id in SETTINGS_RESULTS) {
                settingsNotice = if (r.ok) SettingsPayload.done(r.id) else r.error
                settingsAnswers++
                if (r.ok && (r.id == "settings-save" || r.id == "notify-save")) loadSettings()
                if (r.ok && r.id == "remote-save") raw("GET", "/remote", id = "remote")
            }
            handleReleaseCleanup(r)
            handleReleaseRetry(r)
            if (r.id.startsWith("publish:") && r.ok) publishPreview = PublishPreview.parse(r.json)
            if (r.id.startsWith("onboard-")) onboardingResult(r)
            if (r.id.startsWith("np-")) newProjectResult(r)
            if (r.id.startsWith("prov-")) providersResult(r)
            if (r.id.startsWith("standing-")) handleStanding(r)
            onResult?.invoke(r)
        }
    }

    /** Forget every number computed for the previous selection, so it never shows under the new
     *  name. The header keeps its project list and banners (the picker needs them); its counts and
     *  intake lists go. */
    internal fun clearProjectScoped() {
        header = header?.copy(counts = emptyList(), attention = 0, status = "", candidates = emptyList(), pending_issues = emptyList(), project = projectState)
        sidebar = null
        home = null
        landing = null
        releases = null
        downloads = null
        downloadsBy = "day"
        downloadsOther = false
        taskGraph = null
        landed = null
        timeline = null
        awaitedSince = emptyMap()
        noteAwaited()
    }

    /** The project a view was computed for, when it is one of the project-scoped views. */
    private fun scopeOf(v: View): String? =
        v.header_?.project ?: v.sidebar?.project ?: v.home?.project ?: v.landing?.project ?: v.releases?.project ?: v.downloads?.project ?: v.task_graph?.project ?: v.landed?.project ?: v.timeline?.project

    /** Chime once when a task that needs the owner appears that was not there before. */
    internal fun noteAttention(s: SidebarView) {
        val ids = s.sections.filter { it.state in WANTING }.flatMap { it.rows.map { r -> r.id } }.toSet()
        val seen = attentionSeen
        attentionSeen = ids
        if (seen != null && !muted && !announcer.heardFromDaemon && (ids - seen).isNotEmpty()) onAttention?.invoke()
    }

    fun apply(v: View) {
        // A view computed for another filter (a rebuild in flight when the picker changed, or
        // one resumed after a reconnect) is dropped.
        scopeOf(v)?.let { if (it != projectState) return }
        viewsFrom = connections
        v.header_?.let {
            header = it
            headerStamp = connections to projectState
            noteMonitorBuild()
        }
        v.sidebar?.let { moveRefusals.clear(); sidebarFrom = connections; sidebarProject = projectState; sidebar = it; noteAttention(it); settleAfterView() }
        v.home?.let {
            homeFrom = connections
            home = it
            if (it.cpu != cpu) {
                cpu = it.cpu
                cpuColors = cpuPalette.assign(it.cpu?.shares.orEmpty().filter { s -> s.kind == "task" }.map { s -> s.task })
            }
        }
        v.task_detail?.let { d ->
            // A different task's page starts its log over; the same task's view carries the tail again.
            detailFrom = connections
            taskDetail = d
            liveLog = d.log_tail.split("\n").dropLastWhile { it.isEmpty() }.takeLast(LOG_KEEP)
            settleAfterView()
        }
        v.cpu_history?.let { cpuHistory = it }
        v.disk_history?.let { noteDisk(it) }
        v.landing?.let { landingFrom = connections; landing = it }
        v.testing_pause_options?.let { noteTestingPauseOptions(it) }
        v.task_graph?.let {
            taskGraphFrom = connections
            if (taskGraph != it) taskGraph = it
        }
        v.landed?.let { if (landed != it) landed = it }
        v.projects?.let { if (projectCards != it) projectCards = it; settleProblems(it) }
        v.diagnosis?.let(::noteDiagnosis)
        v.timeline?.let { if (timeline != it) timeline = it }
        v.releases?.let { releasesFrom = connections; if (releases != it) releases = it }
        // Only the width and switch the page asked for; a view for another pair is dropped.
        v.downloads?.let { if (it.by_ == downloadsBy && it.other == downloadsOther && downloads != it) downloads = it }
        // Only the build the page shows; a view for another id is dropped.
        v.release?.let { x -> (page as? Page.Release)?.takeIf { it.id == x.id }?.let { if (releaseBuild != x) releaseBuild = x } }
        v.usage?.let { usage = it; settleAfterView(usage = true) }
        v.editor?.let { editor = it }
        if (awaitedSince.isNotEmpty()) noteArrived()
    }

    /** The HTTP status the daemon refused this monitor with (401/403/426), or null: it answered, so it is not down. */
    var refusedStatus by mutableStateOf<Int?>(null)

    /** The daemon answered and refused the upgrade: say the monitor is too old, never "daemon down". */
    fun refused(status: Int) {
        connected = false
        reconnecting = false
        refusedStatus = status
        chatLost()
        markPendingNotSent()
        announcer.connectionRestored()
    }

    /**
     * masond announced a planned restart: remember when it is due back, and hold off the
     * daemon-down state and its speech until that time plus a margin has passed.
     */
    fun noteRestarting(r: Restarting, nowMs: Long = System.currentTimeMillis()) {
        val n = RestartNotice(r.reason, r.to, maxOf(r.planned_downtime_ms, 0L), nowMs)
        restarting = n
        announcer.holdDaemonDown(n.graceEndsMs, n.afterWhat)
    }

    /** A daemon is serving again (or the restart never happened): nothing is awaited. */
    fun clearRestarting() {
        restarting = null
        announcer.holdDaemonDown(null, "")
    }

    /** How long until the one try right when the daemon is due back; null when none is pending. */
    fun restartRetryWaitMs(nowMs: Long): Long? {
        val n = restarting ?: return null
        if (connected) return null
        val wait = n.expectedBackMs - nowMs
        return if (wait > 0) wait else null
    }

    /** The connection banner's line while a planned restart is awaited, or null. */
    fun restartBannerText(nowMs: Long): String? {
        val n = restarting ?: return null
        if (connected || nowMs >= n.graceEndsMs) return null
        val left = (n.expectedBackMs - nowMs + 999) / 1000
        return if (left > 0) "${n.what} — back in ~$left s" else "${n.what} — taking longer than expected"
    }

    fun disconnected(nowMs: Long = System.currentTimeMillis()) {
        refusedStatus = null
        connected = false
        reconnecting = true
        chatLost()
        markPendingNotSent()
        announcer.connectionLost(nowMs)
    }

    /** When each subscribed view that is not held was first asked for. Declared last with its
     *  `init`, which reads the page and the views above. */
    internal var awaitedSince by mutableStateOf(mapOf<AwaitedView, Long>())

    init { noteAwaited() }

    companion object {
        /** A refusal about this client itself: a missing secret, a forbidden origin, a protocol too old. */
        fun isClientRefusal(status: Int) = status == 401 || status == 403 || status == 426

        const val CHAT_NOT_SENT = "Not sent: reconnecting. The message is back in the box."
        const val CHAT_UNKNOWN = "The link dropped and the message is not in the session. It is back in the box: send it again if you still want to."

        const val REFUSED_TEXT = "This monitor is too old for this daemon: update the monitor."

        /** The badge's words for a daemon advice ("none", "wait", "soon", "now"); empty for anything else. */
        fun adviceBadge(advice: String): String = when (advice) {
            "none" -> "Not needed"
            "wait" -> "Can wait for quiet"
            "soon" -> "Update soon"
            "now" -> "Update now"
            else -> ""
        }

        /** The priorities the approval picker offers, and the one it starts at. */
        val APPROVAL_PRIORITIES = listOf("urgent", "high", "normal", "low")
        const val DEFAULT_APPROVAL_PRIORITY = "normal"
        /** The CPU gate's range in the monitor, and the most the settle stepper asks for. */
        const val CPU_GATE_MIN = 10
        const val CPU_GATE_MAX = 100
        const val SETTLE_MAX = 600

        /** The project a `push_auth` banner is about: its text starts "<project>: ". */
        fun pushAuthProject(b: Banner): String = b.text.substringBefore(":")

        /** The protocol this monitor speaks. */
        const val PROTOCOL = 2
        const val MONITOR_KIND = "compose"
        const val LOG_KEEP = 40
        const val CLAIM_EVERY_MS = 3_000L
        const val STANDING_EVERY_MS = 15_000L
        const val KEY_SCALE = "textScale"
        const val KEY_MUTE = "muted"
        const val KEY_SESSION_TARGET = "agentSessionsTarget"
        const val KEY_GRAPH_SCALE = "graphScale"
        const val KEY_GRAPH_VERTICAL = "graphVertical"
        const val KEY_GRAPH_LAYOUT = "taskGraph.layout"
        const val KEY_TIMELINE_SPAN = "timeline.spanMs"
        const val KEY_TIMELINE_HIDDEN = "timeline.hidden"
        const val KEY_HIDDEN_VOLUMES = "disk.hidden"
        const val KEY_SIDEBAR = "sidebarWidth"
        const val KEY_SIDEBAR_HIDDEN = "sidebarHidden"
        /** What one window keeps for itself (see [WindowPreferences]); everything else is shared. */
        fun isPerWindow(key: String) = key == KEY_SIDEBAR || key == KEY_SIDEBAR_HIDDEN ||
            key.startsWith(LandingCards.WIDTH_KEY_PREFIX) || key.startsWith("taskCard.size.")
        /** Text zoom stops scaling the panel here, as before. */
        const val SIDEBAR_SCALE_CAP = 1.5
        fun clampSidebar(w: Double): Double =
            if (!w.isFinite()) MasonTokens.sizeSidebarWidth.toDouble()
            else min(MasonTokens.sizeSidebarWidthMax.toDouble(), max(MasonTokens.sizeSidebarWidthMin.toDouble(), w))
        fun sidebarFactor(scale: Double) = min(scale, SIDEBAR_SCALE_CAP)
        /** The width to draw: the panel gives way first, so the main view keeps its minimum unless the panel is at its (scaled) floor. */
        fun fit(desired: Double, available: Double, scale: Double): Double {
            val floor = MasonTokens.sizeSidebarWidthMin * sidebarFactor(scale)
            val room = available - MasonTokens.sizeMainWidthMin - MasonTokens.sizeSidebarHandle
            return max(floor, min(desired, room))
        }
        private val WANTING = setOf("needs_attention", "failed", "proposed")
        const val SCALE_MIN = 0.8
        const val SCALE_MAX = 2.4
        const val SCALE_STEP = 0.1
        fun sectionKey(state: String) = "section.$state.expanded"
        /** The identity attention.rs uses for a pause. */
        fun pauseKey(project: String, mode: String) = "paused:$project:$mode"
        const val PAUSE_INDEX = "paused.collapsed.keys"
    }
}

/** The search box and its three checkboxes: name, title, body. */
data class SearchState(
    val text: String = "",
    val inName: Boolean = true,
    val inTitle: Boolean = true,
    val inBody: Boolean = false,
) {
    val isActive get() = text.isNotBlank()

    /** Whether the daemon must send history rows with their bodies: only while a body search runs. */
    val wantsRowBodies get() = inBody && isActive

    fun matches(r: TaskRow): Boolean {
        val q = text.trim().lowercase()
        if (q.isEmpty()) return true
        if (inName && (r.project.lowercase().contains(q) || r.key.lowercase().contains(q))) return true
        if (inTitle && r.title.lowercase().contains(q)) return true
        if (inBody && r.body.lowercase().contains(q)) return true
        return false
    }
}

/** How long the task has been in its state at daemon time [now] (ms): from `state_since_ms`, or the daemon's own `in_state_ms` when it sent none. */
fun TaskRow.inState(now: Long): Long = if (state_since_ms == 0L) in_state_ms else maxOf(0L, now - state_since_ms)

/** masond's announcement that it is restarting on purpose, as the monitor keeps it. */
data class RestartNotice(
    /** `update`, `restart` or `stop`. */
    val reason: String,
    /** The new build's hash for an update; may be empty. */
    val to: String,
    val plannedMs: Long,
    val receivedMs: Long,
) {
    /** When the daemon is due back, by this monitor's clock (the daemon's may differ). */
    val expectedBackMs: Long get() = receivedMs + plannedMs
    /** The margin after the due time: half the planned downtime, at least 15 s. */
    val graceMs: Long get() = maxOf(15_000L, plannedMs / 2)
    val graceEndsMs: Long get() = expectedBackMs + graceMs

    /** "masond restarting (update to 1a2b3c4)". */
    val what: String
        get() = if (reason != "update") "masond restarting"
        else if (to.isEmpty()) "masond restarting (update)" else "masond restarting (update to ${to.take(7)})"

    /** "did not come back after the update" (or "the restart"). */
    val afterWhat: String get() = "did not come back after the ${if (reason == "update") "update" else "restart"}"
}
