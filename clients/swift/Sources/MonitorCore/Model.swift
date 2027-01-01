// SPDX-License-Identifier: GPL-3.0-or-later

import Foundation
import Observation
import MasonProtocol
import SwiftProtobuf
import MasonTokens

public typealias HeaderView = Mason_V1_HeaderView
public typealias SidebarView = Mason_V1_SidebarView
public typealias SidebarSection = Mason_V1_SidebarSection
public typealias HomeView = Mason_V1_HomeView
public typealias HostView = Mason_V1_HostView
public typealias HostRun = Mason_V1_HostRun
public typealias TaskDetailView = Mason_V1_TaskDetailView
public typealias LandingView = Mason_V1_LandingView
public typealias LandedView = Mason_V1_LandedView
public typealias ReleasesView = Mason_V1_ReleasesView
public typealias UsageView = Mason_V1_UsageView
public typealias EditorView = Mason_V1_EditorView
public typealias StateCount = Mason_V1_StateCount
public typealias CiLink = Mason_V1_CiLink

/// What the monitor knows and what the user has done to it. The client draws
/// this and sends commands; it never re-derives pipeline rules: counts,
/// sorting, allowed actions and waiting text all arrive from the daemon.
/// State that changes on nearly every message. Views that show it observe this object; the rest
/// of the model, and every sidebar row, do not. `clockOffsetMs` is not published: the progress
/// lines read it on their shared one-second tick.
@MainActor
@Observable
public final class LiveState {
    public var lastSeq: UInt64 = 0
    public var liveLog: [String] = []
    @ObservationIgnored public var clockOffsetMs: Int64 = 0
    public init() {}

    /// The daemon's time now, ms since the epoch, by this device's clock and the offset.
    public func daemonNow(_ local: Date = Date()) -> UInt64 {
        let ms = Int64(local.timeIntervalSince1970 * 1000) + clockOffsetMs
        return ms > 0 ? UInt64(ms) : 0
    }
}

@MainActor
@Observable
public final class MonitorModel {
    // From the daemon.
    public var header: HeaderView? { didSet { prunePauseCollapse(); pruneDismissed() } }
    public var sidebar: SidebarView? {
        didSet {
            sidebarRevision &+= 1
            updateLinkSidebar(sidebar)
            searchIndex = nil
            resting.rebuild(from: sidebar)
        }
    }
    /// Bumped on every new sidebar, so derived layouts know when to be rebuilt.
    @ObservationIgnored var sidebarRevision: UInt64 = 0
    /// Every link reader observes this snapshot, including on cache hits. Replace it only
    /// when membership or the ordered CI links change. Check equality even on a hash match.
    private struct LinkRevision {
        var knownTaskIds: Set<UInt64> = []
        var idsHash = Set<UInt64>().hashValue
        var ciLinks: [CiLink] = []
    }
    private var linkRevision = LinkRevision()
    @ObservationIgnored private var sidebarIds: Set<UInt64> = []
    @ObservationIgnored private var linkCache: [String: (segments: [LinkSegment], used: UInt64)] = [:]
    @ObservationIgnored private var linkUse: UInt64 = 0
    var linkCacheCount: Int { linkCache.count }
    /// How many times `linkify` actually ran `Linkify.segments` (for tests and the exit test).
    @ObservationIgnored public private(set) var linkifyPasses = 0
    /// How many task-id lookups `linkify` made.
    @ObservationIgnored public private(set) var isKnownTaskCalls = 0
    @ObservationIgnored var sidebarEntriesCache: (key: SidebarEntriesKey, entries: [SidebarEntry])?
    public var home: HomeView?
    /// The files attached to tasks, their uploads and failures.
    public let attachments = AttachmentStore()
    /// The CPU shares, observed apart from the whole model: the CPU section watches only this.
    public let cpu = CpuModel()
    /// The disk history, observed apart from the whole model like `cpu`.
    public let disk: DiskModel
    public var taskDetail: TaskDetailView? { didSet { updateLinkRevision() } }
    public var landing: LandingView?
    /// The project to reveal on the next visit from the Home preview.
    public var landingFocus: String?
    public var landed: LandedView?
    /// The Project view's cards, one per registered project (decision 2889); sent only while that page shows.
    public var projectCards: Mason_V1_ProjectsView?
    /// The Timeline page's view (#2621); sent only while that page shows.
    public var timeline: Mason_V1_TimelineView?
    /// The task dependency graph (#2092), laid out by the daemon; sent only while Home or the graph page shows.
    public var taskGraph: TaskGraphView?
    /// Which connection `taskGraph` came over (#3762): it changes with the first graph after a
    /// reconnect, which the graph places without motion.
    public private(set) var taskGraphEpoch: UInt64 = 0
    @ObservationIgnored private(set) var welcomes: UInt64 = 0
    /// Which connection `landing` came over (#3771): it changes with the first landing view after
    /// a reconnect, which the Landing page places without motion.
    public private(set) var landingEpoch: UInt64 = 0
    /// Which connection `home` and `sidebar` came over (#3769): each changes with its first view
    /// after a reconnect, which the card grids place without motion.
    public private(set) var homeEpoch: UInt64 = 0
    public private(set) var sidebarEpoch: UInt64 = 0
    @ObservationIgnored private var heldSidebarEpoch: UInt64 = 0
    /// Counts the changes of the sidebar's list that are placed without motion (#3767): the first
    /// sidebar or release trains after a reconnect or a project change, and what changed while
    /// the window was hidden. Unlike `sidebarEpoch` it does not say which connection.
    public private(set) var sidebarListEpoch: UInt64 = 0
    /// Counts the headers whose banners are placed without motion (#3775): the first one after a
    /// reconnect or a project change, and one that arrived while the window was hidden.
    public private(set) var bannerEpoch: UInt64 = 0
    @ObservationIgnored private var headerWelcome: UInt64 = 0
    /// The next header is the first of its project.
    @ObservationIgnored private var headerIsFresh = false
    @ObservationIgnored private var sidebarListWelcome: UInt64 = 0
    @ObservationIgnored private var releasesWelcome: UInt64 = 0
    /// The release trains of the current project (#1691); the sidebar block and the Releases page read it.
    public var releases: ReleasesView? { didSet { sidebarRevision &+= 1 } }
    /// The release build page's view (#1702), for the build the page shows.
    public var releaseBuild: Mason_V1_ReleaseView?
    /// The diagnosis the page or the Make fixes sheet shows (task 3293), and its transcript lines
    /// merged by id across pushes (a push carries only the newest ones).
    public var diagnosisView: Mason_V1_DiagnosisView?
    public var diagnosisMessages: [ChatMessage] = []
    /// A problem's Fix that was sent and whose row the daemon has not yet shown as diagnosing,
    /// by `project/key`, with when it was pressed.
    public var problemsStarting: [String: Date] = [:]
    /// The Make fixes sheet, when open.
    public var problemSheet: ProblemSheet?
    /// Why the last Fix or answer was refused, or what an answer did.
    public var problemNotice: String?
    public var diagnosisChatError: String?
    /// The Downloads page's view (D6), for the bucket width and the other-releases switch below.
    public var downloads: Mason_V1_Downloads?
    /// The bucket width the Downloads page asks for: `day`, `week` or `month`.
    public private(set) var downloadsBy = "day"
    /// Whether the Downloads page also lists the releases that are no train's or version's.
    public private(set) var downloadsOther = false
    /// Superseded drafts the daemon listed and the owner has not yet confirmed deleting; nil: no list asked.
    public var releaseCleanupList: [String]?
    /// What the last cleanup said.
    public var releaseCleanupResult: String?
    /// The daemon's answer to the last retry of a release build, by build id.
    public var releaseRetryReplies: [UInt64: String] = [:]
    public var usage: UsageView? {
        didSet {
            // Task 2180: kept apart so rows redraw on a change of count, not on every usage update.
            let n = usage?.providers.count ?? 0
            if accountCount != n { accountCount = n }
        }
    }
    /// How many LLM accounts the daemon knows; task rows name their account only when it is 2 or more.
    public private(set) var accountCount = 0
    public var editor: EditorView?
    public var health: HealthSnapshot?
    public var introspection: IntrospectionSnapshot?
    /// The Settings page (s430): the picked project's settings, the global notification routes,
    /// and what the last change or test said.
    public var settings: SettingsSnapshot?
    public var notifySettings: NotifySettings?
    public var settingsNotice: String?
    /// Counts the answers to settings saves, so a control showing a pending number can drop it when its save is refused.
    public var settingsAnswers = 0
    /// The test groups being edited, for `testGroupsProject`; nil while nothing is changed.
    public var testGroupsDraft: TestGroupsDraft?
    public var testGroupsProject = ""
    /// The daemon's refusal of the last save.
    public var testGroupsError: String?
    /// What a save means, while it waits for the owner's yes.
    public var testGroupsAsk: String?
    public var testGroupsSaving = false
    /// The release settings sheet (the gear on a configured project, #1703) is showing.
    public var releaseSettingsOpen = false
    /// The preview of the trigger change the sheet asked for (a unified diff), and the daemon's
    /// answer to a confirmed one; nil until there is one.
    public var releaseTriggerDiff: String?
    public var releaseTriggerNotice: String?
    /// A tab the Pipeline editor opens on when it next shows ("Release" from the sheet's link).
    public var editorTabRequest: String?
    /// An extension notice's button is running its action (s1789), and what it answered.
    public var noticeWorking = false
    public var noticeResult: String?
    public var remoteSettings: RemoteSettings?
    public var reviewSettings: ReviewSettings?
    /// Running work on other Macs: this Mac's own switch (a node), and the nodes (a coordinator).
    public var nodeSelf: NodeSelf?
    public var nodes: NodesSnapshot?
    /// What the daemon said to the last change of each node's job limit, by node name.
    public var nodeNotices: [String: String] = [:]
    /// The Devices section (s433): LAN state, paired devices, the code on show, and what the last action said.
    public var lanStatus: LanStatus?
    public var devices: DeviceList?
    public var pairOffer: PairOffer?
    /// Set when this monitor's Allow on a pairing request succeeded: the role the "Pair a device"
    /// sheet opens with, over the code this monitor then issues. Nil when no such sheet is open.
    public var pairSheetRole: String?
    public var devicesNotice: String?
    /// The high-frequency state (last sequence number, live log, clock offset) lives in its own
    /// object, so a change to it redraws only the views that show it, never the sidebar rows.
    public let live = LiveState()
    /// Live progress cells by task id, apart from `sidebar` and `taskDetail` (task #517).
    public let progress = ProgressStore()
    /// A task's cells as shown now: live ones if a progress message set them, else its last view's.
    public func progressCells(task id: UInt64) -> [ProgressCell] {
        if let c = progress.cells(id) { return c }
        return restingCells(task: id)
    }
    /// A task's cells as its last sidebar view drew them, without reading the live entry (so a
    /// view that calls this is not redrawn by a progress message).
    public func restingCells(task id: UInt64) -> [ProgressCell] {
        resting.entry(id).cells
    }
    /// The resting cells of one task as an observable of its own: a card that reads it is redrawn
    /// only when this task's cells change, not on every sidebar push.
    public func restingEntry(task id: UInt64) -> RestingCells { resting.entry(id) }
    /// How many times the by-task dictionary was rebuilt (once per sidebar assignment).
    public var restingRebuilds: Int { resting.rebuilds }
    let resting = RestingStore()
    public var lastSeq: UInt64 {
        get { live.lastSeq }
        set { live.lastSeq = newValue }
    }
    /// The highest seq a view or snapshot has carried. Events arrive before the views of the same
    /// seq, so `lastSeq` alone does not say the screen has caught up.
    @ObservationIgnored public private(set) var lastViewSeq: UInt64 = 0
    /// The daemon's clock minus this device's, ms, as of the last message that carried the daemon's
    /// time (the welcome, each StepProgress): "updated 4 s ago" counts on the local clock, corrected by this.
    public private(set) var clockOffsetMs: Int64 {
        get { live.clockOffsetMs }
        set { live.clockOffsetMs = newValue }
    }
    /// The open task's live log: its last 40 lines, followed from the stream.
    public private(set) var liveLog: [String] {
        get { live.liveLog }
        set { live.liveLog = newValue }
    }
    public var connected = false
    /// The Add Project wizard while it is open (desktop only; see `canAddProject`).
    public var addProject: AddProjectWizard?
    /// The New Project wizard while its session is open (desktop only; #2118).
    public var newProject: NewProjectState?
    /// The Providers screen's + dialog while it is open, and the daemon's spend policy.
    public var addProvider: AddProviderForm?
    public var providerPolicy = ""
    /// The LLM routing mode (`GET /llm/routing`), empty until the daemon has said (or if it is older).
    public var providerRouting = ""
    public var providerNotice: String?
    /// The live figures of the local model accounts (`GET /providers/live`, task 4744).
    @ObservationIgnored public let providerLive = ProviderLiveStore()
    /// How often the live view is asked for while the Providers page is on screen.
    @ObservationIgnored public var providerLiveInterval: Duration = .seconds(5)
    /// How many Providers pages are following the live view now.
    @ObservationIgnored public private(set) var providerLiveFollowers = 0
    /// The Provider settings dialog (task #3314): open or not, the account tab, each account's
    /// mapping view (`GET /providers/<name>/models`) and the note of the last model choice.
    public var providerSettingsOpen = false
    public var providerSettingsAccount = ""
    public var providerModels: [String: Mason_V1_ProviderModelsView] = [:]
    public var providerModelNote: String?
    /// The daemon's refusal of a click on "Move to another provider", by task: shown on that
    /// task's row until the next sidebar poll replaces it.
    public var moveRefusals: [UInt64: String] = [:]
    /// Projects with a standing approval of protected-file changes (#2497).
    public var standingApprovals: [StandingApproval] = []
    /// Always allow pressed, not yet confirmed.
    public var standingAsk: StandingAsk?
    public var standingNotice: String?
    @ObservationIgnored var lastStandingRefresh = Date.distantPast
    /// The connection is down and being retried: the daemon is restarting or has
    /// not answered. Shown as "reconnecting", never as a hard error.
    public var reconnecting = false
    /// The HTTP status the daemon refused this monitor with (401/403/426); nil when it was not refused.
    public private(set) var refusedStatus: Int?
    /// What the remote link is doing ("Looking for MASON on studio…", "Reached through studio.local"),
    /// or nil for the loopback connection. The start and banner views say it when set.
    public var linkStatus: String?
    /// Endpoints tried since the link was last good (counted by the remote session, cleared by the welcome).
    public var linkAttempt = 0
    /// Set by the remote session: tries the link again (the Retry button on the start view).
    public var retryLink: (() -> Void)?
    /// Whether the daemon took this connection's identity for the owner's (its welcome says).
    /// Only then are the answer, approve and reject buttons drawn: anyone else sees the card.
    public var isOwner = false
    public var canAct: Bool { isOwner && readOnlyReason == nil }
    /// Files go over the local daemon's HTTP listener, so only a monitor on its machine sends them.
    public var canAttach: Bool { canAct && !daemonIsRemote && attachments.transport != nil }

    // About versions (Part 15).
    /// The protocol this monitor speaks.
    public static let protocolVersion: UInt32 = 2
    /// This monitor's own build: a commit, or "dev" for a build nobody versioned.
    /// The commit comes from the environment, else from `BuildStamp`, which every build made by
    /// the daemon or `make` stamps; a build nobody stamped stays "dev" and does not nag.
    @ObservationIgnored public var ownVersion: String = ProcessInfo.processInfo.environment["MASON_MONITOR_VERSION"]
        ?? (BuildStamp.commit.isEmpty ? "dev" : BuildStamp.commit)
    /// Where this monitor's executable is, so the daemon can rebuild a bare binary in place.
    @ObservationIgnored public var ownPath: String = ""
    /// The daemon's build, from its welcome.
    public var daemonVersion = ""
    /// Set when the daemon needs a newer protocol than this monitor speaks: nothing
    /// can be sent, and this says why.
    public var readOnlyReason: String?
    /// What this monitor's update is doing, while the user has asked for one.
    public var updating: String?
    /// Why the last update of this monitor did not happen.
    public var updateError: String?
    /// Puts the finished build (a path on this machine) in place, launches it and quits.
    /// Only the desktop app sets this; a phone has no way to replace itself.
    @ObservationIgnored public var onInstall: ((String) -> Void)?
    /// Says what a restart would interrupt, across every window (the app sets it on the primary
    /// window's model); nil when nothing is in progress.
    @ObservationIgnored public var restartWouldInterrupt: (() -> String?)?
    /// The new monitor is built and waiting for the owner's say-so, because a restart would
    /// interrupt something. `path` is what `onInstall` gets; `what` is what would be lost.
    public struct PendingRestart: Equatable, Sendable {
        public var path: String
        public var what: String
        /// The question is showing (Later hides it; the top bar keeps "Restart to update").
        public var asking: Bool
    }
    public private(set) var pendingRestart: PendingRestart?
    /// The App Store build never updates itself (the store does) and copies the Open session line.
    @ObservationIgnored public var flavour: Flavour = .direct
    /// The daemon said this monitor's build is on its way.
    @ObservationIgnored private var monitorAsked = false
    /// The connection is to a daemon on this machine, so a path it gives is one we can open.
    public private(set) var localDaemon = true
    public static let monitorKind = "swift"

    var updateInfo: Mason_V1_UpdateInfo? { header?.hasUpdate == true ? header?.update : nil }
    var monitorBuild: Mason_V1_MonitorBuild? { updateInfo?.monitors.first { $0.kind == Self.monitorKind } }

    /// Has this monitor's own source changed on the update channel? Never for a build
    /// nobody stamped, so development builds do not nag.
    public var updateAvailable: Bool {
        guard canAct, localDaemon, flavour.installAllowed, onInstall != nil, ownVersion != "dev", let b = monitorBuild else { return false }
        return !b.latest.isEmpty && b.latest != ownVersion
    }
    /// The commit a monitor update would go to.
    public var latestMonitor: String { monitorBuild?.latest ?? "" }

    /// How many commits behind develop the daemon says it is (parsed from the daemon's own
    /// sentence, "masond is 3 commits behind develop"); nil when it does not say.
    public var daemonCommitsBehind: Int? {
        let t = daemonUpdateText
        guard let r = t.range(of: #"(\d+) commits? behind"#, options: .regularExpression) else { return nil }
        return Int(t[r].prefix { $0.isNumber })
    }
    private static func shortCommit(_ v: String) -> String { String(v.prefix(8)) }
    /// Home's version line: the running masond's short commit (or "unversioned build"), how far
    /// behind develop it is, and this monitor's own commit. Empty before a welcome.
    public var versionLine: String {
        if daemonVersion.isEmpty { return "" }
        var d = daemonVersion == "dev" ? "masond (unversioned build)" : "masond \(Self.shortCommit(daemonVersion))"
        if let n = daemonCommitsBehind { d += " (\(n) commit\(n == 1 ? "" : "s") behind develop)" }
        let o = ownVersion == "dev" ? "monitor (unversioned build)" : "monitor \(Self.shortCommit(ownVersion))"
        return "\(d) · \(o)"
    }
    /// The full hashes, for the tooltip.
    public var versionTip: String {
        if daemonVersion.isEmpty { return "" }
        return "masond \(daemonVersion)\nmonitor \(ownVersion)"
    }

    /// What to say about the daemon's own version; empty when there is nothing to say.
    public var daemonUpdateText: String { updateInfo?.daemonText ?? "" }
    /// Whether the pending masond update matters: "none", "wait", "soon", "now", or "" (masond is not behind).
    public var daemonAdvice: String { updateInfo?.advice ?? "" }
    /// The badge's words for the advice; empty when there is none.
    public var daemonAdviceBadge: String { Self.adviceBadge(daemonAdvice) }
    /// The line beside the badge, including whether there is a regular update cycle.
    public var daemonAdviceHeadline: String { updateInfo?.adviceHeadline ?? "" }
    /// The text of the (i) popover, exactly as the daemon sent it.
    public var daemonAdviceWhy: String { updateInfo?.adviceWhy ?? "" }
    /// When the regular update cycle next runs; empty when none is configured.
    public var daemonNextCycle: String { updateInfo?.nextCycle ?? "" }
    public static func adviceBadge(_ advice: String) -> String {
        switch advice {
        case "none": return "Not needed"
        case "wait": return "Can wait for quiet"
        case "soon": return "Update soon"
        case "now": return "Update now"
        default: return ""
        }
    }
    public var canUpdateDaemon: Bool { canAct && updateInfo?.daemonCanUpdate == true }

    /// On the `release` channel (a packaged install) there is no source to build from: the
    /// button opens the download page instead.
    public var downloadURL: String { updateInfo?.downloadURL ?? "" }
    @ObservationIgnored public var onOpenURL: ((URL) -> Void)?
    public func openDownloadPage() {
        if let u = URL(string: downloadURL), ["https", "http"].contains(u.scheme) { onOpenURL?(u) }
    }

    /// The button's label, as the daemon words it ("Update masond", or "Update now" while a
    /// finished update waits for landing batches).
    public var daemonUpdateButton: String {
        let b = updateInfo?.daemonButton ?? ""
        return b.isEmpty ? "Update masond" : b
    }
    /// What to ask before the button acts; empty when it acts at once.
    public var daemonUpdateConfirm: String { updateInfo?.daemonConfirm ?? "" }
    /// The confirmation dialog is open.
    public var confirmingDaemonUpdate = false
    /// The key of the notification row whose "?" dialog is open (#951).
    public var notificationDetailKey: String?
    /// The Land now the owner pressed and has not yet confirmed (the landing queue's one-line confirm).
    public var landNowAsk: LandNowTarget?
    /// The Express dialog (#2820); nil when closed.
    public var expressAsk: ExpressDialog?
    /// The Testing pause dialog (#2815); nil when closed. Its options come from `TESTING_PAUSE_OPTIONS`.
    public var testingPauseAsk: TestingPauseDialog?
    public var testingPauseOptions: Mason_V1_TestingPauseOptionsView?
    /// The project whose End the testing pause the owner pressed and has not confirmed.
    public var endTestingPauseAsk: String?
    /// The Resume testing dialog; nil when closed.
    public var resumeTestingAsk: ResumeTestingDialog?
    /// The Close window the owner pressed and has not yet confirmed.
    public var closeWindowAsk: CloseWindowAsk?
    /// The Release now dialog and the release-plan picker (#1701); nil when closed.
    public var releaseDialog: ReleaseDialogState?
    public var releasePlan: ReleasePlanState?
    /// The batch view, batch history and debt page (#1571).
    public var landingPages = LandingPagesState()
    /// The placement change the owner chose and has not yet confirmed (#834).
    public var placementAsk: PlacementAsk?
    /// The restart the owner pressed and has not yet confirmed.
    public var restartAsk: RestartAsk?

    /// The button was pressed: ask first if the daemon says to, else act.
    public func pressUpdateDaemon() {
        if daemonUpdateConfirm.isEmpty { updateDaemon() } else { confirmingDaemonUpdate = true }
    }

    /// "Keep waiting".
    public func cancelDaemonUpdate() { confirmingDaemonUpdate = false }

    /// "Update now" in the dialog.
    public func confirmDaemonUpdate() {
        confirmingDaemonUpdate = false
        updateDaemon()
    }

    /// The owner's button: the daemon builds its newest version, proves it and takes over; while
    /// an update waits for landing batches it takes over now. A refusal lands in `updateError`.
    public func updateDaemon() {
        updateError = nil
        var c = Mason_V1_Command()
        c.id = "update-daemon"
        let now = daemonUpdateButton == "Update now"
        c.raw = .with { $0.method = "POST"; $0.path = now ? "/update/now" : "/update"; $0.json = "{}" }
        send(c)
    }

    /// The owner's button: the daemon builds the newest monitor; `noteMonitorBuild` takes it from there.
    public func updateMonitor() {
        updateError = nil
        updating = "Building the new monitor…"
        var c = Mason_V1_Command()
        c.id = "update-monitor"
        let body: [String: String] = ["kind": Self.monitorKind, "own_path": ownPath, "own_version": ownVersion]
        let json = (try? JSONSerialization.data(withJSONObject: body, options: [.sortedKeys])).flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
        c.raw = .with { $0.method = "POST"; $0.path = "/update/monitor"; $0.json = json }
        send(c)
    }

    /// What a restart of this window alone would interrupt, in words; nil when nothing is.
    public var localInterruption: String? {
        var parts: [String] = []
        if let np = newProject, np.created == nil { parts.append("a New Project in progress") }
        if addProject != nil { parts.append("the Add Project wizard") }
        if !chatComposer.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !chatComposer.queued.isEmpty
            || !chatOutbox.held.isEmpty { parts.append("an unsent chat message") }
        if let i = instructions, !i.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { parts.append("an unsent answer in the Instructions dialog") }
        if parts.isEmpty { return nil }
        return parts.joined(separator: ", ")
    }

    /// The question's text while a ready build is held.
    public var restartPromptText: String? {
        pendingRestart.map { "The new monitor is ready. Restart now? Restarting will interrupt \($0.what)." }
    }

    /// Restart Now: put the held build in place.
    public func restartNow() {
        guard let p = pendingRestart else { return }
        pendingRestart = nil
        updating = "Starting the new monitor…"
        onInstall?(p.path)
    }

    /// Later: keep the build; the top bar offers "Restart to update".
    public func restartLater() {
        pendingRestart?.asking = false
    }

    /// The top bar's "Restart to update": ask again.
    public func askRestart() {
        pendingRestart?.asking = true
    }

    /// The build can be stopped: it is running and the daemon is the one doing it.
    public var canCancelMonitorUpdate: Bool { monitorAsked && monitorBuild?.phase == "building" }

    /// The owner's Cancel while the new monitor builds; this one keeps running.
    public func cancelMonitorUpdate() {
        var c = Mason_V1_Command()
        c.id = "update-monitor-cancel"
        c.raw = .with { $0.method = "POST"; $0.path = "/update/monitor/cancel"; $0.json = "{\"kind\":\"\(Self.monitorKind)\"}" }
        send(c)
    }

    /// What the build is doing, in words: "Compiling 12 of 48", then the build's last line.
    public static func buildText(_ b: Mason_V1_MonitorBuild) -> String {
        var head: String
        switch b.step {
        case "fetching": head = "Fetching the new source…"
        case "waiting": head = "Waiting for a build slot…"
        case "compiling": head = b.total > 0 ? "Compiling \(b.done) of \(b.total)…" : "Compiling…"
        case "linking": head = "Linking…"
        case "installing": head = "Installing the new monitor…"
        default: return "Building the new monitor…"
        }
        if !b.lastLine.isEmpty, b.step == "compiling" || b.step == "linking" { head += " " + String(b.lastLine.prefix(90)) }
        return head
    }

    /// The update of this monitor stopped; this one keeps running.
    public func monitorUpdateFailed(_ why: String) {
        monitorAsked = false
        updating = nil
        updateError = why
    }

    /// Why the build stopped, with where its log is.
    public static func failureText(_ b: Mason_V1_MonitorBuild?) -> String {
        var t = "The new monitor did not build: \(b?.error ?? "")"
        if let log = b?.log, !log.isEmpty { t += " (log: \(log))" }
        return t
    }

    /// Follow the build the owner asked for, from each new header.
    private func noteMonitorBuild() {
        guard monitorAsked else { return }
        switch monitorBuild?.phase {
        case "building":
            if let b = monitorBuild { updating = Self.buildText(b) }
        case "ready":
            monitorAsked = false
            let path = monitorBuild?.path ?? ""
            if let what = restartWouldInterrupt?() {
                updating = nil
                pendingRestart = PendingRestart(path: path, what: what, asking: true)
            } else {
                updating = "Starting the new monitor…"
                onInstall?(path)
            }
        case "failed":
            monitorUpdateFailed(Self.failureText(monitorBuild))
        default:
            monitorUpdateFailed("The daemon restarted during the build. Press Update to start it again.")
        }
    }

    // The user's.
    public private(set) var history = NavHistory()
    public var search = SearchState() {
        // The daemon leaves history-row bodies out unless a body search needs them.
        didSet { if oldValue.wantsRowBodies != search.wantsRowBodies { subscribe?() } }
    }
    public var textScale: Double { didSet { if !adoptingDefaultScale { prefs.setDouble(textScale, for: Keys.scale) } } }
    private var adoptingDefaultScale = false

    /// The one navigation state of the phone layout: a stack of pages pushed over the sidebar. It
    /// lives here, not in the phone view, so a switch between the phone and pad layouts (a rotation,
    /// a Split View resize) keeps the page: both layouts read and write `page` and this stack.
    public var phoneNav = PhoneNav()
    /// The iPhone's tab bar and each tab's stack (#2313).
    public var phoneTabs = PhoneTabNav()

    /// Sets the scale for this device and width when the user has not stored a choice; it is not
    /// stored itself, so a later width gets its own default. A stored choice is left alone.
    public func adoptDefaultTextScale(_ scale: Double) {
        guard prefs.double(Keys.scale) == nil, textScale != scale else { return }
        adoptingDefaultScale = true
        textScale = scale
        adoptingDefaultScale = false
    }
    /// The panel's width before text-zoom scaling; always inside the token limits.
    public private(set) var sidebarWidth: Double
    /// The left panel is hidden (View > Hide Sidebar); the stored width is kept.
    public private(set) var sidebarHidden: Bool
    public var muted: Bool {
        didSet {
            prefs.setBool(muted, for: Keys.mute)
            // Muting silences sound and speech at once. Banners and the attention count are
            // drawn from the views, not from here, so they stay.
            muteBox.value = muted
            if muted { announcer.silence() }
        }
    }
    /// The queue of sounds and sentences (Part 19). The app swaps in a sink that plays them.
    public let announcer: Announcer
    /// The connection has been down long enough to call the daemon down: a banner, muted or not.
    public private(set) var daemonDown = false
    /// masond said it is restarting on purpose (task 2987); nil otherwise.
    public private(set) var restarting: RestartNotice?
    /// The monitor's clock as of the last `pulse`, which the restart countdown reads.
    public private(set) var clock = Date()
    /// The clock the loading states are measured by (task #4213).
    @ObservationIgnored public var now: () -> Date
    /// When each subscribed view that is not held was first asked for.
    var awaitedSince: [AwaitedView: Date] = [:]
    /// This monitor's name when it asks to speak; one per launch.
    public let clientId = UUID().uuidString
    /// The selected project filter ("" is all projects). Everything the daemon computes for a
    /// project is stamped with it; a change clears what was computed for the old one, and
    /// `apply` drops any view stamped for another. A change also asks the daemon for the new
    /// project's views here, so no screen has to remember to.
    public var project = "" {
        didSet {
            attentionSeen = nil
            guard oldValue != project else { return }
            clearProjectScoped()
            subscribe?()
        }
    }

    /// Forget every number computed for the previous selection, so it never shows under the new
    /// name. The header keeps its project list and banners (the picker needs them); its counts and
    /// intake lists go.
    func clearProjectScoped() {
        if var h = header {
            h.counts = []
            h.attention = 0
            h.status = ""
            h.candidates = []
            h.pendingIssues = []
            h.project = project
            header = h
        }
        progress.resetAll()
        sidebar = nil
        heldSidebar = nil
        heldHeader = nil
        headerIsFresh = true
        home = nil
        landing = nil
        landed = nil
        timeline = nil
        releases = nil
        downloads = nil
        downloadsBy = "day"
        downloadsOther = false
        taskGraph = nil
        awaitedSince = [:]
        noteAwaited()
    }
    /// Called (on the main actor) when something new needs the owner and the monitor is not
    /// muted: a task asked a question, waits for approval, was proposed, or failed. The app
    /// plays its sound here; the model only decides when.
    @ObservationIgnored public var onAttention: (() -> Void)?
    /// The tasks that needed the owner at the last update; nil until the first one, so what
    /// was already waiting when the monitor opened (or the project changed) is silent.
    @ObservationIgnored private var attentionSeen: Set<UInt64>?
    /// Sections the user opened or closed, remembered per device.
    private var overrides: [String: Bool] = [:]
    /// Where the sidebar should scroll to (a tile was clicked).
    public var scrollTarget: String?
    /// The click that set `scrollTarget` also opened a section, so its rows are still to be laid out.
    @ObservationIgnored public private(set) var scrollTargetUnfolds = false
    public var lastResult: String?
    /// What the last Skip testing click did ("Skipped testing for 4 tasks", "Nothing to skip: ..."),
    /// kept apart from `lastResult` so the daemon's next ok result does not wipe it.
    public var skipNotice: String?
    /// The tasks the last Skip testing for all click sent a skip for (task #1971).
    public internal(set) var skipBatch: [UInt64] = []
    var skipBatchOpen = false
    /// What the last Land now for all click did ("Land now sent for 3 tasks (1 batch)"), apart from `lastResult`.
    public var landNotice: String?
    /// Commands sent and not yet settled, by id (task #522).
    public internal(set) var pending: [String: PendingCommand] = [:]
    /// The daemon's refusal of the last command about a task, by task id (0: not about a task).
    public internal(set) var actionErrors: [UInt64: String] = [:]
    /// The refusal of the last command about a named target, by "kind:name" (task #2580).
    public internal(set) var namedErrors: [String: String] = [:]
    @ObservationIgnored var nextActionId = 0
    /// A long command opened from a Compilation row; nil: the dialog is closed.
    public var commandDialog: CommandDialog?
    /// Open session found the step running: the task to ask about. Answer with `answerSessionPrompt`.
    public var sessionPrompt: UInt64?
    /// What Open session did or could not do, in words, until the next click.
    public var sessionNotice: String?
    /// Starts a terminal running this argument vector; false when it could not. The app sets it.
    @ObservationIgnored public var launcher: (([String]) -> Bool)?
    /// Puts text on the pasteboard. The app sets it.
    @ObservationIgnored public var copier: ((String) -> Void)?
    /// The CLI by its full path.
    @ObservationIgnored public var cliPath = OpenSession.defaultCLI()
    /// Settings, Agent sessions: kept in this monitor's preferences and applied at once.
    public var sessionTarget: SessionTarget = .nativeApp {
        didSet {
            guard sessionTarget != oldValue, sessionTarget != Self.storedSessionTarget(prefs) else { return }
            prefs.setString(sessionTarget.rawValue, for: Keys.sessionTarget)
            sessionTargetChanged?()
        }
    }
    /// The window registry tells the other windows' models.
    @ObservationIgnored var sessionTargetChanged: (() -> Void)?
    /// The one line about the last session asked for, shown where the button was pressed.
    public var handoffNotice: HandoffNotice?
    /// Sessions asked for and not answered yet.
    @ObservationIgnored var handingOff: [HandoffRequest] = []
    /// Tasks whose Chat was confirmed beside a running step.
    @ObservationIgnored var confirmedChats: Set<UInt64> = []
    /// Runs the CLI off the main thread and answers on it. The Mac app sets it.
    @ObservationIgnored public var appLauncher: (([String], @escaping @MainActor (CLIResult) -> Void) -> Void)?
    /// The App Store build opens a link itself; false when no app takes it.
    @ObservationIgnored public var linkOpener: ((URL) -> Bool)?
    /// Terminal for a missing app; calls `failed` later when Terminal refuses.
    @ObservationIgnored public var terminalFallback: (([String], _ failed: @escaping @MainActor () -> Void) -> Bool)?
    /// The daemon is reached over the network, not on this Mac.
    @ObservationIgnored public var daemonIsRemote = false
    @ObservationIgnored public var localHostName: () -> String = { MonitorModel.hostName() }
    /// What `mason proposal publish --preview` would send, in the daemon's words, once asked for.
    public var publishPreview: PublishPreview?
    /// The SSH key sheet after a refused push: the project it is for, the keys offered, and what
    /// choosing one said. nil project: the sheet is closed.
    public var sshKeyProject: String?
    public var sshKeys: SSHKeyList?
    public var sshKeyResult: String?
    public var sshKeyBusy = false
    /// The owner session whose dialog is open, and what the daemon last said of it (s364, s432).
    public var ownerSessionDialog: UInt64?
    public var ownerSession: OwnerSessionTranscript?
    public var ownerSessionError: String?
    /// The project whose "set up releases?" confirmation is showing (#1692); nil: none is.
    public var releaseSetupAsk: String?
    /// The daemon's answer to the last request on the Tonight card (task 4299).
    public var releaseNightAnswer: String?
    /// The "set up CI?" confirmation that is showing (task 4598); nil: none is.
    public var ciSetupAsk: CiSetupAsk?
    /// The chat's composer (s1661), the picker's choices, the ended sessions and the task whose
    /// Chat button found its step running (it needs the owner's confirm).
    public var chatComposer = ChatComposer()
    @ObservationIgnored var chatOutbox = ChatOutbox()
    public var chatChoices: ChatChoices?
    public var sessionHistory: [SessionHistoryEntry]?
    public var sessionHistoryOpen = false
    public var chatStepRunning: UInt64?
    public var chatOpenError: String?
    /// The daemon's refusal of a Done tick, by "task:item" (#2251).
    public var ownerActionErrors: [String: String] = [:]
    /// The wand's Review tab (#2082): nil while the popup is closed.
    public var reviewPopup: ReviewPopup?
    /// The step selected in the pipeline editor (for its inspector).
    public private(set) var editorStep = ""
    /// Called with every command result (the tools read them; the app shows errors).
    @ObservationIgnored public var onResult: ((Mason_V1_CommandResult) -> Void)?

    let prefs: Preferences
    @ObservationIgnored public var sender: ((Mason_V1_Command) -> Void)?
    @ObservationIgnored public var subscribe: (() -> Void)?

    public enum Keys {
        static let scale = "textScale"
        static let mute = "muted"
        static let sessionTarget = "agentSessionsTarget"
        static let sidebarWidth = "sidebarWidth"
        static let sidebarHidden = "sidebarHidden"
        /// What one window keeps for itself (see WindowPreferences); everything else is shared.
        public static func isPerWindow(_ key: String) -> Bool {
            key == sidebarWidth || key == sidebarHidden || key.hasPrefix(LandingCards.widthKeyPrefix)
        }
        static func section(_ s: String) -> String { "section.\(s).expanded" }
        static func pause(project: String, mode: String) -> String { "paused:\(project):\(mode)" }
        static let pauseIndex = "paused.collapsed.keys"
    }

    public static let scaleRange: ClosedRange<Double> = 0.8...2.4
    public static let scaleStep = 0.1

    public init(preferences: Preferences = MemoryPreferences(), defaultTextScale: Double = 1.0,
                now: @escaping () -> Date = { Date() }) {
        self.now = now
        prefs = preferences
        disk = DiskModel(preferences: preferences)
        textScale = preferences.double(Keys.scale) ?? defaultTextScale
        muted = preferences.bool(Keys.mute) ?? false
        sessionTarget = Self.storedSessionTarget(preferences)
        sidebarWidth = Self.clampSidebar(preferences.double(Keys.sidebarWidth) ?? Double(MasonTokens.sizeSidebarWidth))
        sidebarHidden = preferences.bool(Keys.sidebarHidden) ?? false
        let box = MuteBox()
        announcer = Announcer(sink: SilentSink(), isMuted: { box.value }, preferences: preferences)
        muteBox = box
        box.value = muted
        announcer.onSpokenChange = { [weak self] in self?.announcerSettingsChanged() }
        noteAwaited()
    }

    /// Lets the announcer read `muted` without holding the model.
    private let muteBox: MuteBox

    /// Called about once a second by the app: the lost-connection clock, and every few seconds
    /// a claim to speak, whose answer carries what the daemon wants said.
    public func pulse(now: Date = Date()) {
        muteBox.value = muted
        if clock != now { clock = now }
        announcer.check(now: now)
        expireUnanswered(now: now)
        if daemonDown != announcer.daemonDown { daemonDown = announcer.daemonDown }
        if connected, claimsToSpeak, now.timeIntervalSince(lastClaim) >= Self.claimEvery {
            lastClaim = now
            raw("POST", "/announce/claim", json: announcer.claimBody(client: clientId))
        }
        if connected, now.timeIntervalSince(lastStandingRefresh) >= 15 {
            lastStandingRefresh = now
            refreshStandingApprovals()
        }
    }
    /// False for a secondary window (task 3058): only the primary asks to speak, so the daemon
    /// never picks a silent window as the speaker.
    @ObservationIgnored public var claimsToSpeak = true
    @ObservationIgnored private var lastClaim = Date.distantPast
    static let claimEvery: TimeInterval = 3

    // MARK: navigation

    public var page: Page { history.current }
    /// Bumped by ⌘F; the sidebar search box takes focus when it changes.
    public var searchFocusTick = 0 { didSet { if searchFocusTick != oldValue { showSidebar() } } }
    public var canGoBack: Bool { history.canGoBack }
    public var canGoForward: Bool { history.canGoForward }

    private func updateLinkSidebar(_ view: SidebarView?) {
        var ids = Set<UInt64>()
        for section in view?.sections ?? [] { for row in section.rows { ids.insert(row.id) } }
        guard ids != sidebarIds else { return }
        sidebarIds = ids
        updateLinkRevision()
    }

    private func updateLinkRevision() {
        var ids = sidebarIds
        if let d = taskDetail, d.hasRow {
            let r = d.row
            ids.insert(r.id)
            ids.formUnion(r.blockers)
            ids.formUnion(r.blocks)
            for debt in d.debts { ids.insert(debt.task) }
            if d.hasProposal { ids.insert(d.proposal.filedBy) }
        }
        let links = taskDetail?.ciLinks ?? []
        let hash = ids.hashValue
        guard hash != linkRevision.idsHash || ids != linkRevision.knownTaskIds
            || links != linkRevision.ciLinks else { return }
        linkRevision = LinkRevision(knownTaskIds: ids, idsHash: hash, ciLinks: links)
        // Observation callbacks can synchronously read the old snapshot during willSet.
        // Clear after assignment so those reads cannot repopulate a stale cache.
        linkCache.removeAll(keepingCapacity: true)
    }

    public func isKnownTask(_ n: UInt64) -> Bool {
        isKnownTaskCalls += 1
        return linkRevision.knownTaskIds.contains(n)
    }

    /// Keep up to 512 recently used texts for the current task IDs and CI links.
    public func linkify(_ text: String) -> [LinkSegment] {
        let links = linkRevision.ciLinks
        guard !text.isEmpty else { return [] }
        linkUse &+= 1
        if let hit = linkCache[text] {
            linkCache[text]?.used = linkUse
            return hit.segments
        }
        guard text.contains("#") || text.contains("http") || text.contains("HTTP")
            || links.contains(where: { !$0.label.isEmpty && Linkify.isWebURL($0.url) && text.contains($0.label) })
        else { return [.text(text)] }

        linkifyPasses += 1
        let made = Linkify.segments(text, isKnownTask: { self.isKnownTask($0) }, ciLinks: links)
        if linkCache.count >= 512, let oldest = linkCache.min(by: { $0.value.used < $1.value.used }) {
            linkCache.removeValue(forKey: oldest.key)
        }
        linkCache[text] = (made, linkUse)
        return made
    }

    /// Where the shown page is scrolled now. Not published: it changes every frame of a scroll,
    /// and is saved into the history only when the page is left.
    @ObservationIgnored public private(set) var liveScroll: Double = 0
    public func reportScroll(_ y: Double) { liveScroll = max(0, y) }

    /// A new window opens where `other` is (its page and project filter) and goes its own way from there.
    public func adoptPlace(of other: MonitorModel) {
        if project != other.project { project = other.project }
        if other.page != .home { go(other.page) }
    }

    private func navigate(_ f: (inout NavHistory, Double) -> Void) {
        let before = history.visit
        f(&history, liveScroll)
        if history.visit != before {
            liveScroll = history.restore
            if page != .landing { landingFocus = nil }
        }
        noteAwaited()
        subscribe?()
    }

    public func go(_ p: Page) { navigate { $0.go(p, scroll: $1) } }
    public func openLanding(project: String) {
        landingFocus = project
        go(.landing)
    }
    public func goBack() { navigate { $0.goBack(scroll: $1) } }
    public func goForward() { navigate { $0.goForward(scroll: $1) } }
    public func goHome() { navigate { $0.goHome(scroll: $1) } }
    /// Pick the CPU graph's span and ask the daemon for that range.
    public func setCpuSpan(_ s: CpuSpan) { cpu.setSpan(s); subscribe?() }
    /// Pick the disk graph's span and ask the daemon for that range.
    /// Pick the Downloads chart's bucket width and ask the daemon for it.
    public func setDownloadsBy(_ by: String) {
        guard DownloadsRules.units.contains(by), by != downloadsBy else { return }
        downloadsBy = by; downloads = nil; subscribe?()
    }
    /// Show or hide the releases that are no train's or version's, and ask the daemon.
    public func setDownloadsOther(_ on: Bool) {
        guard on != downloadsOther else { return }
        downloadsOther = on; downloads = nil; subscribe?()
    }
    public func setDiskSpan(_ s: DiskSpan) { disk.setSpan(s); subscribe?() }
    /// Show or hide a volume's line; remembered.
    public func toggleVolume(_ id: String) { disk.toggleVolume(id) }

    public func open(url: URL) {
        if let p = Page.from(url: url) { go(p) }
    }

    // MARK: text scale

    public func zoomIn() { textScale = min(Self.scaleRange.upperBound, (textScale + Self.scaleStep).rounded(toPlaces: 1)) }
    public func zoomOut() { textScale = max(Self.scaleRange.lowerBound, (textScale - Self.scaleStep).rounded(toPlaces: 1)) }
    public func zoomReset() { textScale = 1.0 }

    // MARK: counts and tiles

    /// The tile text: the daemon's label, or (older daemon) the state with spaces.
    public func tileLabel(_ c: StateCount) -> String {
        c.label.isEmpty ? c.state.replacingOccurrences(of: "_", with: " ") : c.label
    }

    /// A dash while disconnected: never a stale count, never a false zero.
    public func tileCount(_ c: StateCount) -> String {
        connected ? String(c.count) : "–"
    }

    /// The attention indicator is shown only while something needs a look.
    public var attention: UInt32 { connected ? ((heldHeader ?? header)?.attention ?? 0) : 0 }

    // MARK: sidebar width

    /// Text zoom stops scaling the panel here, as before.
    public static let sidebarScaleCap = 1.5

    public static func clampSidebar(_ w: Double) -> Double {
        guard w.isFinite else { return Double(MasonTokens.sizeSidebarWidth) }
        return min(Double(MasonTokens.sizeSidebarWidthMax), max(Double(MasonTokens.sizeSidebarWidthMin), w))
    }

    /// Sets and stores the unscaled width, clamped to the limits.
    public func setSidebarWidth(_ w: Double) {
        let c = Self.clampSidebar(w)
        guard c != sidebarWidth else { return }
        sidebarWidth = c
        prefs.setDouble(c, for: Keys.sidebarWidth)
    }

    /// Hides or shows the left panel and stores the choice; the width is untouched.
    public func toggleSidebar() {
        sidebarHidden.toggle()
        prefs.setBool(sidebarHidden, for: Keys.sidebarHidden)
    }

    /// The menu item and tooltip text for the toggle.
    public var sidebarToggleTitle: String { sidebarHidden ? "Show Sidebar" : "Hide Sidebar" }

    /// Shows the panel before an action that navigates inside it.
    public func showSidebar() {
        guard sidebarHidden else { return }
        toggleSidebar()
    }

    public static func sidebarFactor(scale: Double) -> Double { min(scale, sidebarScaleCap) }

    /// The stored width as drawn at this text zoom.
    public func panelWidth(scale: Double) -> Double { sidebarWidth * Self.sidebarFactor(scale: scale) }

    /// The width to draw: the panel gives way first, so the main view keeps its minimum
    /// unless the panel is already at its (scaled) floor.
    public static func fit(desired: Double, available: Double, scale: Double) -> Double {
        let f = sidebarFactor(scale: scale)
        let floor = Double(MasonTokens.sizeSidebarWidthMin) * f
        let room = available - Double(MasonTokens.sizeMainWidthMin) - Double(MasonTokens.sizeSidebarHandle)
        return max(floor, min(desired, room))
    }

    // MARK: sidebar sections

    public func isExpanded(_ s: SidebarSection) -> Bool {
        if let o = prefs.bool(Keys.section(s.state)) { return o }
        if let o = overrides[s.state] { return o }
        return !s.collapsed
    }

    public func setExpanded(_ state: String, _ open: Bool) {
        overrides[state] = open
        prefs.setBool(open, for: Keys.section(state))
    }

    // MARK: home stage lists

    static func homeSectionKey(_ state: String) -> String { "home.section.\(state).expanded" }

    /// Whether Home's list for this stage shows its cards (kept apart from the sidebar's fold).
    public func isHomeSectionExpanded(_ state: String) -> Bool {
        _ = prefsRevision
        return prefs.bool(Self.homeSectionKey(state)) ?? true
    }

    public func setHomeSectionExpanded(_ state: String, _ open: Bool) {
        prefs.setBool(open, for: Self.homeSectionKey(state))
        prefsRevision &+= 1
    }

    // MARK: paused banners

    private var collapsedPauseKeys: [String] {
        (prefs.string(Keys.pauseIndex) ?? "").split(separator: "\n").map(String.init)
    }

    /// Whether this pause's banner is collapsed to its icon (kept per device, across launches).
    public func isPauseCollapsed(project: String, mode: String) -> Bool {
        _ = prefsRevision  // observed: a change made by `setPauseCollapsed` redraws the readers
        return prefs.bool(Keys.pause(project: project, mode: mode)) ?? false
    }
    /// Bumped when a preference the views read through a method (not a property) changes.
    public internal(set) var prefsRevision = 0
    /// Task #2990: the size each Auto card list shows now, kept by its grid so - and + start from it (not a preference).
    @ObservationIgnored var taskCardAutoShown: [String: TaskCardSize] = [:]
    /// Bumped when the announcer's settings (kept in the announcer, not here) change.
    public private(set) var announcerRevision = 0
    public func announcerSettingsChanged() { announcerRevision &+= 1 }

    public func setPauseCollapsed(project: String, mode: String, _ collapsed: Bool) {
        let key = Keys.pause(project: project, mode: mode)
        var keys = collapsedPauseKeys.filter { $0 != key }
        if collapsed { keys.append(key) }
        prefs.setBool(collapsed, for: key)
        prefs.setString(keys.joined(separator: "\n"), for: Keys.pauseIndex)
        prefsRevision &+= 1
    }

    /// One row of the pause group: banner indices. `collapsed` icons sit at the leading edge of the
    /// row; `expanded` is the full banner in that row (nil: an icon-only row).
    public struct PauseRow: Equatable {
        public let collapsed: [Int]
        public let expanded: Int?
    }

    /// The pause group's rows, in banner order: collapsed icons ride in the first expanded pause's
    /// row, or share one icon-only row when every pause is collapsed.
    public func pauseRows() -> [PauseRow] {
        let all = (header?.banners ?? []).enumerated().filter { $0.element.kind == "paused" }
        let isCollapsed = { (b: Mason_V1_Banner) in self.isPauseCollapsed(project: b.project, mode: b.mode) }
        let collapsed = all.filter { isCollapsed($0.element) }.map(\.offset)
        let expanded = all.filter { !isCollapsed($0.element) }.map(\.offset)
        if expanded.isEmpty { return collapsed.isEmpty ? [] : [PauseRow(collapsed: collapsed, expanded: nil)] }
        return expanded.enumerated().map { PauseRow(collapsed: $0.offset == 0 ? collapsed : [], expanded: $0.element) }
    }

    /// A pause that is no longer in the header (resumed or expired) forgets its collapse, so a
    /// later pause on the same project and mode starts expanded and is noticed.
    private func prunePauseCollapse() {
        guard let h = header else { return }
        let live = Set(h.banners.filter { $0.kind == "paused" }.map { Keys.pause(project: $0.project, mode: $0.mode) })
        let keys = collapsedPauseKeys
        let kept = keys.filter { live.contains($0) }
        guard kept.count != keys.count else { return }
        for k in keys where !live.contains(k) { prefs.setBool(false, for: k) }
        prefs.setString(kept.joined(separator: "\n"), for: Keys.pauseIndex)
    }

    public func toggle(_ s: SidebarSection) { setExpanded(s.state, !isExpanded(s)) }

    /// Clicking a tile expands its sections (proposed: its imports too) and scrolls to the first
    /// that has tasks.
    public func reveal(state: String) {
        let secs = tileSections(state)
        scrollTargetUnfolds = secs.contains { !isExpanded($0) }
        for s in secs where s.state != state { setExpanded(s.state, true) }
        setExpanded(state, true)
        showSidebar()
        scrollTarget = secs.first { !$0.rows.isEmpty }?.state ?? state
    }

    /// What a tile click does. Every click reveals at once (never waits to tell
    /// a single click from a double); the second click of a double also opens
    /// the lone task.
    public func tileClicked(state: String, clickCount: Int) {
        reveal(state: state)
        if clickCount == 2 { tileDoubleClicked(state: state) }
    }

    /// A double click: the lone task when the stage holds exactly one, else the stage's page
    /// (for a state that has one). Nothing while disconnected.
    public func tileDoubleClicked(state: String) {
        guard connected else { return }
        // Landed is history: the page, even when it holds one task.
        if state == "landed" { reveal(state: state); go(.landed); return }
        let n = sectionRows(state).count
        if n == 0 && state == "failed" { return }
        if n == 1 { revealAndOpenIfOne(state: state) }
        else if let p = Page.sectionPage(state) { go(p) }
    }

    /// Reveal the state's section and, if it holds exactly one task right now
    /// (rows as they are at this moment, search ignored), open that task.
    /// Does nothing while disconnected.
    public func revealAndOpenIfOne(state: String) {
        guard connected else { return }
        reveal(state: state)
        let rows = sectionRows(state)
        guard rows.count == 1 else { return }
        go(.task(rows[0].id))
    }

    /// Whether the main view shows one of the tasks behind this tile: the page is a task page and
    /// its id is a row of the sidebar section with the tile's state.
    public func tileShowsCurrentTask(_ c: StateCount) -> Bool {
        guard case .task(let id) = page else { return false }
        return sectionRows(c.state).contains { $0.id == id }
    }

    /// The tile's tooltip; a count of exactly one says a double-click opens it.
    public func tileTooltip(_ c: StateCount) -> String {
        connected && c.count == 1 ? c.tooltip + "\nDouble-click to open it" : c.tooltip
    }

    // MARK: search

    // Releases also bump sidebarRevision. Only replacing the sidebar invalidates its text.
    @ObservationIgnored private var searchIndex: SidebarSearchIndex?
    @ObservationIgnored private(set) var haystackBuilds = 0
    var sidebarBodyBuilds: Int { searchIndex?.bodyBuilds ?? 0 }
    @ObservationIgnored private(set) var sectionFilterPasses = 0

    var filteredSections: [String: [TaskRow]] {
        let sections = sidebar?.sections ?? []
        let query = search
        let index: SidebarSearchIndex
        if let cached = searchIndex {
            index = cached
        } else {
            index = SidebarSearchIndex(sections)
            searchIndex = index
            haystackBuilds += 1
        }
        if index.query != query {
            index.filter(by: query) { sectionFilterPasses += 1 }
        }
        return index.results
    }

    public func filteredRows(_ s: SidebarSection) -> [TaskRow] {
        guard search.isActive else { return s.rows }
        // Section previews can also supply a standalone section.
        return filteredSections[s.state] ?? s.rows.filter { search.matches($0) }
    }

    public func visibleCount(_ s: SidebarSection) -> Int {
        search.isActive ? filteredRows(s).count : Int(s.count)
    }

    /// The daemon sends only the newest rows of a long history section; `count` stays the true total.
    public func isCapped(_ s: SidebarSection) -> Bool { Int(s.count) > s.rows.count }

    /// The number in a section header: "500 of 2000" when capped; while searching, "3 in newest 500".
    public func countText(_ s: SidebarSection) -> String {
        if !isCapped(s) { return String(visibleCount(s)) }
        if search.isActive { return "\(filteredRows(s).count) in newest \(s.rows.count)" }
        return "\(s.rows.count) of \(s.count)"
    }

    // MARK: commands

    /// Who is acting. Only the owner's identity counts as an answer (Part 10),
    /// so every command says who sent it: `MASON_AS`, else the macOS user name.
    @ObservationIgnored public var identity: String = ProcessInfo.processInfo.environment["MASON_AS"] ?? NSUserName()

    public func send(_ c: Mason_V1_Command) {
        if let why = readOnlyReason {
            lastResult = "Read-only: \(why)"
            return
        }
        var c = c
        if c.actor.isEmpty { c.actor = identity }
        // Recorded before the write, so the pressed control redraws at once; a second click
        // while one is in flight sends nothing.
        guard beginPending(&c) else { return }
        sender?(c)
    }

    private func command(_ build: (inout Mason_V1_Command) -> Void) {
        var c = Mason_V1_Command()
        build(&c)
        send(c)
    }

    public func cancel(_ task: UInt64) { command { $0.cancel = .with { $0.task = task } } }
    public func retry(_ task: UInt64, from: String = "", seen: UInt64 = 0, restart: Bool = false) { command { $0.retry = .with { $0.task = task; $0.from = from; $0.seen = seen; $0.restart = restart } } }
    public func approve(_ task: UInt64, priority: String = "") { command { $0.approve = .with { $0.task = task; $0.priority = priority } } }
    /// Change a task's priority ("urgent", "high", "normal", "low"). Owner only; the page follows the daemon's next update.
    public func setPriority(_ task: UInt64, _ level: String) {
        guard canAct else { return }
        command { $0.setTaskPriority = .with { $0.task = task; $0.priority = level } }
    }
    /// Put a proposed task aside; it comes back only by hand.
    public func deferTask(_ task: UInt64) { command { $0.defer = .with { $0.task = task } } }
    /// Move a deferred task back to proposed.
    public func undefer(_ task: UInt64) { command { $0.undefer = .with { $0.task = task } } }
    /// The priorities the approval picker offers; it starts at `defaultApprovalPriority`.
    nonisolated public static let approvalPriorities = ["urgent", "high", "normal", "low"]
    nonisolated public static let defaultApprovalPriority = "normal"
    /// The tasks the Add blocker picker offers for `row`: any task in the sidebar that is not
    /// itself, not already a blocker, and could still land (not landed, canceled or failed).
    public func blockerCandidates(for row: TaskRow) -> [TaskRow] {
        var seen = Set<UInt64>()
        var out: [TaskRow] = []
        for s in sidebar?.sections ?? [] {
            for r in s.rows where r.id != row.id && !row.blockers.contains(r.id)
                && !["landed", "canceled", "failed"].contains(r.state) && seen.insert(r.id).inserted {
                out.append(r)
            }
        }
        return out.sorted { $0.id < $1.id }
    }
    /// Release a task from one blocker (owner only; the daemon refuses anyone else).
    public func release(_ task: UInt64, blocker: UInt64) {
        command { $0.unblock = .with { $0.task = task; $0.from = [blocker] } }
    }
    /// Make a task wait for another one as well (owner only).
    public func addBlocker(_ task: UInt64, after: UInt64) {
        command { $0.block = .with { $0.task = task; $0.after = [after] } }
    }
    /// Put a canceled task whose branch was kept back in the queue (owner only).
    public func revive(_ task: UInt64) { command { $0.revive = .with { $0.task = task } } }
    public func reject(_ task: UInt64, reason: String = "") { command { $0.reject = .with { $0.task = task; $0.reason = reason } } }
    public func exploreAnyway(_ task: UInt64) { command { $0.exploreAnyway = .with { $0.task = task } } }
    public func landNow(_ task: UInt64) { command { $0.landNow = .with { $0.task = task } } }
    /// Land now for a whole running batch: every member lands past its remaining tests, which
    /// run on the base after the merge.
    public func landNowBatch(_ batch: UInt64) { command { $0.landNowBatch = .with { $0.batch = batch } } }
    /// Stop waiting for the batch window: the next group forms now and lands with its tests.
    public func closeWindow(_ project: String) { command { $0.closeWindow = .with { $0.project = project } } }
    public func force(_ task: UInt64) { command { $0.force = .with { $0.task = task } } }
    public func skipTest(_ task: UInt64, step: String) {
        command { $0.skip = .with { $0.task = task; $0.step = step } }
    }
    /// Make a task immune to testing (a fast track): no test runs for it from develop's checks
    /// through landing, and the full run is owed as a debt.
    public func makeTestImmune(_ task: UInt64) {
        command { $0.skip = .with { $0.task = task; $0.allTests = true } }
    }
    public func answer(task: UInt64, _ text: String, cardHash: String, context: String = "") {
        command { $0.answer = .with { $0.task = task; $0.answer = text; $0.cardHash = cardHash; $0.context = context } }
    }
    // MARK: Instructions dialog (s1685)

    /// The card option the Instructions dialog is open on.
    public var instructions: InstructionsState?
    /// Ticks kept for a card while the monitor runs, so Close does not lose them.
    var instructionTicks: [String: InstructionsState] = [:]
    /// The owner's first words to a steps session, sent once the session is open.
    var stepsChatFirstMessage: String?
    public var instructionsError: String?

    /// Click on (or Return on) an option: open the dialog when it has steps, and say whether it did.
    @discardableResult
    public func openInstructions(task: UInt64, card: Mason_V1_DecisionCard, option: Int) -> Bool {
        guard var s = InstructionsState(task: task, card: card, option: option) else { return false }
        if let kept = instructionTicks[s.key] { s = kept; s.follow(card) }
        instructions = s
        // Kept at once: an opened, unsent dialog is a wait on the owner (`waitingOnOwner`).
        instructionTicks[s.key] = s
        instructionsError = nil
        return true
    }

    /// The label of the owner option whose dialog was opened and not sent, while the card it was
    /// opened on is still the task's card; nil otherwise.
    public func waitingOnOwner(task: UInt64) -> String? {
        var hash: String?
        if let a = home?.attention.first(where: { $0.task.id == task && $0.hasCard }) { hash = a.card.hash }
        else if let d = taskDetail, d.hasRow, d.row.id == task, d.hasCard { hash = d.card.hash }
        guard let h = hash else { return nil }
        let kept = instructionTicks.values.filter { $0.task == task && $0.cardHash == h }
        return kept.first?.label
    }

    /// "Open instructions" on a waiting row: the dialog of the kept option, on this card.
    public func reopenInstructions(task: UInt64) {
        var card: Mason_V1_DecisionCard?
        if let a = home?.attention.first(where: { $0.task.id == task && $0.hasCard }) { card = a.card }
        else if let d = taskDetail, d.hasRow, d.row.id == task, d.hasCard { card = d.card }
        guard let c = card,
              let kept = instructionTicks.values.first(where: { $0.task == task && $0.cardHash == c.hash })
        else { return }
        openInstructions(task: task, card: c, option: kept.option)
    }

    /// Read the card's current steps into the open dialog (a revision replaces the list).
    public func followInstructions(card: Mason_V1_DecisionCard) {
        guard var s = instructions else { return }
        s.follow(card)
        instructions = s
        instructionTicks[s.key] = s
    }

    /// A tick, skip or change in the dialog.
    public func mutateInstructions(_ f: (inout InstructionsState) -> Void) {
        guard var s = instructions else { return }
        f(&s)
        instructions = s
        instructionTicks[s.key] = s
    }

    /// Close keeps the ticks for this card; the steps chat, if one is open, is closed with it.
    public func closeInstructions() {
        if let s = instructions { instructionTicks[s.key] = s }
        instructions = nil
        stepsChatFirstMessage = nil
        if ownerSessionDialog != nil { closeOwnerSession() }
    }

    /// "Send": the answer with `steps_run`, and the box text (or `context`) as its context. Nothing is
    /// sent until every step is settled or the box has text; an unticked step goes as `pending`.
    public func sendInstructionsAnswer(context: String = "") {
        guard let s = instructions, s.canSend else { return }
        finishInstructions(s, withSteps: s.sendsSteps, context: context)
    }

    /// "Answer without doing them", after the dialog's confirmation.
    public func answerWithoutSteps(context: String = "") {
        guard let s = instructions else { return }
        finishInstructions(s, withSteps: false, context: context)
    }

    private func finishInstructions(_ s: InstructionsState, withSteps: Bool, context: String) {
        var c = Mason_V1_Command()
        c.id = "answer-steps:\(s.task)"
        c.answer = s.answer(context: context, withSteps: withSteps)
        attachments.whenIdle(task: s.task) { [weak self] in
            self?.send(c)
            self?.attachments.cardAnswered(task: s.task)
        }
    }

    /// The owner writes in the dialog's chat: the steps session is opened now (the first time),
    /// and the message goes into it once it is open.
    public func writeToStepsChat(_ text: String) {
        guard let s = instructions, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return }
        if let id = s.session, ownerSessionDialog == id { sendOwnerMessage(text); return }
        stepsChatFirstMessage = text
        raw("POST", "/cards/\(s.task)/\(s.cardOption)/steps-session", json: "{}", id: "steps-session:\(s.task)")
    }

    func handleInstructions(result r: Mason_V1_CommandResult) {
        if r.id.hasPrefix("answer-steps:") {
            if r.ok {
                if let s = instructions { instructionTicks[s.key] = nil }
                instructions = nil
                instructionsError = nil
                if ownerSessionDialog != nil { closeOwnerSession() }
            } else {
                instructionsError = r.error
            }
        }
        if r.id.hasPrefix("steps-session:") {
            if r.ok, let o = OwnerSessionOpened(json: r.json) {
                mutateInstructions { $0.session = o.id }
                openOwnerSession(o.id)
                if let first = stepsChatFirstMessage { stepsChatFirstMessage = nil; sendOwnerMessage(first) }
            } else if !r.ok {
                stepsChatFirstMessage = nil
                instructionsError = r.error
            }
        }
    }

    /// Drop the answer that waits for other tasks: the card is a question again. Owner only.
    public func dropWait(task: UInt64) {
        command { $0.answer = .with { $0.task = task; $0.cancelWait = true } }
    }
    public func answer(task: UInt64, _ r: AnswerRequest, cardHash: String) {
        answer(task: task, r.answer, cardHash: cardHash, context: r.context)
    }
    /// Ask for a diagnosis of a failed task (owner only).
    public func diagnose(_ task: UInt64) { command { $0.diagnose = .with { $0.task = task } } }
    /// Approve a held self-change: the exact diff the owner was shown.
    public func approveHold(_ task: UInt64, diffHash: String) {
        command { $0.approveHold = .with { $0.task = task; $0.diffHash = diffHash } }
    }

    /// "Send back" on a reviewer's objection: the task goes round again with the reviewer's
    /// concerns as the feedback (#2941).
    public func sendBack(_ task: UInt64, _ a: Mason_V1_Approval) {
        let message = MonitorModel.sendBackMessage(a.review)
        command { $0.retry = .with { $0.task = task; $0.message = message } }
    }

    /// The feedback a send-back carries: what the reviewer objects to and what it recommends.
    nonisolated public static func sendBackMessage(_ r: Mason_V1_ReviewView) -> String {
        var lines = ["The trust reviewer did not approve this change: \(r.summary)"]
        lines.append(contentsOf: r.concerns.map { "- \($0)" })
        if !r.recommendation.isEmpty { lines.append("It recommends: \(r.recommendation)") }
        return lines.joined(separator: "\n")
    }

    /// What Approve sends for an approval: the held diff's hash when there is one, else a plain approve.
    public func approve(_ task: UInt64, _ a: Mason_V1_Approval, priority: String = MonitorModel.defaultApprovalPriority) {
        if a.diffHash.isEmpty { approve(task, priority: priority) } else { approveHold(task, diffHash: a.diffHash) }
    }

    /// The first task that needs the owner, in the Home queue's order.
    public var firstNeedingYou: UInt64? { connected ? home?.attention.first?.task.id : nil }

    /// What clicking the attention count does: open the first task that needs the owner.
    public func openFirstNeedingYou() {
        if let t = firstNeedingYou { go(.task(t)) } else { goHome() }
    }

    /// MASON's own repository's project name, when one is registered ("Improve the pipeline" files there).
    public var selfProject: String { header?.selfProject ?? "" }

    public func addTask(project: String, title: String, body: String) {
        command { $0.addTask = .with { $0.project = project; $0.title = title; $0.body = body } }
    }
    /// Sets one provider's own session limit (`llm:<name>`).
    public func setProviderSessionLimit(_ name: String, _ units: UInt32) {
        command { $0.setLimit = .with { $0.resource = "llm:\(name)"; $0.units = units } }
    }
    /// A provider card's minus (`by: -1`) and plus (`by: 1`), the one rule for the Mac and the
    /// phone: that provider's own limit moves by `delta` and never goes below 0.
    public func stepProviderSessionLimit(_ name: String, by delta: Int) {
        let limit = Int(usage?.providers.first { $0.name == name }?.sessionsLimit ?? 0)
        setProviderSessionLimit(name, UInt32(max(0, limit + delta)))
    }
    /// How many compiles may run at once (the daemon refuses 0).
    public func setCompileLimit(_ units: UInt32) {
        command { $0.setLimit = .with { $0.resource = "compile"; $0.units = max(1, units) } }
    }
    /// The CPU gate's range in the monitor: a further compile starts below this percent.
    public static let cpuGateRange = 10...100
    /// The most seconds the settle stepper asks for.
    public static let settleMax = 600
    /// Start another compile only below `pct` percent CPU (kept to 10-100; the daemon holds 1-100
    /// and refuses the rest, and says so in `lastResult`).
    public func setCompileCpuGate(_ pct: Int) {
        let v = min(max(pct, Self.cpuGateRange.lowerBound), Self.cpuGateRange.upperBound)
        command { $0.setGate = .with { $0.name = "compile_cpu_max"; $0.value = Int64(v) } }
    }
    /// Seconds after one compile starts before the next may (0: no wait).
    public func setCompileSettle(_ seconds: Int) {
        let v = min(max(seconds, 0), Self.settleMax)
        command { $0.setGate = .with { $0.name = "compile_settle_s"; $0.value = Int64(v) } }
    }
    public func pause(mode: String, seconds: UInt64) {
        command { $0.pause = .with { $0.project = project; $0.mode = mode; $0.forSeconds = seconds } }
    }
    public func resume() { command { $0.resume = .with { $0.project = project } } }
    /// Lift exactly one pause: its project (empty for everything) and its mode.
    public func resumePause(project: String, mode: String) {
        command { $0.resume = .with { $0.project = project; $0.mode = mode } }
    }
    /// Change a proposal's title, body or evidence while it waits for the owner (nil: unchanged).
    public func editProposal(_ task: UInt64, title: String?, body: String?, evidence: String?) {
        var o: [String: String] = [:]
        if let title { o["title"] = title }
        if let body { o["body"] = body }
        if let evidence { o["evidence"] = evidence }
        guard let data = try? JSONSerialization.data(withJSONObject: o), let text = String(data: data, encoding: .utf8) else { return }
        raw("POST", "/proposals/\(task)/edit", json: text)
    }
    /// "Improve the pipeline": ask MASON to change its own code. The daemon files it in MASON's own project.
    public func improve(project: String, text: String) {
        guard let data = try? JSONSerialization.data(withJSONObject: ["text": text]), let body = String(data: data, encoding: .utf8) else { return }
        raw("POST", "/projects/\(project)/improve", json: body)
    }
    /// Show the redacted version that would go upstream (`confirm: false`), or send it (`true`).
    public func publish(_ task: UInt64, confirm: Bool) {
        var c = Mason_V1_Command()
        c.id = "publish:\(task)"
        c.raw = .with { $0.method = "POST"; $0.path = "/proposals/\(task)/publish"; $0.json = "{\"confirm\":\(confirm)}" }
        send(c)
    }
    /// Open session: ask the daemon about the task's session first (`handle(result:)` carries on).
    public func openSession(_ task: UInt64) {
        sessionNotice = nil
        var c = Mason_V1_Command()
        c.id = "session:\(task)"
        c.raw = .with { $0.method = "POST"; $0.path = "/tasks/\(task)/session" }
        send(c)
    }

    public func answerSessionPrompt(_ yes: Bool) {
        guard let task = sessionPrompt else { return }
        sessionPrompt = nil
        if yes { launchSession(task, anyway: true) }
    }

    func launchSession(_ task: UInt64, anyway: Bool) {
        let argv = OpenSession.argv(cli: cliPath, task: task, anyway: anyway)
        if flavour.openSessionAction == .launch, launcher?(argv) == true { return }
        let line = OpenSession.commandLine(cli: cliPath, task: task, anyway: anyway)
        copier?(line)
        sessionNotice = OpenSession.copiedNotice(line)
    }

    /// The project a `push_auth` banner is about: its text starts "<project>: ".
    public static func pushAuthProject(_ b: Mason_V1_Banner) -> String {
        String(b.text.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false).first ?? "")
    }

    /// Switch a GitHub https remote to its SSH form (the daemon derives the URL), then open the
    /// key sheet.
    public func useSSHInstead(project: String) {
        var c = Mason_V1_Command()
        c.id = "use-ssh:\(project)"
        c.raw = .with { $0.method = "POST"; $0.path = "/projects/\(project)/ssh-remote" }
        send(c)
    }

    /// Open the key sheet for `project` and ask the daemon which keys it could use.
    public func chooseSSHKey(project: String) {
        sshKeyProject = project
        sshKeys = nil
        sshKeyResult = nil
        var c = Mason_V1_Command()
        c.id = "ssh-keys:\(project)"
        c.raw = .with { $0.method = "GET"; $0.path = "/projects/\(project)/ssh-keys" }
        send(c)
    }

    /// Use this key for the project's remote. A key with a passphrase asks for it in a dialog on
    /// the daemon's Mac; the passphrase never passes through here.
    public func useSSHKey(project: String, path: String) {
        sshKeyBusy = true
        sshKeyResult = nil
        var c = Mason_V1_Command()
        c.id = "ssh-key:\(project)"
        c.raw = .with { $0.method = "POST"; $0.path = "/projects/\(project)/ssh-key"; $0.json = "{\"path\":\(Self.jsonString(path))}" }
        send(c)
    }

    /// Open the dialog for a row's command (nothing when the row has none).
    public func openCommand(label: String, command: String) {
        if let d = Format.commandDialog(label: label, command: command) { commandDialog = d }
    }

    public func closeCommand() { commandDialog = nil }

    /// Open the owner-session dialog on a session (the health banner's, the sidebar's and the task
    /// page's button). `seed` is a drafted first message, placed in the composer and not sent.
    public func openOwnerSession(_ id: UInt64, seed: String? = nil) {
        holdChat()
        ownerSessionDialog = id
        ownerSession = nil
        ownerSessionError = nil
        chatComposer = ChatComposer()
        if let seed, !seed.isEmpty { chatComposer.seed(seed) }
        restoreChat(id)
        sessionHistoryOpen = false
        // Subscribe first, then fetch once: the pushed updates carry the rest.
        subscribe?()
        refreshOwnerSession()
        if chatChoices == nil { raw("GET", "/sessions/choices", id: "osession-choices") }
    }

    public func closeOwnerSession() {
        holdChat()
        if handoffNotice?.session == ownerSessionDialog { handoffNotice = nil }
        ownerSessionDialog = nil
        ownerSession = nil
        ownerSessionError = nil
        chatComposer = ChatComposer()
        subscribe?()
    }

    func refreshOwnerSession() {
        guard let id = ownerSessionDialog else { return }
        var c = Mason_V1_Command()
        c.id = "osession:\(id)"
        c.raw = .with { $0.method = "GET"; $0.path = "/sessions/\(id)" }
        chatFetchAsked()
        send(c)
    }

    /// Send a message now (the composer decides whether it is sent or queued: `submitChat`).
    /// With no connection it is queued all the same.
    public func sendOwnerMessage(_ text: String, answers: UInt64? = nil) {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let id = ownerSessionDialog, !trimmed.isEmpty else { return }
        if chatLinkDown || chatOutbox.stale {
            chatComposer.queue(trimmed, answers: answers)
            return
        }
        chatOutbox.count += 1
        var c = Mason_V1_Command()
        c.id = "osession-send:\(id):\(chatOutbox.count)"
        chatOutbox.sent.append(ChatSent(
            command: c.id, session: id, text: trimmed,
            after: ownerSession.flatMap { $0.id == id ? $0.newestId : nil }, wasWorking: ownerSession?.working ?? false))
        ownerSession?.working = true
        let extra = answers.map { ",\"answers\":\($0)" } ?? ""
        c.raw = .with { $0.method = "POST"; $0.path = "/sessions/\(id)/messages"; $0.json = "{\"text\":\(Self.jsonString(text))\(extra)}" }
        send(c)
    }

    /// An option or Other text of a choices card: the same path as a typed message (queued while a
    /// turn is in flight), carrying the card's row id.
    public func answerChoices(card: UInt64, text: String) {
        guard let s = ownerSession, ChatControls.openCard(s)?.id == card,
              !chatComposer.queued.contains(where: { $0.answers == card })
        else { return }
        if let t = chatComposer.submitAnswer(text, to: card, working: chatWaits(s)) { sendOwnerMessage(t, answers: card) }
        flushChatQueue()
    }

    /// Return in the composer: send the draft, or queue it while a turn is in flight or there is
    /// no connection.
    public func submitChat() {
        guard let s = ownerSession, ChatControls.canWrite(s) else { return }
        if let text = chatComposer.submit(working: chatWaits(s)) { sendOwnerMessage(text) }
        // The fetch after a reconnect failed: ask again.
        if chatOutbox.stale, !chatLinkDown { refreshOwnerSession() }
        flushChatQueue()
    }

    /// Stop the turn in flight; the session stays open.
    public func stopOwnerSession() {
        guard let id = ownerSessionDialog, let s = ownerSession, ChatControls.canStop(s) else { return }
        raw("POST", "/sessions/\(id)/stop", json: "{}", id: "osession-stop:\(id)")
    }

    /// Change account, model, effort or access between turns (only the keys given).
    public func changeSessionSettings(account: String? = nil, model: String? = nil, effort: String? = nil, access: String? = nil) {
        guard let id = ownerSessionDialog, let s = ownerSession, ChatControls.canChangeSettings(s) else { return }
        raw("POST", "/sessions/\(id)/settings", json: ChatChoices.settingsBody(account: account, model: model, effort: effort, access: access), id: "osession-settings:\(id)")
    }

    public func endOwnerSession() {
        guard let id = ownerSessionDialog else { return }
        var c = Mason_V1_Command()
        c.id = "osession-end:\(id)"
        c.raw = .with { $0.method = "POST"; $0.path = "/sessions/\(id)/end"; $0.json = "{}" }
        send(c)
    }

    /// The task page's Chat button: open the task's session (or create it) and show it.
    public func openTaskChat(_ task: UInt64, confirm: Bool = false) {
        if confirm { confirmedChats.insert(task) } else { confirmedChats.remove(task) }
        chatStepRunning = nil
        chatOpenError = nil
        raw("POST", "/tasks/\(task)/owner-session", json: confirm ? "{\"confirm\":true}" : "{}", id: "osession-open:\(task)")
    }

    /// The Active sessions panel's History entry: the ended sessions.
    public func showSessionHistory() {
        sessionHistoryOpen = true
        loadSessionHistory()
    }

    /// Fetch the ended sessions without opening the history sheet (the phone's Chats screen).
    public func loadSessionHistory() {
        raw("GET", "/sessions?state=all", id: "osession-history")
    }

    public func reopenOwnerSession(_ id: UInt64) {
        raw("POST", "/sessions/\(id)/reopen", json: "{}", id: "osession-reopen:\(id)")
    }

    /// The title of a task the sidebar lists ("" when it does not).
    public func taskTitle(_ id: UInt64) -> String {
        sidebar?.sections.lazy.flatMap { $0.rows }.first(where: { $0.id == id })?.title ?? ""
    }

    /// A session changed in the transcript: send the next queued message when the turn ended.
    func chatChanged(wasWorking: Bool) {
        guard let s = ownerSession else { return }
        if s.ended { chatComposer.giveBack(chatComposer.takeQueued()); return }
        if wasWorking, !s.working { flushChatQueue() }
    }

    // MARK: the pipeline review popup (#2082)

    /// The wand opened the Review tab: ask for the draft (and the picker's choices). Nothing is
    /// created by this; only `startReview` creates the session.
    public func beginReview() {
        reviewPopup = ReviewPopup()
        raw("GET", "/sessions/review/draft", id: "review-draft")
        if chatChoices == nil { raw("GET", "/sessions/choices", id: "osession-choices") }
    }

    /// Cancel, or close without Start: nothing is sent.
    public func cancelReview() { reviewPopup = nil }

    /// Start: `POST /sessions/review` with the (edited) prompt and the choice.
    public func startReview() {
        guard var p = reviewPopup, p.canStart else { return }
        p.starting = true
        p.error = nil
        reviewPopup = p
        raw("POST", "/sessions/review", json: opensInNativeApp ? p.body(start: false) : p.body, id: "review-start")
    }

    /// The Review tab found a review chat already open: show it.
    public func openReviewChat() {
        guard let id = reviewPopup?.openSession else { return }
        if !opensInNativeApp { reviewPopup = nil }
        openSession(id, from: .review, kind: "review")
    }

    func handleReview(result r: Mason_V1_CommandResult) {
        if r.id == "review-draft", var p = reviewPopup {
            if r.ok { p.apply(draft: r.json) } else { p.error = r.error; p.loaded = true }
            reviewPopup = p
        }
        if r.id == "review-start", var p = reviewPopup {
            p.starting = false
            if r.ok, let o = OwnerSessionOpened(json: r.json) {
                // The popup stays for the app's line; MASON's chat closes it.
                if opensInNativeApp { p.starting = true; reviewPopup = p } else { reviewPopup = nil }
                openSession(o.id, from: .review, kind: "review", startReview: opensInNativeApp && o.created)
                return
            }
            p.error = r.ok ? "The daemon's answer had no session." : r.error
            reviewPopup = p
        }
    }

    func handleChat(result r: Mason_V1_CommandResult) {
        handleReview(result: r)
        handleOwnerAction(result: r)
        if r.id == "osession-choices", r.ok { chatChoices = ChatChoices(json: r.json) }
        if r.id == "osession-history" { sessionHistory = r.ok ? SessionHistoryEntry.ended(json: r.json) : [] }
        if r.id.hasPrefix("osession:") { chatOutbox.fetching = max(0, chatOutbox.fetching - 1) }
        if r.id.hasPrefix("osession:"), r.ok {
            // A late answer about another session is not this dialog's.
            let answer = OwnerSessionTranscript(json: r.json)
            if answer.id == ownerSessionDialog {
                let t = chatFetched(answer)
                let was = ownerSession?.working ?? false
                ownerSession = t
                chatOutbox.stale = false
                reconcileChat(t, fetched: true)
                chatChanged(wasWorking: was)
                flushChatQueue()
            }
        }
        // "osession-send:<session>:<n>".
        let sendSession = r.id.hasPrefix("osession-send:") ? UInt64(r.id.split(separator: ":").dropFirst().first ?? "") : nil
        if r.id.hasPrefix("osession-send:") { chatAnswered(command: r.id, ok: r.ok) }
        if r.id.hasPrefix("osession:") || sendSession != nil && sendSession == ownerSessionDialog || r.id.hasPrefix("osession-stop:")
            || r.id.hasPrefix("osession-settings:") || r.id.hasPrefix("osession-reopen:"), !r.ok { ownerSessionError = r.error }
        if r.id.hasPrefix("osession-send:") {
            // The daemon accepted it (or refused); the truth is one fetch away.
            refreshOwnerSession()
        }
        if r.id.hasPrefix("osession-stop:") || r.id.hasPrefix("osession-settings:"), r.ok {
            ownerSessionError = nil
            refreshOwnerSession()
        }
        if r.id.hasPrefix("osession-end:"), r.ok { closeOwnerSession() }
        if r.id.hasPrefix("osession-open:") {
            if r.ok, let o = OwnerSessionOpened(json: r.json) {
                let task = UInt64(r.id.dropFirst("osession-open:".count)) ?? 0
                openSession(o.id, from: .task(task), kind: o.kind, seed: o.created ? o.draft : nil,
                            confirm: confirmedChats.remove(task) != nil)
            } else if !r.ok, r.json.contains("\"step_running\"") {
                chatStepRunning = UInt64(r.id.dropFirst("osession-open:".count))
            } else if !r.ok {
                ownerSessionError = r.error
                chatOpenError = r.error
            }
        }
        if r.id.hasPrefix("osession-reopen:") {
            if r.ok, let o = OwnerSessionOpened(json: r.json) { openSession(o.id, from: .history, kind: o.kind) }
            else if !r.ok { chatOpenError = r.error }
        }
    }

    public func closeSSHKeys() {
        sshKeyProject = nil
        sshKeys = nil
        sshKeyResult = nil
        sshKeyBusy = false
    }

    static func jsonString(_ s: String) -> String {
        guard let d = try? JSONSerialization.data(withJSONObject: [s]), let t = String(data: d, encoding: .utf8) else { return "\"\"" }
        return String(t.dropFirst().dropLast())
    }

    /// Ask for the Settings page's data: the project's settings and the notification routes.
    /// The Health page's two fetches: resources and introspection.
    public func loadHealth() {
        raw("GET", "/resources")
        raw("GET", "/health")
    }

    public func loadSettings() {
        testGroupsSaving = false
        let p = editorProject
        if !p.isEmpty { raw("GET", SettingsPayload.settingsPath(project: p), id: "settings") }
        raw("GET", "/notify/settings", id: "notify-settings")
        raw("GET", "/remote", id: "remote")
        raw("GET", "/review", id: "review")
    }
    /// Change one setting of the pipeline review (a body from `SettingsPayload`).
    public func changeReviewSetting(_ body: String) {
        settingsNotice = nil
        raw("POST", "/review", json: body, id: "review-save")
    }
    /// File a pipeline review now.
    public func runReview() {
        settingsNotice = nil
        raw("POST", "/review/run", json: "{}", id: "review-run")
    }
    /// Change the global placement mode; the page reloads `/remote` on the answer.
    public func changeGlobalMode(_ mode: String) {
        settingsNotice = nil
        raw("POST", "/remote", json: SettingsPayload.remoteMode(mode), id: "remote-save")
    }
    /// Change the selected project's placement mode.
    public func changeProjectMode(_ mode: String) {
        settingsNotice = nil
        raw("POST", "/remote", json: SettingsPayload.remoteMode(mode, project: editorProject), id: "remote-save")
    }
    /// Change one project setting (a body from `SettingsPayload`); the page reloads on the answer.
    public func changeProjectSetting(_ body: String) {
        settingsNotice = nil
        raw("POST", SettingsPayload.settingsPath(project: editorProject), json: body, id: "settings-save")
    }
    // MARK: test groups (docs/test-groups.md)

    /// May this client change the groups of the loaded project?
    public var canEditTestGroups: Bool { canAct && settings?.testGroups?.owner != false }

    /// The draft of the loaded project, or nil while it shows what is saved.
    public var activeTestGroupsDraft: TestGroupsDraft? {
        testGroupsProject == settings?.project ? testGroupsDraft : nil
    }

    /// Change the draft, starting it from what is saved.
    public func editTestGroups(_ edit: (inout TestGroupsDraft) -> Void) {
        guard canEditTestGroups, !testGroupsSaving, let s = settings, let saved = s.testGroups else { return }
        var d = activeTestGroupsDraft ?? TestGroupsDraft(saved)
        edit(&d)
        testGroupsProject = s.project
        testGroupsDraft = d
        testGroupsError = nil
        testGroupsAsk = nil
    }

    public func presetTestGroups() {
        editTestGroups { $0 = .preset(warnSlow: settings?.testGroups?.paired != true) }
    }

    public func cancelTestGroups() {
        testGroupsDraft = nil
        testGroupsError = nil
        testGroupsAsk = nil
    }

    /// Send the draft as one change; asks first when it must be confirmed.
    public func saveTestGroups(confirmed: Bool = false) {
        guard canEditTestGroups, !testGroupsSaving, let s = settings, let saved = s.testGroups,
              let d = activeTestGroupsDraft, d.isValid, d.isDirty(from: saved) else { return }
        if !confirmed, let ask = d.confirmation(from: saved) { testGroupsAsk = ask; return }
        testGroupsAsk = nil
        testGroupsError = nil
        testGroupsSaving = true
        settingsNotice = nil
        raw("POST", SettingsPayload.settingsPath(project: s.project),
            json: d.payload(from: saved, confirm: confirmed), id: "test-groups-save")
    }

    private func testGroupsAnswered(_ r: Mason_V1_CommandResult) {
        testGroupsSaving = false
        if r.ok {
            cancelTestGroups()
            settingsNotice = Self.settingsDone(r.id)
            loadSettings()
        } else if r.status == 409 && r.error.contains("confirm: true") {
            // The daemon wants a yes this client did not foresee.
            testGroupsAsk = TestGroupsDraft.onRedText
        } else {
            testGroupsError = r.error
        }
    }

    public func changeNotifySetting(_ body: String) {
        settingsNotice = nil
        raw("POST", "/notify/settings", json: body, id: "notify-save")
    }
    public func testNotification(channel: String) {
        settingsNotice = nil
        raw("POST", "/notify/test", json: SettingsPayload.testNotification(channel: channel), id: "notify-test")
    }
    public func runSchedule(_ name: String) {
        settingsNotice = nil
        raw("POST", "/schedules/run", json: SettingsPayload.runSchedule(project: editorProject, name: name), id: "schedule-run")
    }

    /// Ask for the LAN state and the paired devices.
    public func loadDevices() {
        raw("GET", "/lan", id: "lan")
        raw("GET", "/devices", id: "devices")
    }
    /// Make a pairing code for a new device; `role` is "owner" or "viewer".
    public func issuePairCode(role: String) {
        devicesNotice = nil
        raw("POST", "/pair/codes", json: "{\"role\":\"\(role)\"}", id: "pair-code")
    }
    public func closePairing() { pairOffer = nil }
    /// The sheet a pairing request's Allow opened was dismissed.
    public func closePairSheet() { pairSheetRole = nil; pairOffer = nil }
    public func revokeDevice(_ id: UInt64) {
        devicesNotice = nil
        raw("POST", "/devices/\(id)/revoke", json: "{}", id: "device-revoke:\(id)")
    }

    // MARK: Add Project (the daemon's /onboarding endpoints)

    /// Add Project is offered on the desktop monitor only, to the owner, never read-only.
    public var canAddProject: Bool { canAct }

    /// Open the wizard and ask for the candidate repositories.
    public func openAddProject() {
        guard canAddProject else { return }
        addProject = AddProjectWizard()
        raw("GET", "/onboarding/candidates", id: "onb-candidates")
    }

    public func closeAddProject() { addProject = nil }

    /// Ask what the daemon sees at the wizard's path, with the answers so far.
    public func planAddProject() {
        guard var w = addProject, w.canPlan || w.fillingRest else { return }
        w.busy = true
        addProject = w
        raw("POST", "/onboarding/plan", json: w.body(forApply: false), id: "onb-plan")
    }

    /// Answer the current question and ask for the next.
    public func answerAddProject(_ value: String) {
        addProject?.answer(value)
        planAddProject()
    }

    public func addProjectUseRecommendedForRest() {
        addProject?.useRecommendedForRest()
        planAddProject()
    }

    public func applyAddProject() {
        guard var w = addProject, !w.busy else { return }
        w.startApply()
        addProject = w
        raw("POST", "/onboarding/apply", json: w.body(forApply: true), id: "onb-apply")
    }

    /// Done: select the project that was added (the picker names it once the header lists it).
    public func finishAddProject(openProofTask: Bool) {
        guard let w = addProject else { return }
        if let id = w.appliedId { project = id }
        if openProofTask, let t = w.proofTask { go(.task(t)) }
        addProject = nil
    }

    func handleOnboarding(_ r: Mason_V1_CommandResult) {
        guard addProject != nil else { return }
        switch r.id {
        case "onb-candidates":
            if r.ok {
                let l = OnboardingCandidate.list(json: r.json)
                addProject?.candidates = l.candidates
                addProject?.candidateErrors = l.errors
            } else { addProject?.refusal = r.error }
        case "onb-plan":
            if r.ok, let p = OnboardingPlan(json: r.json) {
                if addProject?.received(plan: p) == true { planAddProject() }
            } else { addProject?.planRefused(r.ok ? "The daemon sent a plan this monitor could not read." : r.error) }
        case "onb-apply":
            addProject?.applied(ok: r.ok, json: r.json, error: r.error)
            if r.ok, let id = addProject?.appliedId { project = id }
        default: break
        }
    }

    // MARK: Providers screen (the daemon's /providers endpoints)

    /// Ask for the policy and the last test results (the cards themselves come from the usage view).
    public func refreshProviders() {
        raw("GET", "/providers", id: "prov-list")
        raw("GET", "/llm/routing", id: "prov-routing-get")
        if providerSettingsOpen { refreshProviderModels() }
    }
    func askProviderLive() {
        raw("GET", "/providers/live", id: "prov-live")
    }
    /// Ask for the live view every `providerLiveInterval` while the window is visible, until the
    /// task is cancelled: the Providers page runs this for as long as it is on screen.
    public func followProviderLive() async {
        providerLiveFollowers += 1
        defer { providerLiveFollowers -= 1 }
        while !Task.isCancelled {
            if visible { askProviderLive() }
            try? await Task.sleep(for: providerLiveInterval)
        }
    }
    public func setProviderRouting(_ m: String) {
        guard canAct else { return }
        raw("POST", "/llm/routing", json: ProviderCards.routingBody(m), id: "prov-routing")
    }

    public func pauseProvider(_ name: String) {
        guard canAct else { return }
        raw("POST", "/providers/\(name)/pause", json: "{}", id: "prov-pause")
    }
    public func resumeProvider(_ name: String) {
        guard canAct else { return }
        raw("POST", "/providers/\(name)/resume", json: "{}", id: "prov-resume")
    }
    /// Stop the account's model server (task 4780): when its sessions have ended, or `now`.
    public func stopProviderServer(_ name: String, now: Bool = false) {
        guard canAct else { return }
        raw("POST", "/providers/\(name)/server/stop", json: "{\"now\":\(now)}")
    }
    public func startProviderServer(_ name: String) {
        guard canAct else { return }
        raw("POST", "/providers/\(name)/server/start", json: "{}")
    }
    /// Cancel a stop that still waits for its sessions: the daemon's start call does that.
    public func keepProviderServer(_ name: String) {
        guard canAct else { return }
        raw("POST", "/providers/\(name)/server/start", json: PendingCommand.keepRunningBody)
    }
    /// Save the new order, the names top to bottom.
    public func orderProviders(_ names: [String]) {
        guard canAct, let d = try? JSONSerialization.data(withJSONObject: ["order": names]) else { return }
        raw("POST", "/providers/order", json: String(data: d, encoding: .utf8) ?? "{}", id: "prov-order")
    }
    public func setProviderPolicy(_ p: String) {
        guard canAct else { return }
        raw("POST", "/llm/policy", json: "{\"policy\":\"\(p)\"}", id: "prov-policy")
    }
    /// End a task's wait at a provider limit and start it on another account.
    public func moveToAnotherProvider(task: UInt64) {
        guard canAct else { return }
        raw("POST", "/tasks/\(task)/move", json: "{}", id: "prov-move:\(task)")
    }
    public func openAddProvider() {
        guard canAct else { return }
        addProvider = AddProviderForm()
        raw("GET", "/providers/adapters", id: "prov-adapters")
    }
    public func closeAddProvider() { addProvider = nil; refreshProviders() }
    /// Add the account as filled in; with `thenTest` run its smoke test as soon as it is there.
    public func submitAddProvider(thenTest: Bool) {
        guard var f = addProvider, f.canSubmit else { return }
        f.refusal = nil
        if f.added {
            if thenTest { testProvider(f.name) }
            return
        }
        f.busy = true
        addProvider = f
        raw("POST", "/providers", json: f.body(), id: thenTest ? "prov-add-test" : "prov-add")
    }
    public func testProvider(_ name: String) {
        addProvider?.busy = true
        raw("POST", "/providers/\(name)/test", json: "{}", id: "prov-test-start")
    }
    public func pollProviderTest() {
        guard let f = addProvider, f.added else { return }
        raw("GET", "/providers/\(f.name.trimmingCharacters(in: .whitespaces))/test", id: "prov-test")
    }

    func handleProviders(_ r: Mason_V1_CommandResult) {
        switch r.id {
        case "prov-live":
            // A daemon from before the call refuses it: the cards then have no live lines.
            var opts = JSONDecodingOptions()
            opts.ignoreUnknownFields = true
            if r.ok, let v = try? Mason_V1_ProviderLiveView(jsonString: r.json, options: opts) {
                providerLive.apply(v)
                settleAfterView(usage: true, live: true)
            }
        case "prov-list":
            if r.ok, let o = (try? JSONSerialization.jsonObject(with: Data(r.json.utf8))) as? [String: Any] {
                providerPolicy = o["policy"] as? String ?? providerPolicy
            }
        case "prov-adapters":
            if r.ok { addProvider?.adapters = AdapterInfo.list(json: r.json) } else { addProvider?.refusal = r.error }
        case "prov-add", "prov-add-test":
            addProvider?.busy = false
            if r.ok {
                addProvider?.added = true
                if r.id == "prov-add-test", let n = addProvider?.name { testProvider(n) }
                else { closeAddProvider() }
            } else { addProvider?.refusal = r.error }
        case "prov-test-start":
            addProvider?.busy = false
            if r.ok { pollProviderTest() } else { addProvider?.refusal = r.error }
        case "prov-test":
            if r.ok { addProvider?.test = ProviderTestResult(json: r.json) }
        case "prov-routing-get":
            if r.ok, let o = (try? JSONSerialization.jsonObject(with: Data(r.json.utf8))) as? [String: Any],
               let m = o["routing"] as? String { providerRouting = m }
        case "prov-routing":
            if r.ok { refreshProviders() } else { providerNotice = r.error }
        case "prov-policy":
            if r.ok { refreshProviders() } else { providerNotice = r.error }
        default:
            if r.id.hasPrefix("prov-move:"), let task = UInt64(r.id.dropFirst("prov-move:".count)) {
                if r.ok { moveRefusals[task] = nil } else { moveRefusals[task] = r.error }
            } else if !r.ok { providerNotice = r.error }
        }
    }

    /// The owner's "approve protected file changes" for one task (#1714).
    public func setProtectedApproval(_ task: UInt64, on: Bool) {
        raw("POST", "/tasks/\(task)/approve-protected", json: "{\"on\":\(on)}")
    }

    public func raw(_ method: String, _ path: String, json: String = "", id: String = "") {
        command {
            if !id.isEmpty { $0.id = id }
            $0.raw = .with { $0.method = method; $0.path = path; $0.json = json }
        }
    }

    // MARK: the pipeline editor (Part 18)

    /// The project the editor is about: the one picked, else the first there is.
    public var editorProject: String { project.isEmpty ? (header?.projects.first ?? "") : project }

    public func selectStep(_ name: String) {
        editorStep = name
        subscribe?()
    }

    /// One operation on the draft, as the daemon's editor API takes it.
    public func editorOp(_ op: [String: Any]) {
        guard let data = try? JSONSerialization.data(withJSONObject: op), let text = String(data: data, encoding: .utf8) else { return }
        raw("POST", "/projects/\(editorProject)/editor/op", json: text)
    }

    /// `undo`, `redo`, `discard`, `simulate` or `apply`.
    public func editorCall(_ what: String, _ body: [String: Any] = [:]) {
        let data = (try? JSONSerialization.data(withJSONObject: body)) ?? Data("{}".utf8)
        raw("POST", "/projects/\(editorProject)/editor/\(what)", json: String(data: data, encoding: .utf8) ?? "{}")
    }

    // MARK: live progress

    public static let logKeep = 40

    /// The daemon's time now, ms since the epoch, by this device's clock and the offset.
    public func daemonNow(_ local: Date = Date()) -> UInt64 { live.daemonNow(local) }

    func anchor(daemonNow ms: UInt64, local: Date = Date()) {
        guard ms > 0 else { return }
        clockOffsetMs = Int64(ms) - Int64(local.timeIntervalSince1970 * 1000)
    }

    /// How progress messages are put off to the next frame: `flush` is run once, later, on the main actor.
    /// The app's default waits one frame (1/30 s); tests replace it to hold the model "busy".
    @ObservationIgnored public var scheduleProgressFlush: (@escaping @MainActor () -> Void) -> Void = { flush in
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.0 / 30) { MainActor.assumeIsolated { flush() } }
    }
    @ObservationIgnored private var pendingProgress: [Mason_V1_StepProgress] = []
    @ObservationIgnored private var flushScheduled = false

    // MARK: visibility (task #973)

    /// Whether the window can be seen. While it cannot, `header` and `sidebar` are held in
    /// `held*` (side effects still run), progress is held, and the subscription names only those
    /// two views. Becoming visible publishes the held values in one go and resubscribes.
    @ObservationIgnored public var visible = true {
        didSet {
            guard visible != oldValue else { return }
            if visible {
                publishHeld()
                if providerLiveFollowers > 0 { askProviderLive() }
            }
            // The daemon resends every view whole for a changed subscription, so flips are debounced:
            // only the last one in a burst resubscribes.
            resubscribeGeneration += 1
            let g = resubscribeGeneration
            scheduleResubscribe { [weak self] in
                guard let self, g == self.resubscribeGeneration else { return }
                self.subscribe?()
            }
        }
    }
    /// Runs `fire` once, about a second later, on the main actor; tests replace it to drive the debounce.
    @ObservationIgnored public var scheduleResubscribe: (@escaping @MainActor () -> Void) -> Void = { fire in
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) { MainActor.assumeIsolated { fire() } }
    }
    @ObservationIgnored private var resubscribeGeneration = 0
    @ObservationIgnored var heldHeader: HeaderView?
    @ObservationIgnored var heldSidebar: SidebarView? {
        didSet { if let heldSidebar { updateLinkSidebar(heldSidebar) } }
    }
    /// Newest progress message per task and step, held while hidden.
    @ObservationIgnored private var heldProgress: [UInt64: [String: Mason_V1_StepProgress]] = [:]
    @ObservationIgnored private var heldProgressOrder: [Mason_V1_StepProgress] = []

    /// The newest sidebar, published or held: what logic (not drawing) must read.
    var liveSidebar: SidebarView? { heldSidebar ?? sidebar }

    private func publishHeld() {
        if let h = heldHeader {
            heldHeader = nil
            if header != h {
                bannerEpoch &+= 1
                header = h
            }
        }
        if let x = heldSidebar {
            heldSidebar = nil
            if sidebarEpoch != heldSidebarEpoch { sidebarEpoch = heldSidebarEpoch }
            progress.note(ProgressStamp(welcome: heldSidebarEpoch, project: x.project))
            if sidebar != x {
                sidebarListEpoch &+= 1
                sidebar = x
            }
        }
        if !heldProgressOrder.isEmpty {
            let batch = heldProgressOrder
            heldProgressOrder = []
            heldProgress = [:]
            apply(progresses: batch)
        }
    }

    /// A progress message from the stream: held until the next frame, so a burst costs one sidebar publish.
    func enqueue(progress p: Mason_V1_StepProgress) {
        if !visible {
            holdProgress(p)
            return
        }
        pendingProgress.append(p)
        guard !flushScheduled else { return }
        flushScheduled = true
        scheduleProgressFlush { [weak self] in self?.flushProgress() }
    }

    private func holdProgress(_ p: Mason_V1_StepProgress) {
        guard p.hasProgress else {
            if p.nowMs > 0 { anchor(daemonNow: p.nowMs) }
            return
        }
        // Only the newest message for each task and step is kept.
        let step = p.progress.step
        if let old = heldProgress[p.task]?[step], let i = heldProgressOrder.firstIndex(where: { $0.task == old.task && $0.progress.step == step }) {
            heldProgressOrder.remove(at: i)
        }
        heldProgress[p.task, default: [:]][step] = p
        heldProgressOrder.append(p)
        if p.nowMs > 0 { anchor(daemonNow: p.nowMs) }
    }

    /// Apply what was held, in order, as one batch. Every other message flushes first, so order is kept.
    public func flushProgress() {
        flushScheduled = false
        guard !pendingProgress.isEmpty else { return }
        let batch = pendingProgress
        pendingProgress = []
        apply(progresses: batch)
    }

    /// A step's progress arrived without a view: put it into the task page and the rows, and follow the log.
    public func apply(progress p: Mason_V1_StepProgress, local: Date = Date()) {
        apply(progresses: [p], local: local)
    }

    /// Several progress messages at once: one write to the task page, one to the sidebar, one pass over its rows.
    func apply(progresses ps: [Mason_V1_StepProgress], local: Date = Date()) {
        if let last = ps.last(where: { $0.nowMs > 0 }) { anchor(daemonNow: last.nowMs, local: local) }
        let withCell = ps.filter { $0.hasProgress }
        guard !withCell.isEmpty else { return }
        if let d = taskDetail, d.hasRow {
            var cells = progress.detail.cells ?? d.row.progress
            var changed = false
            var lines: [String] = []
            for p in withCell where d.row.id == p.task {
                if let next = ProgressStore.merged(cells, p.progress) {
                    cells = next
                    changed = true
                }
                lines += p.log
            }
            if changed { progress.detail.cells = cells }
            appendLog(lines)
        }
        var latest: [UInt64: [Mason_V1_ProgressCell]] = [:]
        for p in withCell { latest[p.task, default: []].append(p.progress) }
        // Base cells: the live entry if there is one, else the row of the last sidebar (read, never copied).
        var base: [UInt64: [ProgressCell]] = [:]
        for id in latest.keys { if let c = progress.cells(id) { base[id] = c } }
        if base.count < latest.count, let s = liveSidebar {
            for sec in s.sections {
                for r in sec.rows where latest[r.id] != nil && base[r.id] == nil { base[r.id] = r.progress }
            }
        }
        for (id, cells) in latest {
            guard var current = base[id] else { continue }
            var hit = false
            for cell in cells {
                if let next = ProgressStore.merged(current, cell) { current = next; hit = true }
            }
            if hit { progress.entry(id).cells = current }
        }
    }

    func appendLog(_ lines: [String]) {
        guard !lines.isEmpty else { return }
        liveLog = Array((liveLog + lines).suffix(Self.logKeep))
    }

    // MARK: updates from the daemon

    public func apply(_ m: Mason_V1_ServerMessage) {
        if case .stepProgress(let p)? = m.body {
            enqueue(progress: p)
            return
        }
        flushProgress()
        switch m.body {
        case .restarting(let r)?:
            noteRestarting(r)
        case .welcome(let w)?:
            // Serving again: a restart announced before is over.
            welcomes &+= 1
            clearRestarting()
            if !connected { connected = true }
            if reconnecting { reconnecting = false }
            if refusedStatus != nil { refusedStatus = nil }
            if linkAttempt != 0 { linkAttempt = 0 }
            announcer.connectionRestored()
            if !pending.isEmpty { pending = [:] }
            if w.resume == .snapshot, lastSeq != 0 { lastSeq = 0 }
            if w.resume == .snapshot { lastViewSeq = 0 }
            if daemonVersion != w.version { daemonVersion = w.version }
            if localDaemon != w.role.isEmpty { localDaemon = w.role.isEmpty }
            // A build asked for on the connection that just went has no answer coming.
            if !monitorAsked { updating = nil }
            anchor(daemonNow: w.nowMs)
            if isOwner != w.owner { isOwner = w.owner }
            chatReconnected()
            // What is still missing is asked for again on this connection.
            awaitedSince = [:]
            noteAwaited()
            let why: String? = w.minProtocol > Self.protocolVersion
                ? "This monitor speaks protocol \(Self.protocolVersion), but the daemon needs \(w.minProtocol) or newer. Update the monitor; until then it can only look."
                : nil
            if readOnlyReason != why { readOnlyReason = why }
        case .snapshot(let s)?:
            setSeq(max(lastSeq, s.seq))
            lastViewSeq = max(lastViewSeq, s.seq)
            s.views.forEach(apply)
        case .events(let e)?:
            if let last = e.events.last?.seq { setSeq(max(lastSeq, last)) }
        case .view(let u)?:
            setSeq(max(lastSeq, u.seq))
            lastViewSeq = max(lastViewSeq, u.seq)
            apply(u.view)
        case .sessionUpdate(let u)?:
            newProjectObserve(update: u)
            if u.session == ownerSessionDialog, chatOutbox.fetching > 0 { chatOutbox.overtaken = true }
            if u.session == ownerSessionDialog, var t = ownerSession {
                let was = t.working
                let contiguous = t.apply(update: u)
                ownerSession = t
                if !contiguous { refreshOwnerSession() }
                reconcileChat(t, fetched: false)
                chatChanged(wasWorking: was)
            }
        case .result(let r)?:
            let shown: String? = r.ok ? nil : r.error
            if lastResult != shown { lastResult = shown }
            settle(result: r)
            handle(result: r)
            onResult?(r)
        default:
            break
        }
    }

    /// Chime once when a task that needs the owner appears that was not there before.
    func noteAttention(_ s: Mason_V1_SidebarView) {
        let wanting: Set<String> = ["needs_attention", "failed", "proposed"]
        let ids = Set(s.sections.filter { wanting.contains($0.state) }.flatMap { $0.rows.map(\.id) })
        defer { attentionSeen = ids }
        guard let seen = attentionSeen, !muted, !announcer.heardFromDaemon else { return }
        if !ids.subtracting(seen).isEmpty { onAttention?() }
    }

    /// The project a view was computed for, when it is one of the project-scoped views.
    static func scope(of v: Mason_V1_View) -> String? {
        switch v.body {
        case .header(let x)?: return x.project
        case .sidebar(let x)?: return x.project
        case .home(let x)?: return x.project
        case .landing(let x)?: return x.project
        case .landed(let x)?: return x.project
        case .timeline(let x)?: return x.project
        case .releases(let x)?: return x.project
        case .downloads(let x)?: return x.project
        case .taskGraph(let x)?: return x.project
        default: return nil
        }
    }

    /// Writes that carry the same value are skipped: an `@Observable` property notifies on every
    /// assignment, so an equal one would redraw every view that read it.
    private func setSeq(_ n: UInt64) { if lastSeq != n { lastSeq = n } }

    func apply(_ v: Mason_V1_View) {
        // A view computed for another filter (a rebuild that was in flight when the picker
        // changed, or one resumed after a reconnect) is dropped.
        if let p = Self.scope(of: v), p != project { return }
        switch v.body {
        case .header(let x)?:
            let firstHeader = header == nil || headerWelcome != welcomes || headerIsFresh
            headerWelcome = welcomes
            headerIsFresh = false
            if visible {
                heldHeader = nil
                if header != x {
                    if firstHeader { bannerEpoch &+= 1 }
                    header = x
                }
            } else {
                heldHeader = x
            }
            noteMonitorBuild()
        case .sidebar(let x)?:
            if !moveRefusals.isEmpty { moveRefusals = [:] }
            let firstList = sidebar == nil || sidebarListWelcome != welcomes
            sidebarListWelcome = welcomes
            progress.reset(tasks: x.sections.flatMap { $0.rows.map(\.id) })
            if visible {
                heldSidebar = nil
                if sidebarEpoch != welcomes { sidebarEpoch = welcomes }
                progress.note(ProgressStamp(welcome: welcomes, project: x.project))
                if sidebar != x {
                    if firstList { sidebarListEpoch &+= 1 }
                    sidebar = x
                }
            } else {
                heldSidebar = x
                heldSidebarEpoch = welcomes
            }
            noteAttention(x)
            settleAfterView()
        case .home(let x)?:
            if homeEpoch != welcomes { homeEpoch = welcomes }
            if home != x { home = x }
            cpu.update(x)
        case .cpuHistory(let x)?:
            cpu.update(history: x)
        case .diskHistory(let x)?:
            disk.update(history: x)
        case .taskDetail(let x)?:
            // A different task's page starts its log over; the same task's view carries the tail again.
            progress.resetDetail()
            progress.detail.note(ProgressStamp(welcome: welcomes, project: project))
            if taskDetail != x { taskDetail = x }
            var lines = x.logTail.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
            if lines.last == "" { lines.removeLast() }
            lines = Array(lines.suffix(Self.logKeep))
            if liveLog != lines { liveLog = lines }
            settleAfterView()
        case .landing(let x)?:
            if landingEpoch != welcomes { landingEpoch = welcomes }
            if landing != x { landing = x }
        case .landed(let x)?: if landed != x { landed = x }
        case .projects(let x)?:
            if projectCards != x { projectCards = x }
            settleProblems(x)
        case .timeline(let x)?: if timeline != x { timeline = x }
        case .testingPauseOptions(let x)?: noteTestingPauseOptions(x)
        case .taskGraph(let x)?:
            if taskGraphEpoch != welcomes { taskGraphEpoch = welcomes }
            if taskGraph != x { taskGraph = x }
        case .releases(let x)?:
            let firstTrains = releases == nil || releasesWelcome != welcomes
            releasesWelcome = welcomes
            if releases != x {
                if firstTrains || !visible { sidebarListEpoch &+= 1 }
                releases = x
            }
        case .downloads(let x)?:
            // Only the width and switch the page asked for; a view for another pair is dropped.
            if x.by == downloadsBy, x.other == downloadsOther, downloads != x { downloads = x }
        case .diagnosis(let x)?: noteDiagnosis(x)
        case .release(let x)?:
            // Only the build the page shows; a view for another id is dropped.
            if case .release(let id) = page, id == x.id, releaseBuild != x { releaseBuild = x }
        case .usage(let x)?:
            if usage != x { usage = x }
            settleAfterView(usage: true)
        case .editor(let x)?: if editor != x { editor = x }
        default: break
        }
        if !awaitedSince.isEmpty { noteArrived() }
    }

    static func settingsDone(_ id: String) -> String {
        switch id {
        case "notify-test": return "Test notification sent."
        case "schedule-run": return "Started."
        default: return "Saved. It applies now, with no restart."
        }
    }

    /// The `message` of a notice action's answer `{ok, message}`.
    static func noticeMessage(_ json: String) -> String {
        guard let d = json.data(using: .utf8), let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any] else { return "Done." }
        let m = o["message"] as? String ?? ""
        return m.isEmpty ? "Done." : m
    }

    func handle(result r: Mason_V1_CommandResult) {
        handleLanding(result: r)
        if r.id.hasPrefix("onb-") { handleOnboarding(r) }
        if r.id.hasPrefix("np-") { handleNewProject(result: r) }
        if r.id.hasPrefix("release-") { handleReleases(r) }
        if r.id.hasPrefix("prov-") { handleProviders(r) }
        if r.id.hasPrefix("prov-models:") || r.id.hasPrefix("act:set_tier_model:") || r.id.hasPrefix("act:set_provider_label:") { handleProviderModels(r) }
        if r.id.hasPrefix("standing-") { handleStanding(r) }
        handleReleaseCleanup(result: r)
        handleReleaseRetry(result: r)
        if r.id.hasPrefix("publish:"), r.ok { publishPreview = PublishPreview(json: r.json) }
        if r.id.hasPrefix("session:"), let task = UInt64(r.id.dropFirst("session:".count)) {
            switch OpenSession.decide(ok: r.ok, json: r.json, error: r.error) {
            case .confirm: sessionPrompt = task
            case .launch(let anyway): launchSession(task, anyway: anyway)
            case .failed(let why): sessionNotice = why
            }
        }
        handleChat(result: r)
        handleHandoff(result: r)
        handleProblems(result: r)
        handleInstructions(result: r)
        if r.id.hasPrefix("use-ssh:") {
            let project = String(r.id.dropFirst("use-ssh:".count))
            if r.ok { chooseSSHKey(project: project) } else { sshKeyProject = project; sshKeyResult = r.error }
        }
        if r.id.hasPrefix("ssh-keys:"), r.ok { sshKeys = SSHKeyList(json: r.json) }
        if r.id.hasPrefix("ssh-keys:"), !r.ok { sshKeyResult = r.error }
        if r.id.hasPrefix("ssh-key:") {
            sshKeyBusy = false
            if r.ok { sshKeyResult = "The remote accepted the key. Landing is released."; sshKeyProject = nil }
            else { sshKeyResult = r.error }
        }
        if r.id == "announce", r.ok { announcer.handle(claim: r.json) }
        if r.id == "update-daemon", !r.ok { updateError = r.error }
        if r.id == "update-monitor" {
            if r.ok { monitorAsked = true } else { monitorUpdateFailed(r.error) }
        }
        if r.id == "health", r.ok { health = HealthSnapshot(json: r.json) }
        if r.id == "introspection", r.ok { introspection = IntrospectionSnapshot(json: r.json) }
        if r.id == "settings", r.ok { settings = SettingsSnapshot(json: r.json) }
        if r.id == "lan", r.ok { lanStatus = LanStatus(json: r.json) }
        if r.id == "devices", r.ok { devices = DeviceList(json: r.json) }
        if r.id.hasPrefix("pair-allow:") {
            if r.ok {
                // The request is a doorbell: this monitor makes the code and shows the QR.
                let role = String(r.id.dropFirst("pair-allow:".count))
                pairSheetRole = role == "owner" ? "owner" : "viewer"
                issuePairCode(role: pairSheetRole ?? "viewer")
            } else { devicesNotice = r.error }
        }
        if r.id == "pair-mute" { devicesNotice = r.ok ? PairRequest.mutedNotice : r.error }
        if r.id == "pair-code" {
            if r.ok {
                pairOffer = PairOffer(json: r.json, nowMs: UInt64(Date().timeIntervalSince1970 * 1000))
                if pairOffer == nil { devicesNotice = "The daemon sent a pairing code this monitor could not read." }
            } else { devicesNotice = r.error }
        }
        if r.id.hasPrefix("device-revoke:") {
            if r.ok { devicesNotice = "Revoked."; loadDevices() } else { devicesNotice = r.error }
        }
        if r.id == "notify-settings", r.ok { notifySettings = NotifySettings(json: r.json) }
        if r.id == "remote", r.ok { remoteSettings = RemoteSettings(json: r.json) }
        if r.id == "review", r.ok { reviewSettings = ReviewSettings(json: r.json) }
        if r.id == "review-save" {
            settingsNotice = r.ok ? Self.settingsDone(r.id) : r.error
            settingsAnswers += 1
            // The answer is the review as it stands now; a refusal puts the controls back.
            if r.ok { reviewSettings = ReviewSettings(json: r.json) } else { raw("GET", "/review", id: "review") }
        }
        if r.id == "review-run" {
            settingsNotice = r.ok ? Self.settingsDone(r.id) : r.error
            if r.ok { raw("GET", "/review", id: "review") }
        }
        if r.id.hasPrefix("node-max-jobs:") || r.id.hasPrefix("node-setting:") { nodeJobsAnswered(r) }
        if r.id == "node-self", r.ok { nodeSelf = NodeSelf(json: r.json) }
        if r.id == "nodes", r.ok { nodes = NodesSnapshot(json: r.json) }
        if r.id == "node-accept" || r.id == "nodes-use" || r.id == "node-update" {
            if r.ok { loadNodes() } else { settingsNotice = r.error }
        }
        if r.id == "notice-act" {
            noticeWorking = false
            noticeResult = r.ok ? Self.noticeMessage(r.json) : r.error
        }
        if r.id == "remote-save" {
            if r.ok { settingsNotice = Self.settingsDone(r.id); raw("GET", "/remote", id: "remote") } else { settingsNotice = r.error }
        }
        if r.id == "release-trigger-preview" {
            releaseTriggerDiff = r.ok ? ReleaseSettings.diff(json: r.json) : nil
            releaseTriggerNotice = r.ok ? nil : r.error
        }
        if r.id == "release-trigger-save" {
            releaseTriggerDiff = nil
            releaseTriggerNotice = r.ok ? "Saved. The schedule reloaded." : r.error
            if r.ok { loadSettings() }
        }
        if r.id == "test-groups-save" { testGroupsAnswered(r) }
        if ["settings-save", "notify-save", "notify-test", "schedule-run"].contains(r.id) {
            settingsNotice = r.ok ? Self.settingsDone(r.id) : r.error
            settingsAnswers += 1
            if r.ok, r.id == "settings-save" || r.id == "notify-save" { loadSettings() }
        }
    }

    /// A refusal about this client itself: a missing secret, a forbidden origin, a protocol too old.
    public static func isClientRefusal(_ status: Int) -> Bool { status == 401 || status == 403 || status == 426 }

    public static let refusedText = "This monitor is too old for this daemon: update the monitor."

    /// The daemon answered and refused the upgrade: it is not down, and this does not start the daemon-down clock.
    public func refused(_ status: Int) {
        if connected { connected = false }
        if reconnecting { reconnecting = false }
        if refusedStatus != status { refusedStatus = status }
        markPendingNotSent()
        chatLinkLost()
        announcer.connectionRestored()
    }

    /// masond announced a planned restart: remember when it is due back, and hold off the
    /// daemon-down state and its speech until that time plus a margin has passed.
    public func noteRestarting(_ r: Mason_V1_Restarting, now: Date = Date()) {
        let n = RestartNotice(reason: r.reason, to: r.to, planned: TimeInterval(max(r.plannedDowntimeMs, 0)) / 1000, at: now)
        restarting = n
        announcer.holdDaemonDown(until: n.graceEnds, what: n.afterWhat)
    }

    /// A daemon is serving again (or the restart never happened): nothing is awaited.
    public func clearRestarting() {
        if restarting != nil { restarting = nil }
        announcer.holdDaemonDown(until: nil, what: "")
    }

    /// How long until the one try right when the daemon is due back; nil when none is pending.
    public func restartRetryWait(now: Date) -> TimeInterval? {
        guard let n = restarting, !connected else { return nil }
        let wait = n.expectedBack.timeIntervalSince(now)
        return wait > 0 ? wait : nil
    }

    /// The connection banner's line while a planned restart is awaited, or nil.
    public func restartBannerText(now: Date) -> String? {
        guard let n = restarting, !connected, now < n.graceEnds else { return nil }
        let what = n.what
        let left = Int(n.expectedBack.timeIntervalSince(now).rounded(.up))
        return left > 0 ? "\(what) — back in ~\(left) s" : "\(what) — taking longer than expected"
    }

    public func disconnected(now: Date = Date()) {
        if refusedStatus != nil { refusedStatus = nil }
        if connected { connected = false }
        if !reconnecting { reconnecting = true }
        markPendingNotSent()
        chatLinkLost()
        announcer.connectionLost(at: now)
    }
}

extension Double {
    func rounded(toPlaces n: Int) -> Double {
        let p = pow(10.0, Double(n))
        return (self * p).rounded() / p
    }
}

extension Mason_V1_TaskRow {
    /// How long the task has been in its state at daemon time `now` (ms): from `stateSinceMs`,
    /// or the daemon's own figure (`inStateMs`) when it did not send one.
    public func inState(now: UInt64) -> UInt64 {
        if stateSinceMs == 0 { return inStateMs }
        return now > stateSinceMs ? now - stateSinceMs : 0
    }
}

/// The search box and its three checkboxes: name, title, body.
public struct SearchState: Equatable, Sendable {
    public var text = ""
    public var inName = true
    public var inTitle = true
    public var inBody = false

    public init() {}

    public var isActive: Bool { !text.trimmingCharacters(in: .whitespaces).isEmpty }

    /// Whether the daemon must send history rows with their bodies: only while a body search runs.
    public var wantsRowBodies: Bool { inBody && isActive }

    public func matches(_ r: TaskRow) -> Bool {
        let q = text.trimmingCharacters(in: .whitespaces).lowercased()
        if q.isEmpty { return true }
        if inName && (r.project.lowercased().contains(q) || r.key.lowercased().contains(q)) { return true }
        if inTitle && r.title.lowercased().contains(q) { return true }
        if inBody && r.body.lowercased().contains(q) { return true }
        return false
    }
}

/// The Health page: resources and who holds them, from the daemon's own report.
public struct HealthSnapshot: Equatable, Sendable {
    public struct Resource: Equatable, Sendable {
        public var name: String
        public var kind: String
        public var used: Int
        public var limit: Int
    }
    public var resources: [Resource] = []
    public var waiting: [String] = []
    public var holders: [String] = []
    /// Overall CPU use now, if the daemon could read it.
    public var cpuBusy: Int? = nil
    /// A compile starts only while CPU use is below this percent.
    public var compileCpuMax: Int = 50
    /// Where the reading comes from (`mach`, `proc`, `top`, `loadavg`, `assumed-busy`); empty if not said.
    public var cpuSource: String = ""
    /// syspolicyd's CPU use and the limit on it, when the daemon gates on it.
    public var syspolicydPct: Int? = nil
    public var syspolicydMaxPct: Int = 0

    /// The syspolicyd line of the Health page's CPU section; nil with no gate.
    public var policyLine: String? { policyReadingLine(busy: syspolicydPct, max: syspolicydMaxPct) }

    /// The CPU line of the Health page.
    public var cpuLine: String {
        cpuReadingLine(busy: cpuBusy, source: cpuSource, gate: "a compile starts below \(compileCpuMax)%")
    }

    public init(json: String) {
        guard let data = json.data(using: .utf8),
              let v = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return }
        resources = (v["resources"] as? [[String: Any]] ?? []).map {
            Resource(
                name: $0["name"] as? String ?? "?",
                kind: $0["kind"] as? String ?? "?",
                used: $0["used"] as? Int ?? 0,
                limit: $0["limit"] as? Int ?? 0
            )
        }
        waiting = (v["waiting"] as? [[String: Any]] ?? []).map {
            "\($0["label"] as? String ?? "?"): \($0["explain"] as? String ?? "")"
        }
        holders = (v["holders"] as? [[String: Any]] ?? []).map { $0["label"] as? String ?? "?" }
        if let c = v["cpu"] as? [String: Any] {
            cpuBusy = c["busy_pct"] as? Int
            compileCpuMax = c["compile_max_pct"] as? Int ?? 50
            cpuSource = c["source"] as? String ?? ""
            syspolicydPct = c["syspolicyd_pct"] as? Int
            syspolicydMaxPct = c["syspolicyd_max_pct"] as? Int ?? 0
        }
    }
}

/// The Health page's introspection half (Part 14): what the detectors and the analyst found,
/// what came of the fixes, the recurring jobs, the triage review queue and the digest.
public struct IntrospectionSnapshot: Equatable, Sendable {
    public struct Finding: Equatable, Sendable {
        public var id: Int
        public var title: String
        public var metric: String
        public var task: Int
        public var verdict: String
        public var text: String
    }
    public struct Job: Equatable, Sendable {
        public var name: String
        public var kind: String
        public var runs: Int
        public var status: String
    }
    public var findings: [Finding] = []
    public var jobs: [Job] = []
    /// The daemon's lines about views that were slow to arrive; empty while there are none.
    public var slowViews: [String] = []
    public var triageOn = false
    public var triageWaiting = 0
    /// Lines of the digest, each a figure computed from recorded data.
    public var digest: [String] = []

    public init(json: String) {
        guard let d = json.data(using: .utf8),
              let v = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return }
        findings = (v["findings"] as? [[String: Any]] ?? []).map {
            Finding(
                id: $0["id"] as? Int ?? 0,
                title: $0["title"] as? String ?? "?",
                metric: $0["metric"] as? String ?? "?",
                task: $0["task"] as? Int ?? 0,
                verdict: $0["verdict"] as? String ?? "open",
                text: $0["text"] as? String ?? ""
            )
        }
        jobs = (v["schedules"] as? [[String: Any]] ?? []).map {
            Job(
                name: $0["name"] as? String ?? "?",
                kind: $0["kind"] as? String ?? "?",
                runs: $0["runs"] as? Int ?? 0,
                status: $0["last_status"] as? String ?? ""
            )
        }
        slowViews = (v["slow_views"] as? [String: Any])?["lines"] as? [String] ?? []
        let t = v["triage"] as? [String: Any] ?? [:]
        triageOn = t["enabled"] as? Bool ?? false
        triageWaiting = (t["queue"] as? [Any])?.count ?? 0
        let g = v["digest"] as? [String: Any] ?? [:]
        digest.append("Landed: \(g["landed"] as? Int ?? 0)")
        if let m = g["median_claim_to_land_ms"] as? Int {
            digest.append("Median time from claim to land: \(m / 1000) s")
        }
        if let p = g["interventions_per_landed"] as? Double {
            digest.append("Interventions per landed task: \(String(format: "%.2f", p))")
        }
        digest.append("Tokens per landed task: not recorded")
        let ex = g["exploring"] as? [String: Any] ?? [:]
        digest.append("Exploring skipped for \(ex["skipped"] as? Int ?? 0) task(s); \(ex["came_back"] as? Int ?? 0) came back")
        for (route, r) in (ex["by_route"] as? [String: Any] ?? [:]).sorted(by: { $0.key < $1.key }) {
            let r = r as? [String: Any] ?? [:]
            digest.append("  \(route): \(r["tasks"] as? Int ?? 0) task(s), \(r["came_back"] as? Int ?? 0) came back")
        }
        for f in g["forced_landings"] as? [[String: Any]] ?? [] {
            digest.append("Forced landing, task #\(f["task"] as? Int ?? 0): \(f["reason"] as? String ?? "")")
        }
    }
}

/// The daemon's answer to a publish preview: the redacted text, and what it would touch.
public struct PublishPreview: Equatable, Sendable {
    public var title = ""
    public var body = ""
    public var head = ""
    public var base = ""
    public var files: [String] = []
    public var redactions = 0
    public var blocked: String?
    public var pr: Int?

    public init(json: String) {
        guard let d = json.data(using: .utf8), let o = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return }
        title = o["title"] as? String ?? ""
        body = o["body"] as? String ?? ""
        head = o["head"] as? String ?? ""
        base = o["base"] as? String ?? ""
        files = o["files"] as? [String] ?? []
        redactions = o["redactions"] as? Int ?? 0
        blocked = o["blocked"] as? String
        pr = o["pr"] as? Int
    }
}

/// The keys the daemon offers for a project's remote.
public struct SSHKeyList: Equatable, Sendable {
    public struct Key: Equatable, Sendable, Identifiable {
        public var id: String { path.isEmpty ? fingerprint : path }
        public var path = ""
        public var fingerprint = ""
        public var comment = ""
        public var inAgent = false
        public var encrypted = false
        public var onOwnerAccount = false
        public var seenAs: String?
        /// A key with no file cannot be named to ssh: only the agent has it.
        public var usable: Bool { !path.isEmpty }
    }
    public var keys: [Key] = []
    /// The daemon's host: where the passphrase dialog appears.
    public var host = ""

    public init(json: String) {
        guard let d = json.data(using: .utf8), let o = try? JSONSerialization.jsonObject(with: d) as? [String: Any] else { return }
        host = o["host"] as? String ?? ""
        keys = (o["keys"] as? [[String: Any]] ?? []).map { k in
            var x = Key()
            x.path = k["path"] as? String ?? ""
            x.fingerprint = k["fingerprint"] as? String ?? ""
            x.comment = k["comment"] as? String ?? ""
            x.inAgent = k["in_agent"] as? Bool ?? false
            x.encrypted = k["encrypted"] as? Bool ?? false
            x.onOwnerAccount = k["on_owner_account"] as? Bool ?? false
            x.seenAs = k["seen_as"] as? String
            return x
        }
    }
}

final class MuteBox { var value = false }

/// masond's announcement that it is restarting on purpose, as the monitor keeps it.
public struct RestartNotice: Equatable, Sendable {
    /// `update`, `restart` or `stop`.
    public var reason: String
    /// The new build's hash for an update; may be empty.
    public var to: String
    public var received: Date
    public var planned: TimeInterval

    public init(reason: String, to: String, planned: TimeInterval, at: Date) {
        self.reason = reason
        self.to = to
        self.planned = planned
        self.received = at
    }

    /// When the daemon is due back, by this monitor's clock (the daemon's may differ).
    public var expectedBack: Date { received.addingTimeInterval(planned) }
    /// The margin after the due time: half the planned downtime, at least 15 s.
    public var grace: TimeInterval { max(15, planned / 2) }
    public var graceEnds: Date { expectedBack.addingTimeInterval(grace) }

    /// "masond restarting (update to 1a2b3c4)".
    public var what: String {
        guard reason == "update" else { return "masond restarting" }
        return to.isEmpty ? "masond restarting (update)" : "masond restarting (update to \(String(to.prefix(7))))"
    }

    /// "did not come back after the update" (or "the restart").
    public var afterWhat: String { "did not come back after the \(reason == "update" ? "update" : "restart")" }
}
