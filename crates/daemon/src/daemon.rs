// SPDX-License-Identifier: GPL-3.0-or-later

//! The orchestrator. Events go in the log; the effects the reducer asks for
//! are carried out here on worker threads, and what they find comes back as
//! new events. The same code path runs at startup (to resume what was in
//! flight) and after every event.

use crate::config::{load_projects, DaemonConfig, ProjectCfg};
use crate::crash::Crash;
use crate::pool::Pool;
use mason_core::*;
use mason_store::{Appended, Store, StoreError};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// An agent past its silence alert limit.
#[derive(Clone, Debug)]
pub struct SilentAgent {
    pub task: u64,
    pub step: String,
    pub silent_ms: u64,
}

/// How long admission waits for the first definitions pass before going ahead without it.
/// The directory under the data dir that records, one small file per task, the account the
/// provider proxy chose (task 1641). A file, not a store row: no migration, and a task override
/// would be read as a step setting.
const CHOSEN_ACCOUNT_DIR: &str = "task-accounts";
/// How many recent task starts the routing share counts (task 2192).
const RECENT_STARTS: usize = 20;

const DEFS_FIRST_PASS_WAIT: Duration = Duration::from_secs(30);

pub struct Daemon {
    pub cfg: DaemonConfig,
    /// The release runner's owner commands: shared locks, the last attempt per train.
    pub release_cmds: crate::releases::commands::Service,
    pub store: Store,
    /// Per step run and suite (`<id prefix>-<suite>`): how many reruns this process made, and
    /// whether it looked for those of an earlier process.
    pub(crate) reruns: Mutex<std::collections::HashMap<String, (u32, bool)>>,
    /// `known_red_max` of each project as the last pass read it (per daemon, not per process).
    pub(crate) known_red_max: Mutex<BTreeMap<String, usize>>,
    /// `ledger_rerun_grace` of each project as the last pass read it, in ms.
    pub(crate) known_red_grace: Mutex<BTreeMap<String, u64>>,
    /// The `~ledger` re-runs this daemon started.
    pub(crate) ledger_reruns: crate::suites::LedgerReruns,
    /// What this daemon's debt settling need not look at again yet.
    pub(crate) settle_seen: crate::suites::SettleSeen,
    /// The answers `mason report` and `mason digest` are served from (F2).
    pub report_rollup: Arc<crate::report::Rollup>,
    /// `[order] unblock_credit_s` in ms (0: off), read at start.
    unblock_credit_ms: u64,
    /// `[owner_action] close_grace_s` in ms, read at start (#2328).
    pub(crate) owner_close_grace_ms: u64,
    /// When the owner last ticked an item of each owner-action task (ms), for the close grace.
    /// Not kept across a restart: the grace then starts when the re-check first sees it.
    pub(crate) owner_tick_at: Mutex<HashMap<TaskId, u64>>,
    /// A fixed "now" in ms for tests (0: the real clock); see [`Daemon::clock_ms`].
    clock_override_ms: AtomicU64,
    /// The clock events are stamped from (task 2406).
    pub clock: crate::clock::Clock,
    pub disk_sizes: Arc<crate::disk::Sizes>,
    /// The measured sizes of the pipeline's worktrees (s1145).
    pub worktree_sizes: crate::worktrees::Sizes,
    /// By numeric id; the project's string id is `ProjectCfg::id`. Each entry is
    /// leaked (a reload of a registration file replaces it with a new one), so a
    /// borrow stays valid while a later reload swaps the entry: the few KB left
    /// behind per reload are the price of not threading a guard through every reader.
    pub(crate) registry: std::sync::RwLock<BTreeMap<ProjectId, &'static ProjectCfg>>,
    /// The LLM provider accounts, in providers.toml order.
    pub accounts: crate::providers::Accounts,
    /// The last `mason provider test` per account, started over the API (task 1647).
    pub provider_tests: Mutex<std::collections::HashMap<String, crate::provider_api::TestRun>>,
    /// What the local model accounts' servers do now (task 4743); in memory only.
    pub local_live: crate::locallive::Live,
    /// The local model servers the owner stops and starts (task 4779).
    pub model_servers: crate::localservice::Servers,
    /// Blocking work for the async layer (the store, git).
    pub pool: Pool,
    /// View computation and event reads for the screens, apart from `pool` so
    /// that work waiting on git or a repository lock cannot starve them.
    pub view_pool: Pool,
    pub crash: Crash,
    pub started: Instant,
    pub started_ms: u64,
    jobs: Mutex<HashMap<StepRunId, TaskId>>,
    emit_lock: Mutex<()>,
    /// Release accounting snapshots (#1686), recomputed off the emit path.
    release_accounts: crate::releases::accounting::Accounts,
    admitting: AtomicBool,
    admit_again: AtomicBool,
    /// When each queued task was first held back for a shared file (s398); the hold's clock.
    pub(crate) file_held: Mutex<HashMap<TaskId, Instant>>,
    /// The files each in-flight task's branch changes, as last read from git, and when
    /// (`file_hold::BRANCH_FILES_FOR`): every queued task asks about every in-flight one.
    pub(crate) branch_files: Mutex<HashMap<TaskId, crate::file_hold::BranchFiles>>,
    /// The last look at whether a waiting question's branch moved (task 4638).
    pub(crate) moved_cards: Mutex<crate::movedcard::Cache>,
    /// The projects whose agent CLI cannot be started (see `agentbin`).
    pub(crate) agent_holds: crate::agentbin::Holds,
    /// GitHub remotes switched by the owner, awaiting a successful SSH probe.
    pub(crate) pending_ssh: Mutex<std::collections::HashSet<String>>,
    /// What the extensions' notices last said (see `notices`).
    pub(crate) notices: crate::notices::Notices,
    /// The testing-pause suggestion's episodes (#2817).
    pub(crate) pause_suggest: crate::testing_pause_suggest::Suggest,
    /// The known-red filers' storm brake and attention lines (task 2358).
    pub(crate) filer: crate::basecheck::FilerState,
    /// Tasks whose agent gave its session back to wait on a `run_check` (#765).
    pub(crate) parked: Mutex<std::collections::HashSet<TaskId>>,
    /// When each agent was last parked on a check, epoch ms (#1526).
    pub(crate) parked_at: Mutex<std::collections::HashMap<TaskId, u64>>,
    /// What the last owner-action re-check listed per project and scope (names only), so a
    /// task view never calls GitHub (#2249).
    pub(crate) secret_presence: crate::owneraction::PresenceCache,
    /// Held while the release secrets checklist is judged and filed, so it is filed once.
    pub(crate) secret_filing: Mutex<()>,
    /// Step runs this process resumed after a restart, with when `recover` started them. An
    /// agent step among them serves its contract socket before it waits for an LLM session
    /// (#2086); the entry ends with the run's job.
    pub(crate) recovered: Mutex<std::collections::HashMap<StepRunId, std::time::Instant>>,
    /// The account the provider proxy chose for each task (`None`: not chosen, the project's
    /// account stands); the store's task override `account` is the record (task 1641).
    pub(crate) task_accts: Mutex<std::collections::HashMap<TaskId, Option<String>>>,
    /// The daemon-wide spend policy of the provider proxy (task 1642).
    pub(crate) llm_policy: Mutex<crate::proxy::Policy>,
    /// The daemon-wide routing mode of the provider proxy (task 2192).
    pub(crate) llm_routing: Mutex<crate::proxy::Routing>,
    /// The accounts of the last task starts, oldest first, for the routing share (task 2192);
    /// rebuilt from the chosen-account files on first use after a restart.
    pub(crate) recent_starts: Mutex<Option<std::collections::VecDeque<String>>>,
    /// Open "billing extra while another account is free" alerts (task 2192).
    pub(crate) routing_alerts: Mutex<crate::proxy::ExtraAlerts>,
    /// Windows of each account for routing, with the second they were read.
    pub(crate) routing_windows: Mutex<(
        u64,
        std::collections::HashMap<String, Vec<crate::proxy::WindowLoad>>,
    )>,
    /// Agents coming back from a check wait here to be let in a few at a time (#1526).
    pub(crate) resume_gate: Mutex<crate::pacing::ResumeGate>,
    /// The checks and test-step suites running now, which a takeover waits for (#1329).
    pub live: crate::livework::Live,
    fetch_locks: Mutex<HashMap<PathBuf, Arc<Mutex<Option<std::time::Instant>>>>>,
    /// Per project: when its fetches began failing (ms) and the last error. A success removes it.
    fetch_failures: Mutex<HashMap<ProjectId, (u64, String)>>,
    /// The network failures met lately, for the one "network outage" alert (#1185).
    pub net: crate::net::Outages,
    repo_locks: Mutex<HashMap<PathBuf, RepoLock>>,
    /// When the definitions thread last finished a pass (ms; the start time before the first).
    pub(crate) defs_pass_ended_ms: AtomicU64,
    /// The definitions thread has finished its first pass, which fetches. Until then a
    /// project's own definition may be unknown (startup reads only what was already fetched),
    /// so nothing new is admitted under the built-in one by mistake.
    pub(crate) defs_ready: AtomicBool,
    stalls: AtomicU64,
    /// Agents that are silent past their alert limit: run -> (task, step, silent since, ms).
    pub(crate) silent: Mutex<HashMap<u64, SilentAgent>>,
    /// The second develop attempt that runs beside a task's first (task 3795), by task.
    pub(crate) second_attempts: Mutex<HashMap<u64, crate::attempts::Live>>,
    worst_stall_ms: AtomicU64,
    /// The last work marked on the loop, and the worst stall since the last health check with
    /// the label it saw.
    work_label: Mutex<WorkMark>,
    late_window: Mutex<LateWindow>,
    /// The labels marked since the watchdog last went to sleep, with the marking thread.
    marked: Mutex<Vec<(&'static str, std::thread::ThreadId)>>,
    /// Labelled polls long enough to be a stall, until one is recorded (`loop_label.rs`).
    pub(crate) slow_polls: crate::loop_label::SlowPolls,
    /// When the last stall of alert size ended (ms since epoch; 0: none) and how long it was.
    last_big_stall_at: AtomicU64,
    last_big_stall_ms: AtomicU64,
    pub(crate) sweep: Mutex<crate::sweep::SweepState>,
    /// Step hosts this daemon has asked to stop, so the sweep does not call a stop in flight an orphan.
    pub stop_log: Mutex<crate::sweep::StopLog>,
    /// The runs in progress after their batch landed, so the sweep does not stop their hosts.
    pub after_landing: crate::sweep::AfterLanding,
    /// Step hosts whose process tree the stall watcher owns (so the compile-slot idle
    /// stop leaves them alone), and what it has done so far.
    pub watched: Mutex<std::collections::HashSet<String>>,
    /// Which command hosts' processes used CPU lately, for the restart guard (`hung.rs`).
    pub host_cpu: crate::hung::HostCpu,
    pub stall_conts: AtomicU64,
    /// The heat shed: what it holds stopped, and why (`shed.rs`).
    pub shed: crate::shed::Shed,
    /// The memory guard: what it holds, and what was stopped lately (`memguard.rs`).
    pub memguard: crate::memguard::Memguard,
    pub stall_kills: AtomicU64,
    /// What each `mason run` request asked for, by lease id, while it is open: under
    /// `[nodes] coordinator_only` a waiting one that needs a class with limit 0 is refused on
    /// its next poll (#2198).
    pub lease_uses: Mutex<HashMap<u64, BTreeMap<String, u32>>>,
    /// Readings where a silent tree was spared because a member waits on a lease.
    pub stall_spared: AtomicU64,
    /// Monitor sessions closed because the client stopped reading its socket.
    pub ws_slow_closed: AtomicU64,
    /// Views that took long to reach a monitor, and the hour's view times (s4251).
    pub slow_views: crate::slow_views::SlowViews,
    pub(crate) defs: crate::defs::Defs,
    pub broker: Arc<crate::sched::Broker>,
    /// Appended event sequence numbers, for the clients' sockets.
    pub bus: tokio::sync::broadcast::Sender<u64>,
    /// The live progress records of running steps, and their changes for the sockets.
    pub(crate) progress: crate::progress::Book,
    pub progress_bus: tokio::sync::broadcast::Sender<crate::progress::Update>,
    /// A planned restart, for every socket to pass on (task 2987); each session that has sent
    /// the frame counts itself in `restart_acks`.
    pub restart_bus: tokio::sync::broadcast::Sender<Arc<crate::restart_notice::Notice>>,
    pub restart_acks: std::sync::atomic::AtomicUsize,
    /// `--demo`: plays a scripted scenario; runs no work.
    pub demo: bool,
    pub(crate) demo_pos: Mutex<usize>,
    pub landing: Arc<crate::landing::Landing>,
    /// `mason push` requests (#4316).
    pub pushes: crate::push::Jobs,
    pub(crate) tracker: Arc<crate::tracker::Hub>,
    pub update_status: Mutex<crate::update::Status>,
    /// The tasks a current health `stuck` finding names, with its summary: kept by the health
    /// loop so the task graph (#2091) colours them without judging again.
    pub health_stuck: Mutex<std::collections::BTreeMap<u64, String>>,
    /// The owner chose "Update now" while a takeover waits for landing batches.
    pub update_now: AtomicBool,
    /// A newer update request offered while a built update waits for landing batches: it
    /// replaces the waiting one (#3033). Latest wins.
    pub update_replace: Mutex<Option<crate::update::Request>>,
    /// What the last look at the update channel found.
    pub update_check: Mutex<crate::update::Check>,
    /// An automatic update held for the gap: `(waiting since, next window)`, both in ms.
    pub update_held: Mutex<Option<(u64, u64)>>,
    /// What the automatic updater holds: the update that waits, and what it found (#1082).
    pub update_plan: Mutex<crate::update_plan::PlanState>,
    /// The monitors connected now, for the lockout warning of an update (#2547).
    pub monitors: crate::monitor_lockout::Registry,
    /// A newer build was found while a planned update waits for landing batches: let it go.
    /// One debt payment at a time in this daemon (a full run of the skipped suites on the base
    /// tip; a burst of them at once hung the machine). Per daemon, so test worlds sharing a
    /// process do not wait on each other.
    pub(crate) paying: Mutex<()>,
    /// The idle debt pass is running.
    pub(crate) idle_run: AtomicBool,
    /// New greens were recorded: the debt-settle loop looks at the open debts (s2700).
    pub(crate) debt_settle_wake: AtomicBool,
    /// Debts a landing asked to have paid, paid one at a time by the `debt-pay` loop.
    pub debt_pay_queue: crate::suites::PayQueue,
    /// The daemon is stopping: waits that would never be serviced end.
    pub(crate) shutdown: Arc<crate::bg::Shutdown>,
    /// One fetch into the source mirror at a time.
    pub update_fetch: Mutex<()>,
    /// The cancellers of the owner-session turns in flight, by session id (s364).
    pub owner_turns: Mutex<std::collections::HashMap<u64, mason_adapter_api::Canceller>>,
    /// The text each owner session's agent is writing now, not stored (task 1620).
    pub owner_partial: Mutex<std::collections::HashMap<u64, String>>,
    /// Owner sessions whose turn the owner asked to stop.
    pub owner_stops: Mutex<std::collections::HashSet<u64>>,
    /// Owner chat changes, for the clients' sockets that subscribed to a session.
    pub session_bus: tokio::sync::broadcast::Sender<Arc<crate::usersession::SessionPush>>,
    /// Monitor builds, by kind.
    pub monitor_builds: Mutex<std::collections::HashMap<String, crate::update::MonitorState>>,
    pub(crate) drafts: crate::editor::Drafts,
    /// The one probe session per held account (see `holds`).
    pub probes: crate::holds::Probes,
    /// Sessions waiting at a provider limit, and a request to move them (task 1645).
    pub provider_waits: crate::moves::Waits,
    /// The open waits of the step runs, per suite (#4272).
    pub(crate) step_waits: crate::stepwait::Book,
    /// What checks do outside the broker (#4812).
    pub(crate) check_trace: Arc<crate::checktrace::Book>,
    /// When each project's `max_in_flight` first held a queued task (#1715).
    pub(crate) cap_held_since: Mutex<HashMap<ProjectId, u64>>,
    pub intro: crate::introspect::Runtime,
    pub(crate) notify: crate::notify::Runtime,
    pub lan: crate::lan::LanState,
    /// This daemon as a node: its listener, its coordinators, their settings.
    pub node: crate::node_serve::NodeState,
    /// This daemon as a coordinator: the nodes it found and the answers of its polls.
    pub nodes: crate::nodes::Nodes,
    /// Simulators, emulators and phones, leased by capability (Stage 25).
    pub targets: crate::targets::Targets,
    /// Each task's share of the machine's CPU, as the sampling thread last read it.
    cpu_reading: std::sync::RwLock<Arc<crate::cputasks::Reading>>,
    /// The readings over the last 24 hours, for the monitors' graph (the minute buckets are saved to `cpu-history.txt`, decision 0465).
    cpu_history: std::sync::Mutex<crate::cpuhistory::CpuRing>,
    /// Free space per volume over the last 24 hours (the minute buckets are saved to `disk-history.txt`).
    disk_history: std::sync::Mutex<crate::diskhistory::DiskRing>,
}

fn kind_name(k: &EventKind) -> String {
    format!("{k:?}")
        .split([' ', '{', '('])
        .next()
        .unwrap_or("?")
        .to_string()
}

/// The start of the error `Daemon::start` returns when the database is from a newer build.
pub const NEWER_SCHEMA: &str = "newer database schema: ";

/// The exit status of a daemon that refused a database from a newer build (EX_CONFIG).
pub const INCOMPATIBLE_EXIT: i32 = 78;

impl Drop for Daemon {
    fn drop(&mut self) {
        self.shut_down();
    }
}

impl Daemon {
    /// Open the store, register the configured projects, resume whatever was
    /// in flight when the last daemon died, and start the reconcile sweep.
    pub fn start(cfg: DaemonConfig) -> Result<Arc<Daemon>, String> {
        Self::start_inner(cfg, false)
    }

    /// A daemon that plays a scripted scenario (`--demo`): no projects, no
    /// agents, no git. The events are the real kinds, so the views, the
    /// protocol and the commands are the real ones.
    pub fn start_demo(cfg: DaemonConfig) -> Result<Arc<Daemon>, String> {
        Self::start_inner(cfg, true)
    }

    fn start_inner(cfg: DaemonConfig, demo: bool) -> Result<Arc<Daemon>, String> {
        for d in [
            cfg.hosts_dir(),
            cfg.sockets_dir(),
            cfg.worktrees_dir(),
            cfg.landing_dir(),
            cfg.agent_state_dir(),
            cfg.data_dir.join("t"),
        ] {
            std::fs::create_dir_all(&d)
                .map_err(|e| format!("cannot create {}: {e}", d.display()))?;
        }
        crate::contract_token::private_dir(&cfg.sockets_dir())
            .map_err(|e| format!("cannot secure {}: {e}", cfg.sockets_dir().display()))?;
        crate::hostloss::note_daemon_start(&cfg.hosts_dir(), now_ms());
        let configured = if demo {
            vec![]
        } else {
            load_projects(&cfg.config_dir).map_err(|e| e.join("\n"))?
        };
        let store = Store::open(cfg.store_path()).map_err(|e| match e {
            // Not a crash: the loader tells it apart by the prefix (#2376).
            mason_store::StoreError::NewerSchema { .. } => format!("{NEWER_SCHEMA}{e}"),
            e => format!("cannot open the store: {e}"),
        })?;
        // A test world's store is thrown away with it; no production build reads either setting.
        if crate::testcfg::ENABLED
            && (cfg.relaxed_store_sync
                || crate::testcfg::get("store_sync").as_deref() == Some("off"))
        {
            store.relax_durability().map_err(|e| e.to_string())?;
        }
        crate::update::reached(crate::update::Milestone::StoreOpen);

        // Give each configured project a stable numeric id, registering new ones.
        let world = store.world().map_err(|e| e.to_string())?;
        let clock = crate::clock::Clock::new(now_ms(), world.now.0);
        let mut next = world
            .projects
            .keys()
            .map(|p| p.0)
            .max()
            .map_or(1, |m| m + 1);
        let mut projects = BTreeMap::new();
        for p in configured {
            let existing = world
                .projects
                .values()
                .find(|x| x.name == p.id)
                .map(|x| x.id);
            let id = match existing {
                Some(id) => id,
                None => {
                    let id = ProjectId(next);
                    next += 1;
                    store
                        .append(Event {
                            at: Timestamp(clock.stamp()),
                            kind: EventKind::ProjectRegistered {
                                project: id,
                                name: p.id.clone(),
                            },
                        })
                        .map_err(|e| e.to_string())?;
                    id
                }
            };
            projects.insert(id, p);
        }

        let rcfg = crate::sched::load_resource_cfg(&cfg.config_dir)?;
        // Only a file that says so: a test's daemon must not undo another's in its process.
        if rcfg.step_limit_mb.is_some() {
            mason_step_host::memory::set_machine_limit(rcfg.step_limit_mb);
        }
        // the test config key `cpu_file` names a file holding the percentage: how tests and the
        // exit scripts drive the compile gate without load.
        let cpu: Arc<dyn crate::cpu::CpuSource> = match (&cfg.cpu, crate::testcfg::path("cpu_file"))
        {
            (Some(c), _) => c.clone(),
            (None, Some(f)) => Arc::new(crate::cpu::FileCpu(f)),
            // The demo shows the same thing every run: the conformance check compares two
            // demo daemons' views, and the machine's own reading differed between them.
            (None, None) if demo => crate::cpu::FakeCpu::new(20),
            (None, None) => crate::cpu::Sampler::start(),
        };
        let accounts = if demo {
            crate::demo::accounts()
        } else {
            crate::providers::load(&cfg.config_dir)?
        };
        crate::providers::check_llm_conflict(&accounts, &rcfg.llm)?;
        // the test config key `disk_file` names a file holding the free gigabytes: how tests and the exit
        // scripts drive the disk floor without touching the real disk.
        let disk: Arc<dyn crate::disk::DiskSource> =
            match (&cfg.disk, crate::testcfg::path("disk_file")) {
                (Some(s), _) => s.clone(),
                (None, Some(f)) => Arc::new(crate::disk::FileDisk(f)),
                (None, None) => Arc::new(crate::disk::Statvfs),
            };
        let disk_every = crate::testcfg::num::<u64>("disk_every_ms")
            .map_or(cfg.disk_every, Duration::from_millis);
        let broker = crate::sched::Broker::new(
            cfg.data_dir.join("locks"),
            cfg.data_dir.join("limits.kv"),
            &rcfg,
            cfg.max_concurrent as u32,
            cpu,
            &accounts,
        )?;
        // The runner units kept for landing, before anything is adopted or granted.
        broker.set_landing_units(landing_units_of(projects.values()));
        {
            let n = crate::config::load_nodes(&cfg.config_dir).unwrap_or_default();
            broker.set_reserve_policy(crate::sched::ReservePolicy {
                cap: n.reserve_max_units,
                landing_ms: n.landing_lookahead_s * 1000,
                release_ms: n.release_lookahead_s * 1000,
            });
        }
        // Lease ids carry this boot's number, so a client of an earlier daemon can neither
        // release nor collide with a lease of this one (decision 2570).
        let epoch = next_lease_epoch(&cfg.data_dir.join("lease-epoch"))?;
        broker.set_epoch(epoch);
        broker.sweep_lease_markers(epoch);
        // Commands that kept running under their step hosts while the last daemon was away
        // hold slots the old daemon's kernel locks no longer show (s589): they are counted
        // (`adopt_hosts_with`, below, once the device locks exist) before anything is granted.
        // So do the GitHub runs a record says are still going (#700).
        broker.adopt_remote(&crate::remote::running_holds(&crate::remote::holds_dir(
            &cfg.hosts_dir(),
        )));
        // The volumes that matter: the data directory, the caches, the projects and their
        // worktrees (one function, so the floor, the stall prober and the history agree).
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let disk_paths: Vec<PathBuf> = crate::disk::relevant_paths(&cfg, projects.values(), &home)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        let history_disk = disk.clone();
        let sample_disk = cfg.disk.is_none();
        // A daemon whose CPU reading is injected is a test's: like the sampler, the
        // disk probe would add one set of threads per daemon, to no use.
        let measures_machine = cfg.cpu.is_none() && crate::testcfg::path("cpu_file").is_none();
        // Tracked so a test can see that these end with their daemon.
        let shutdown = Arc::new(crate::bg::Shutdown::default());
        // Started even when the gate is off, so the owner can turn it on while masond runs.
        if measures_machine {
            broker.set_stall(
                crate::stall::Prober::start(disk_paths.clone()),
                rcfg.disk_stall_ms,
            );
            let policy =
                crate::policyd::Sampler::start(&cfg.data_dir, rcfg.syspolicyd_max_pct, |t| {
                    shutdown.track(t)
                });
            broker.set_policy(policy, rcfg.syspolicyd_max_pct);
            broker.set_thermal(
                crate::thermal::Sampler::start(|t| shutdown.track(t)),
                rcfg.thermal_min_pct,
            );
        }
        broker.set_disk(disk, disk_paths, rcfg.disk_floor_gb, disk_every);
        let targets = crate::targets::Targets::new(
            crate::config::load_targets(&cfg.config_dir)?,
            &cfg.data_dir.join("locks"),
        )?;
        // The devices those commands are on are locked again: the old daemon's flocks went
        // with it, and nobody else may be given the device while its command runs (#2399).
        broker.adopt_hosts_with(
            &crate::hostholds::running_holds(&cfg.hosts_dir()),
            Some(targets.leases()),
        );
        let registry: BTreeMap<ProjectId, &'static ProjectCfg> = projects
            .into_iter()
            .map(|(k, v)| (k, &*Box::leak(Box::new(v))))
            .collect();
        crate::ssh_keys::apply_registrations(&cfg.data_dir, registry.values().copied());
        let d = Arc::new(Daemon {
            report_rollup: Default::default(),
            store,
            known_red_max: Mutex::default(),
            known_red_grace: Mutex::default(),
            ledger_reruns: Mutex::default(),
            settle_seen: Mutex::default(),
            registry: std::sync::RwLock::new(registry),
            pool: Pool::with_workers("blocking", 4, 64, |t| shutdown.track(t)),
            // The view threads read through connections kept for them (s4226).
            view_pool: Pool::with_start(
                "views",
                4,
                64,
                mason_store::mark_thread_interactive,
                |t| shutdown.track(t),
            ),
            crash: Crash::from_env(),
            started: Instant::now(),
            started_ms: now_ms(),
            jobs: Mutex::default(),
            emit_lock: Mutex::default(),
            release_accounts: Default::default(),
            admitting: AtomicBool::new(false),
            admit_again: AtomicBool::new(false),
            file_held: Mutex::default(),
            branch_files: Mutex::default(),
            moved_cards: Mutex::default(),
            agent_holds: Default::default(),
            pending_ssh: Default::default(),
            notices: Default::default(),
            pause_suggest: Default::default(),
            filer: Default::default(),
            parked: Mutex::default(),
            parked_at: Mutex::default(),
            secret_presence: Default::default(),
            secret_filing: Mutex::default(),
            recovered: Mutex::default(),
            task_accts: Mutex::default(),
            llm_policy: Mutex::new(crate::llmpolicy::initial(&cfg)),
            llm_routing: Mutex::new(crate::llmpolicy::initial_routing(&cfg)),
            recent_starts: Mutex::new(None),
            routing_alerts: Mutex::new(Default::default()),
            routing_windows: Mutex::new((0, Default::default())),
            resume_gate: Mutex::default(),
            live: Default::default(),
            repo_locks: Mutex::default(),
            fetch_locks: Mutex::default(),
            fetch_failures: Mutex::default(),
            net: Default::default(),
            defs_pass_ended_ms: AtomicU64::new(now_ms()),
            defs_ready: AtomicBool::new(false),
            stalls: AtomicU64::new(0),
            silent: Mutex::default(),
            second_attempts: Mutex::default(),
            unblock_credit_ms: rcfg.unblock_credit_s.saturating_mul(1000),
            owner_close_grace_ms: rcfg.owner_close_grace_s.saturating_mul(1000),
            owner_tick_at: Mutex::default(),
            clock_override_ms: AtomicU64::new(0),
            clock,
            disk_sizes: Default::default(),
            worktree_sizes: Default::default(),
            worst_stall_ms: AtomicU64::new(0),
            work_label: Mutex::new(WorkMark {
                label: "none",
                thread: std::thread::current().id(),
                at: Instant::now(),
            }),
            late_window: Mutex::default(),
            marked: Mutex::default(),
            slow_polls: Default::default(),
            last_big_stall_at: AtomicU64::new(0),
            last_big_stall_ms: AtomicU64::new(0),
            sweep: Mutex::default(),
            stop_log: Mutex::default(),
            after_landing: Default::default(),
            watched: Mutex::default(),
            host_cpu: Default::default(),
            stall_conts: AtomicU64::new(0),
            shed: Default::default(),
            memguard: Default::default(),
            stall_kills: AtomicU64::new(0),
            lease_uses: Mutex::default(),
            stall_spared: AtomicU64::new(0),
            ws_slow_closed: AtomicU64::new(0),
            slow_views: Default::default(),
            defs: crate::defs::Defs::default(),
            broker,
            accounts: crate::providers::Accounts::new(accounts),
            provider_tests: Default::default(),
            local_live: Default::default(),
            model_servers: Default::default(),
            bus: tokio::sync::broadcast::channel(1024).0,
            progress: Default::default(),
            progress_bus: tokio::sync::broadcast::channel(1024).0,
            restart_bus: tokio::sync::broadcast::channel(4).0,
            restart_acks: std::sync::atomic::AtomicUsize::new(0),
            demo,
            demo_pos: Mutex::new(0),
            landing: Default::default(),
            pushes: Default::default(),
            release_cmds: Default::default(),
            reruns: Default::default(),
            tracker: Default::default(),
            drafts: Default::default(),
            probes: Default::default(),
            provider_waits: Default::default(),
            step_waits: Default::default(),
            check_trace: Default::default(),
            cap_held_since: Default::default(),
            intro: Default::default(),
            notify: Default::default(),
            lan: crate::lan::LanState::new(),
            node: crate::node_serve::NodeState::new(&cfg.data_dir),
            nodes: crate::nodes::Nodes::new(),
            targets,
            cpu_reading: std::sync::RwLock::new(Arc::new(crate::cputasks::Reading::none())),
            disk_history: std::sync::Mutex::new(crate::diskhistory::DiskRing::load(
                &cfg.data_dir.join(crate::diskhistory::FILE),
                now_ms(),
            )),
            cpu_history: std::sync::Mutex::new(crate::cpuhistory::CpuRing::load(
                &cfg.data_dir.join(crate::cpuhistory::FILE),
                now_ms(),
            )),
            health_stuck: Mutex::default(),
            update_status: Mutex::new(crate::update::Status {
                phase: "idle".into(),
                ..Default::default()
            }),
            update_now: AtomicBool::new(false),
            update_replace: Mutex::new(None),
            paying: Mutex::new(()),
            idle_run: AtomicBool::new(false),
            debt_settle_wake: AtomicBool::new(false),
            debt_pay_queue: Default::default(),
            shutdown,
            update_check: Default::default(),
            update_held: Default::default(),
            update_plan: Default::default(),
            monitors: Default::default(),
            update_fetch: Mutex::new(()),
            owner_turns: Default::default(),
            owner_partial: Default::default(),
            owner_stops: Default::default(),
            session_bus: tokio::sync::broadcast::channel(256).0,
            monitor_builds: Default::default(),
            cfg,
        });
        if demo {
            crate::demo::seed_usage(&d);
        } else {
            d.load_definitions();
            crate::baselift::drop_github_only_reds(&d);
            crate::baselift::drop_extension_parser_reds(&d);
            crate::targets::spawn(&d);
            if !d.cfg.no_update_checker {
                crate::update::spawn_checker(&d);
            }
            d.progress_cleanup();
            // Before anything is claimed or launched, so every event of this run is exported.
            crate::telemetry::spawn(&d);
            crate::agentbin::check_all(&d);
            // A test's daemon measures nothing of the machine, so it does neither.
            if measures_machine {
                // Paused before any work is recovered, if the Mac has just reset itself.
                crate::reboot::on_start(&d);
                // Record a reboot that left masond down, then keep the liveness beat.
                crate::downtime::on_start(&d);
                crate::downtime::spawn(&d);
                // Continue what an earlier daemon left stopped for heat, then watch the heat.
                crate::shed::spawn(&d);
                crate::memguard::spawn(&d);
            }
            d.recover();
            crate::update::reached(crate::update::Milestone::Recovered);
            // Posts a restart cut off (task 2406).
            crate::announce::start_pass(&d);
            // Recovered steps have been started; a takeover that led here is over (#2087).
            let _ = std::fs::remove_file(
                d.cfg
                    .data_dir
                    .join(mason_adapter_api::contract::TAKEOVER_MARKER),
            );
            crate::landing::abandon_left_behind(&d);
            // The post-land hold and the post-land runs a restart cut off (#3012).
            crate::landing::resume_post_land(&d);
            crate::postland_untested::resume(&d);
            d.spawn_progress_ticker();
            d.spawn_sweeper();
            crate::https_credentials::spawn_refresh(&d);
            d.spawn_compile_watch();
            d.spawn_red_watch();
            // A test's daemon runs the pass by hand, on its own clock.
            if measures_machine {
                d.spawn_outside_push_watch();
                d.spawn_base_verdict_check();
            }
            crate::notices::spawn(&d);
            crate::usersession::on_start(&d);
            crate::health::on_start(&d);
            // A daemon whose CPU reading is injected is a test's: it would add a
            // thread running `ps` every few seconds, to no use.
            if d.cfg.cpu.is_none() && crate::testcfg::path("cpu_file").is_none()
                || std::env::var_os("MASON_PS_FILE").is_some()
            {
                crate::cputasks::spawn(&d);
            }
            // The disk history reads the real disk, or the file a script names; a daemon
            // whose disk or CPU is injected in process is a test's and records by hand.
            if sample_disk && (measures_machine || crate::testcfg::path("disk_file").is_some()) {
                crate::diskhistory::spawn(&d, history_disk);
            }
            crate::usage::spawn_probe(&d);
            crate::locallive::ensure(&d);
            // Before the watcher: its first pass over the alert table must see these.
            crate::releases::alerts::spawn(&d);
            d.spawn_watcher();
            crate::tracker::spawn(&d);
            crate::ci_watch::spawn(&d);
            crate::crash_intake::spawn(&d);
            crate::owneraction::spawn(&d);
            crate::autoretry::spawn(&d);
            crate::closer::spawn(&d);
            crate::suites::spawn_debts(&d);
            crate::suites::spawn_debt_settle(&d);
            crate::suites::spawn_debt_pay(&d);
            // The passes of runs a restart or a reboot ended are read from their journals.
            crate::bg::spawn_loop(&d, "kept-passes", |weak| {
                if let Some(d) = weak.upgrade() {
                    crate::suites::sweep_kept_passes(&d);
                }
                false
            });
            crate::remote::spawn_other_workflows(&d);
            crate::release_downloads::spawn(&d);
            crate::releases::visibility::spawn(&d);
            crate::releases::plans::spawn(&d);
            // Builds a restart cut off are followed to their end (task 3733).
            crate::releases::commands::spawn_resume(&d);
            // Work out the release state now, not at the first event that matters: until a
            // project has a snapshot its release state is unknown to the monitor.
            crate::releases::accounting::schedule(&d);
            crate::covmap::spawn(&d);
            crate::exitcov_job::spawn(&d);
            crate::narrowing::spawn(&d);
            crate::introspect::spawn(&d);
            crate::selfguard::on_start(&d);
        }
        Ok(d)
    }

    /// Stop admitting work and wake daemon-owned waits.
    pub fn shut_down(&self) {
        self.shutdown.stop();
        self.landing.wake();
        self.tracker.wake();
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutdown.stopped()
    }

    /// Wait until the delay ends or the daemon stops. Returns true on shutdown.
    pub(crate) fn wait_for_shutdown(&self, dur: Duration) -> bool {
        self.shutdown.wait(dur)
    }

    /// Observe named daemon threads without holding an Arc to the daemon.
    #[doc(hidden)]
    pub fn thread_probe(&self) -> impl Fn() -> Vec<String> + use<> {
        let shutdown = self.shutdown.clone();
        move || shutdown.thread_names()
    }

    /// Something other than an event changed what a client would see (a pause,
    /// a debt, a limit): wake the sockets.
    /// The latest reading of where the CPU goes (cheap: an `Arc` clone).
    pub fn cpu_reading(&self) -> Arc<crate::cputasks::Reading> {
        self.cpu_reading
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_cpu_reading(&self, r: crate::cputasks::Reading) {
        *self.cpu_reading.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(r);
    }

    /// Publish a reading and add it to the history, stamped with its own time.
    pub fn record_cpu(&self, r: crate::cputasks::Reading) {
        let at = r.usage.sampled_ms;
        self.cpu_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(at, &r.usage);
        self.set_cpu_reading(r);
    }

    /// Write the CPU history's minute buckets to the data dir (every few minutes, and on stop).
    pub fn save_cpu_history(&self) {
        let ring = self.cpu_history.lock().unwrap_or_else(|e| e.into_inner());
        ring.save(&self.cfg.data_dir.join(crate::cpuhistory::FILE));
    }

    /// The time the owner-action grace reads: the real clock unless a test fixed it.
    pub fn clock_ms(&self) -> u64 {
        match self.clock_override_ms.load(Ordering::SeqCst) {
            0 => now_ms(),
            t => t,
        }
    }

    /// The grace an owner-action task stays open after its last tick, in ms.
    pub fn owner_close_grace_ms(&self) -> u64 {
        self.owner_close_grace_ms
    }

    /// Fix the clock [`Daemon::clock_ms`] reads (tests); 0 gives the real one back.
    pub fn set_clock_ms(&self, ms: u64) {
        self.clock_override_ms.store(ms, Ordering::SeqCst);
    }

    /// The readings in the `span_ms` before `now_ms`, oldest first.
    pub fn cpu_history(&self, now_ms: u64, span_ms: u64) -> mason_protocol::CpuHistory {
        self.cpu_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query(now_ms, span_ms)
    }

    /// Record one sampling of the volumes.
    pub fn record_disk(&self, at_ms: u64, samples: &[crate::disk::VolumeSample]) {
        self.disk_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(at_ms, samples);
    }

    /// Write the disk history's minute buckets to the data dir.
    pub fn save_disk_history(&self) {
        let ring = self.disk_history.lock().unwrap_or_else(|e| e.into_inner());
        ring.save(&self.cfg.data_dir.join(crate::diskhistory::FILE));
    }

    /// The free space in the `span_ms` before `now_ms`, oldest first, with what the
    /// pipeline's worktrees take.
    pub fn disk_history(&self, now_ms: u64, span_ms: u64) -> mason_protocol::DiskHistory {
        let mut h = self
            .disk_history
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query(now_ms, span_ms);
        h.worktrees = crate::worktrees::totals(self)
            .into_iter()
            .map(|t| mason_protocol::WorktreeUsage {
                kind: t.kind,
                state: t.state,
                count: t.count,
                bytes: t.bytes,
                free_next_bytes: t.free_next_bytes,
            })
            .collect();
        h
    }

    pub fn poke(&self) {
        let _ = self.bus.send(self.store.last_seq().unwrap_or(0));
    }

    /// Wait for an event being appended to finish, then hold off none: used just
    /// before this process is replaced.
    pub fn quiesce(&self) {
        drop(self.emit_lock.lock().unwrap_or_else(|e| e.into_inner()));
    }

    /// Why a project's tracker poll stopped, if it did.
    pub fn tracker_stopped(&self, p: ProjectId) -> Option<String> {
        self.tracker.stopped(p)
    }

    /// What the last look at a project's tracker found.
    pub fn tracker_record(&self, p: ProjectId) -> Option<crate::tracker::PollRecord> {
        self.tracker.record(p)
    }

    /// Open issues the tracker has not imported (or whose task was canceled), with why.
    pub fn tracker_pending(&self, p: ProjectId) -> Vec<crate::tracker::Waiting> {
        self.tracker.pending(p)
    }

    /// Open issues not taken that the owner may want to look at (intake), as of the last pass.
    pub fn intake_candidates(&self, p: ProjectId) -> Vec<crate::tracker::Candidate> {
        self.tracker.candidates(p)
    }

    /// How often the project's tracker is asked, as the running poller has it.
    pub fn tracker_interval(&self, p: ProjectId) -> Option<u64> {
        self.tracker.interval(p)
    }

    /// Ask the project's tracker again at once.
    pub fn tracker_refresh(&self, p: ProjectId) {
        self.tracker.refresh(p);
    }

    /// The landing queues (for the views, and for tests).
    pub fn landing(&self) -> &crate::landing::Landing {
        &self.landing
    }

    pub fn release_accounts(&self) -> &crate::releases::accounting::Accounts {
        &self.release_accounts
    }

    pub fn world(&self) -> Result<std::sync::Arc<mason_engine::World>, StoreError> {
        self.store.world()
    }

    pub fn project(&self, id: ProjectId) -> Option<&ProjectCfg> {
        self.registry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .copied()
    }

    /// The registered projects as plain configurations, for the agent binary lookup.
    pub(crate) fn registered(&self) -> Vec<&'static ProjectCfg> {
        self.registry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .copied()
            .collect()
    }

    /// Every configured project as of now (a snapshot: a reload may replace entries after).
    pub fn projects(&self) -> BTreeMap<ProjectId, &ProjectCfg> {
        self.registry
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect()
    }

    /// Re-read a project's registration file (`<config>/projects/<name>.toml`) and make it the
    /// current registration. Every step run reads the current registration when it starts
    /// (`jobs::ctx`), so the next step run of any task uses it, admitted before the reload or not;
    /// a step already running keeps what it started with, except the limits read through
    /// `Ctx::live`. (Pipeline definitions differ: a task keeps the definition it was admitted
    /// under.) Returns what changed, as the top-level keys of the file. A file
    /// that does not parse, or that changes something fixed at start (the repository
    /// path, the base branch, the remote, `[self]`), is refused whole and the current
    /// registration keeps running.
    pub fn reload_registration(&self, name: &str) -> Result<Vec<String>, Vec<String>> {
        let pid = self.project_id_by_name(name).ok_or_else(|| {
            vec![format!(
                "{name}: not a project masond started with; a new registration file needs a restart"
            )]
        })?;
        let old = self
            .project(pid)
            .ok_or_else(|| vec![format!("{name}: no such project")])?;
        let new = crate::config::load_project(&self.cfg.config_dir, name).map_err(|e| vec![e])?;
        let changed = crate::config::changed_keys(&old.overlay_text, &new.overlay_text);
        let fixed: Vec<String> = changed
            .iter()
            .filter(|k| crate::config::FIXED_KEYS.contains(&k.as_str()))
            .map(|k| format!("`{k}`"))
            .collect();
        if !fixed.is_empty() {
            return Err(vec![format!(
                "{name}: {} cannot change while masond runs, so the edit is not applied. \
                 Restart masond to apply it, or put it back",
                fixed.join(", ")
            )]);
        }
        // A reload is a new look at the agent binary, whether the file changed or not, and
        // forgets what an earlier launch said. Looked at before the registration is current,
        // so nothing is claimed in between.
        let peers = self.registered();
        self.agent_holds.look(pid, &new, true, &peers);
        if !changed.is_empty() {
            if let Some(t) = &new.services.tracker {
                self.tracker.set_interval(pid, t.interval_s);
            }
            let tracker_gone = new.services.tracker.is_none();
            let leaked: &'static ProjectCfg = Box::leak(Box::new(new));
            self.registry
                .write()
                .unwrap_or_else(|e| e.into_inner())
                .insert(pid, leaked);
            // A stopped poll keeps its permanent error until it is asked again; a changed
            // tracker (the token, the repository) is a reason to ask at once (#1259).
            if changed.iter().any(|k| k == "tracker") {
                self.tracker.refresh(pid);
                // A tracker taken out of the file is never polled again, so nothing would
                // clear what its stopped poll raised.
                if tracker_gone {
                    self.landing().clear(pid, "tracker");
                }
            }
            tracing::info!(project = name, changed = ?changed, "registration reloaded");
        }
        if changed.iter().any(|k| k == "test_groups") {
            crate::test_groups::sync(self, name);
        }
        // The repository's own remote is not part of the registration, so the credential look
        // is repeated for every reload, changed file or not.
        if changed
            .iter()
            .any(|k| k == "ssh_command" || k == "credential_helper")
        {
            crate::ssh_keys::apply_registrations(
                &self.cfg.data_dir,
                self.projects().values().copied(),
            );
            crate::https_credentials::spawn_refresh(self);
        } else if let Some(p) = self.project(pid) {
            crate::ssh_keys::recheck_credentials(p);
            crate::https_credentials::refresh_project(self, p);
        }
        self.broker
            .set_landing_units(landing_units_of(self.projects().values().copied()));
        self.poke();
        Ok(changed)
    }

    /// Register a project masond did not start with, from `<config>/projects/<name>.toml`,
    /// without a restart: the event, the registry entry and the first reading of its
    /// definition. A name already known is answered with its id (use `reload_registration`
    /// for edits). A file that does not load is refused and nothing changes.
    pub fn register_project(self: &Arc<Self>, name: &str) -> Result<(ProjectId, bool), String> {
        if let Some(pid) = self.project_id_by_name(name) {
            return Ok((pid, false));
        }
        let cfg = crate::config::load_project(&self.cfg.config_dir, name)?;
        let world = self.world().map_err(|e| e.to_string())?;
        let pid = match world.projects.values().find(|x| x.name == name) {
            Some(x) => x.id,
            None => {
                let next = world
                    .projects
                    .keys()
                    .map(|p| p.0)
                    .max()
                    .map_or(1, |m| m + 1);
                let pid = ProjectId(next);
                self.emit(EventKind::ProjectRegistered {
                    project: pid,
                    name: name.to_string(),
                })
                .map_err(|e| e.to_string())?;
                pid
            }
        };
        let leaked: &'static ProjectCfg = Box::leak(Box::new(cfg));
        let peers = self.registered();
        self.agent_holds.look(pid, leaked, true, &peers);
        self.registry
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(pid, leaked);
        crate::ssh_keys::apply_registrations(&self.cfg.data_dir, self.projects().values().copied());
        crate::https_credentials::spawn_refresh(self);
        self.load_definition_of(pid, leaked);
        self.broker
            .set_landing_units(landing_units_of(self.projects().values().copied()));
        tracing::info!(project = name, "project registered while running");
        Ok((pid, true))
    }

    pub fn project_id_by_name(&self, name: &str) -> Option<ProjectId> {
        self.projects()
            .iter()
            .find(|(_, p)| p.id == name)
            .map(|(id, _)| *id)
    }

    /// Serializes git work that touches a repository's shared state. The lock
    /// belongs to the *repository*, not the project: two projects may live in one
    /// repository (a branch each), and two `git fetch`es there collide on its refs.
    pub fn repo_lock(&self, p: ProjectId) -> RepoLock {
        let key = self.project(p).map_or_else(PathBuf::new, |c| {
            std::fs::canonicalize(&c.path).unwrap_or_else(|_| c.path.clone())
        });
        self.repo_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key)
            .or_default()
            .clone()
    }

    /// The repository lock for a path no project owns yet (Add Project). Same map, same key
    /// (the canonical path), so it is the lock a project registered there would take.
    pub fn repo_lock_at(&self, path: &std::path::Path) -> RepoLock {
        let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.repo_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key)
            .or_default()
            .clone()
    }

    /// The per-repository fetch lock (see [`Self::fetch_remote`]).
    pub fn fetch_lock(&self, p: ProjectId) -> Arc<Mutex<Option<std::time::Instant>>> {
        let key = self.project(p).map_or_else(PathBuf::new, |c| {
            std::fs::canonicalize(&c.path).unwrap_or_else(|_| c.path.clone())
        });
        self.fetch_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(key)
            .or_default()
            .clone()
    }

    /// `git fetch --prune` for a project's remote, under a lock of its own: two
    /// fetches in one repository must not collide on its refs, but a slow one must
    /// not hold up `worktree add`, `merge` or cleanup, which take [`Self::repo_lock`].
    /// A fetch that *started* while this call was waiting saw everything this call
    /// could have wanted, so it is not repeated.
    pub fn fetch_remote(&self, p: ProjectId) -> Result<(), String> {
        let Some(c) = self.project(p) else {
            return Ok(());
        };
        let Some(remote) = c.remote.clone() else {
            return Ok(());
        };
        let lock = self.fetch_lock(p);
        let asked = std::time::Instant::now();
        let mut last_ok = lock.lock().unwrap_or_else(|e| e.into_inner());
        if last_ok.is_some_and(|started| started > asked) {
            return Ok(());
        }
        let started = std::time::Instant::now();
        let r = mason_landing::git::run(&c.path, &["fetch", "--prune", &remote])
            .map_err(|e| e.to_string());
        let mut f = self
            .fetch_failures
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match r {
            Ok(_) => {
                f.remove(&p);
                *last_ok = Some(started);
                Ok(())
            }
            Err(e) => {
                f.entry(p).or_insert_with(|| (now_ms(), String::new())).1 = e.clone();
                Err(e)
            }
        }
    }

    /// [`Self::fetch_remote`] for a poller: skipped when a fetch of this repository (by any
    /// caller) started less than `age` ago, so the loops that only watch for a moved remote
    /// share one fetch instead of each making their own.
    pub fn fetch_remote_if_older_than(
        &self,
        p: ProjectId,
        age: std::time::Duration,
    ) -> Result<(), String> {
        let recent = {
            let lock = self.fetch_lock(p);
            let last = lock.lock().unwrap_or_else(|e| e.into_inner());
            crate::outside_push::fetched_within(*last, std::time::Instant::now(), age)
        };
        if recent {
            return Ok(());
        }
        self.fetch_remote(p)
    }

    /// Projects whose fetches are failing: `(project, failing since ms, last error)`. Reads only the
    /// record; no git, no lock but its own.
    pub fn fetch_failing(&self) -> Vec<(ProjectId, u64, String)> {
        self.fetch_failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|(p, (at, e))| (*p, *at, e.clone()))
            .collect()
    }

    /// Who holds a repository lock now and since when (label, ms). Never takes a repository lock
    /// itself, so the attention thread may call it while git is stuck.
    pub fn repo_lock_holders(&self) -> Vec<(String, u64)> {
        let locks: Vec<RepoLock> = self
            .repo_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        locks.iter().filter_map(RepoLock::holder).collect()
    }

    pub fn record_bug(&self, kind: &str, detail: &str) {
        tracing::warn!(kind, detail, "bug filed by the daemon");
        let _ = self.store.record_bug(now_ms(), kind, detail);
    }

    pub fn record_stall(&self, late: Duration) {
        self.stalls.fetch_add(1, Ordering::SeqCst);
        self.worst_stall_ms
            .fetch_max(late.as_millis() as u64, Ordering::SeqCst);
        tracing::warn!(late_ms = late.as_millis() as u64, "the event loop stalled");
        let ms = late.as_millis() as u64;
        let me = std::thread::current().id();
        let now = Instant::now();
        let label = self
            .slow_polls
            .take_worst(me, late, now)
            .unwrap_or_else(|| {
                let m = self.work_label.lock().unwrap_or_else(|e| e.into_inner());
                window_label(&m, me, late, now)
            });
        let marks: Vec<&'static str> = self
            .take_marked()
            .into_iter()
            .filter(|(_, t)| *t == me)
            .map(|(l, _)| l)
            .take(LATE_MARKS)
            .collect();
        let mut w = self.late_window.lock().unwrap_or_else(|e| e.into_inner());
        if ms > w.worst_ms {
            *w = LateWindow {
                worst_ms: ms,
                work: label,
                load_pct: crate::cpu::read_loadavg(),
                marks,
            };
        }
        drop(w);
        if late.as_millis() as u64 >= crate::attention::STALL_ALERT_MS {
            self.last_big_stall_ms
                .store(late.as_millis() as u64, Ordering::SeqCst);
            self.last_big_stall_at.store(now_ms(), Ordering::SeqCst);
        }
    }

    /// Note the work now running on the loop, so a stall recorded next names it.
    pub fn mark_work(&self, label: &'static str) {
        self.note_marked(label);
        *self.work_label.lock().unwrap_or_else(|e| e.into_inner()) = WorkMark {
            label,
            thread: std::thread::current().id(),
            at: Instant::now(),
        };
    }

    /// `mark_work` for the length of one poll: returns the mark it replaced.
    pub(crate) fn swap_work(&self, label: &'static str) -> WorkMark {
        self.note_marked(label);
        let mut m = self.work_label.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(
            &mut *m,
            WorkMark {
                label,
                thread: std::thread::current().id(),
                at: Instant::now(),
            },
        )
    }

    /// Put back the mark a finished poll replaced, so a quick poll takes no blame.
    pub(crate) fn restore_work(&self, mark: WorkMark) {
        *self.work_label.lock().unwrap_or_else(|e| e.into_inner()) = mark;
    }

    fn note_marked(&self, label: &'static str) {
        if label == "none" {
            return;
        }
        let entry = (label, std::thread::current().id());
        let mut v = self.marked.lock().unwrap_or_else(|e| e.into_inner());
        // Room for other threads' marks, which a stall record drops.
        if v.len() < 4 * LATE_MARKS && !v.contains(&entry) {
            v.push(entry);
        }
    }

    /// Forget the labels marked so far and return them. The watchdog calls this before it
    /// sleeps, so a late wake sees only what ran during it.
    pub(crate) fn take_marked(&self) -> Vec<(&'static str, std::thread::ThreadId)> {
        std::mem::take(&mut *self.marked.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// The worst stall since the previous call; resets the window.
    pub fn take_late_window(&self) -> LateWindow {
        std::mem::take(&mut *self.late_window.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// `(when, how long in ms)` of the latest stall long enough to alert on, if any.
    pub fn last_big_stall(&self) -> Option<(u64, u64)> {
        let at = self.last_big_stall_at.load(Ordering::SeqCst);
        (at > 0).then(|| (at, self.last_big_stall_ms.load(Ordering::SeqCst)))
    }

    pub fn stall_stats(&self) -> (u64, u64) {
        (
            self.stalls.load(Ordering::SeqCst),
            self.worst_stall_ms.load(Ordering::SeqCst),
        )
    }

    pub fn job_count(&self) -> usize {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Is any step run of `task` being worked on?
    /// Does this daemon still have a thread for the step run?
    pub(crate) fn has_job_for_run(&self, run: StepRunId) -> bool {
        self.jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&run)
    }

    pub fn has_job_for_task(&self, task: TaskId) -> bool {
        self.jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .any(|t| *t == task)
    }

    pub fn has_job(&self, run: StepRunId) -> bool {
        self.jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&run)
    }

    /// Append an event, then carry out what the reducer asked for.
    pub fn emit(self: &Arc<Self>, kind: EventKind) -> Result<Appended, StoreError> {
        let name = kind_name(&kind);
        let kind_for_release = kind.clone();
        let failing = self.failing_task(&kind);
        let appended = {
            let _g = self.emit_lock.lock().unwrap_or_else(|e| e.into_inner());
            self.store.append(Event {
                at: Timestamp(self.clock.stamp()),
                kind,
            })?
        };
        self.crash.point(&format!("after_append:{name}"));
        if let EventKind::Canceled { task, .. } = &kind_for_release {
            // Its numbers are released, never handed out again.
            let _ = self.store.release_numbers(task.0);
        }
        let _ = self.bus.send(appended.seq);
        crate::releases::accounting::on_event(self, &kind_for_release);
        crate::base_red_lift::on_event(self, &kind_for_release);
        crate::announce::after_emit(self, &kind_for_release);
        self.handle_effects(&appended.effects);
        self.admit();
        self.recover_failed(failing);
        Ok(appended)
    }

    /// The task and the state it is in, if `kind` fails a step: read before the event is
    /// applied, since a failed task has lost the step it failed in.
    fn failing_task(&self, kind: &EventKind) -> Option<(TaskId, State)> {
        let EventKind::StepFailed { task, .. } = kind else {
            return None;
        };
        let w = self.world().ok()?;
        w.tasks.get(task).map(|t| (*task, t.state))
    }

    /// Every way into Failed ends here, the one place all emitters go through (task 1111): the
    /// recovery entry point decides whether an agent looks at it.
    fn recover_failed(self: &Arc<Self>, failing: Option<(TaskId, State)>) {
        if let (Some((task, prior)), false) = (failing, self.demo) {
            crate::recovery::on_step_failed(self, task, prior);
        }
    }

    /// When a store write first failed for want of disk, if none has succeeded since. The store
    /// keeps this state (#2404): while it is set, appends fail at once with `StoreError::Full`
    /// and only a periodic probe reaches the writer; the alert clears when a probe succeeds.
    pub fn store_full_since(&self) -> Option<u64> {
        self.store.full_since()
    }

    /// Emit a job's result, but only if its step run is still the task's open
    /// one. A cancelled or retried task's old job must not advance the new run.
    /// Returns whether the event was appended.
    pub fn emit_for_run(self: &Arc<Self>, task: TaskId, run: StepRunId, kind: EventKind) -> bool {
        let name = kind_name(&kind);
        let failing = self.failing_task(&kind);
        let appended = {
            let _g = self.emit_lock.lock().unwrap_or_else(|e| e.into_inner());
            if self.is_shutting_down() {
                return false;
            }
            match self.store.world() {
                Ok(w) if w.open_run(task) == Some(run) => {}
                _ => return false,
            }
            match self.store.append(Event {
                at: Timestamp(self.clock.stamp()),
                kind,
            }) {
                Ok(a) => a,
                Err(e) => {
                    tracing::warn!(%task, error = %e, "a job's event was refused");
                    return false;
                }
            }
        };
        self.crash.point(&format!("after_append:{name}"));
        let _ = self.bus.send(appended.seq);
        self.handle_effects(&appended.effects);
        self.admit();
        self.recover_failed(failing);
        true
    }

    fn handle_effects(self: &Arc<Self>, effects: &[Effect]) {
        if self.demo {
            return;
        }
        for e in effects {
            match e {
                Effect::StartStep {
                    task, step, run, ..
                } => self.start_job(*task, *step, *run),
                Effect::StopStepHost { task } => {
                    self.stop_hosts(&format!("t{}r", task.0));
                    self.keep_stopping_hosts(*task);
                }
                Effect::DeleteBranch { task } => {
                    // On a thread of its own, not the bounded pool: a full queue there
                    // dropped this silently and the branch stayed for good. It removes the
                    // worktree and branch at once, then, once the task's job has wound down
                    // (the step host was just told to stop), makes sure the branch really
                    // went, since a job still running could race the first removal.
                    let d = self.clone();
                    let task = *task;
                    if let Ok(thread) = std::thread::Builder::new()
                        .name(format!("delete-branch-t{}", task.0))
                        .spawn(move || d.delete_branch_after_job(task))
                    {
                        self.shutdown.track(thread);
                    }
                }
                // Leases and the scheduler arrive in Stage 8; the rest need no work.
                _ => {}
            }
        }
    }

    /// Remove a canceled task's worktree and branch now (a cancel never waits on a step), then
    /// again once its job has ended (or after a minute, whichever is first) while the branch
    /// is still there.
    fn delete_branch_after_job(self: &Arc<Self>, task: TaskId) {
        crate::jobs::cleanup(self, task, true);
        let end = Instant::now() + Duration::from_secs(60);
        while self.has_job_for_task(task) && Instant::now() < end {
            if self.wait_for_shutdown(Duration::from_millis(100)) {
                return;
            }
        }
        for attempt in 0..5 {
            crate::jobs::cleanup(self, task, true);
            if !self.task_branch_exists(task) {
                return;
            }
            tracing::warn!(
                task = task.0,
                attempt,
                "the branch is still there; retrying"
            );
            if self.wait_for_shutdown(Duration::from_secs(1 << attempt)) {
                return;
            }
        }
    }

    fn task_branch_exists(&self, task: TaskId) -> bool {
        let Ok(w) = self.world() else { return false };
        let Some(t) = w.tasks.get(&task) else {
            return false;
        };
        let Some(p) = self.project(t.project) else {
            return false;
        };
        mason_landing::git::branch_exists(&p.path, &p.branch(task.0))
    }

    pub fn start_job(self: &Arc<Self>, task: TaskId, step: State, run: StepRunId) {
        {
            let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            if self.is_shutting_down() || jobs.contains_key(&run) {
                return;
            }
            jobs.insert(run, task);
        }
        let d = self.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("job-t{}r{}", task.0, run.0))
            .spawn(move || {
                d.progress_begin(task, run);
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::jobs::run(&d, task, step, run)
                }));
                if result.is_err() {
                    d.record_bug("job_panic", &format!("task {task}, step run {run}"));
                    d.emit_for_run(
                        task,
                        run,
                        EventKind::StepFailed {
                            task,
                            reason: "internal error: the step's job panicked".into(),
                            // A pipeline bug is never charged to the task's code.
                            class: Some(mason_core::FailClass::Outside),
                            cause: None,
                        },
                    );
                }
                d.progress_finish(run);
                // Its worktree was in use until now (s1145).
                crate::worktrees::note_job_ended(&d, task);
                d.jobs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&run);
                d.admit();
            });
        if let Ok(thread) = spawned {
            self.shutdown.track(thread);
        } else {
            self.jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&run);
            self.record_bug(
                "job_spawn",
                &format!("could not start a thread for task {task}"),
            );
        }
    }

    /// How many step runs this daemon still has a thread for. A run's thread does its landing
    /// follow-up (`suites::after_landing`) after the task shows as `Landed`, so zero means that
    /// work has read the debts it will pay.
    pub fn jobs_running(&self) -> usize {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Stop every running step host whose id starts with `prefix`.
    pub fn stop_hosts(&self, prefix: &str) {
        self.stop_hosts_matching(prefix, &mut std::collections::HashSet::new());
    }

    /// The stop a canceled or superseded task's runs got at the moment of the event only reaches
    /// the hosts the registry shows as running then. A host that was still starting (its
    /// directory made, `host.kv` not yet written) is not listed, and nothing else would stop it:
    /// its agent ran to its own end, minutes later. So, for each run of `task` that still has a
    /// job, a thread of its own looks again until that job is over, and stops any host of the run
    /// it finds, once each.
    fn keep_stopping_hosts(self: &Arc<Self>, task: TaskId) {
        let runs: Vec<StepRunId> = self
            .jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, t)| **t == task)
            .map(|(r, _)| *r)
            .collect();
        for run in runs {
            let d = self.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("stop-hosts-t{}r{}", task.0, run.0))
                .spawn(move || d.stop_hosts_until_job_ends(task, run));
            if let Ok(thread) = spawned {
                self.shutdown.track(thread);
            }
        }
    }

    fn stop_hosts_until_job_ends(&self, task: TaskId, run: StepRunId) {
        // The run's number is a prefix of a longer one's (`t5r1`, `t5r12`): the id goes on with
        // anything but a digit.
        let prefix = format!("t{}r{}", task.0, run.0);
        let mut stopped = std::collections::HashSet::new();
        let started = Instant::now();
        while !self.is_shutting_down()
            && started.elapsed() < Duration::from_secs(15 * 60)
            && self
                .jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&run)
        {
            self.stop_hosts_matching(&prefix, &mut stopped);
            if self.wait_for_shutdown(Duration::from_millis(200)) {
                return;
            }
        }
    }

    /// [`Self::stop_hosts`], skipping the hosts in `done` and adding the ones it stops. A
    /// prefix ending in a digit does not match ids that go on with another digit.
    fn stop_hosts_matching(&self, prefix: &str, done: &mut std::collections::HashSet<String>) {
        let ends_in_digit = prefix.ends_with(|c: char| c.is_ascii_digit());
        let matches = |n: &str| {
            n.strip_prefix(prefix).is_some_and(|rest| {
                !(ends_in_digit && rest.starts_with(|c: char| c.is_ascii_digit()))
            })
        };
        let reg = mason_step_host::registry::Registry::new(self.cfg.hosts_dir());
        for s in reg.scan_where(matches).unwrap_or_default() {
            if !matches(&s.info.id) || done.contains(&s.info.id) {
                continue;
            }
            if s.state == mason_step_host::registry::HostState::Lost {
                // Gone, or its pid is another process now. Kill only what is verifiably the
                // recorded process (nothing, for a reused pid); the sweep then moves the
                // directory away like any closed run's.
                tracing::warn!(host = %s.info.id, prefix, "reaping a lost host");
                mason_step_host::registry::reap_dir_by(&s.info.dir, "daemon: reaping a lost host");
            } else if s.state == mason_step_host::registry::HostState::Running {
                done.insert(s.info.id.clone());
                tracing::warn!(host = %s.info.id, prefix, "stopping a step host");
                self.stop_log
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .record(&s.info.id, Instant::now());
                mason_step_host::client::stop_or_reap(&s.info.dir, 1000, "daemon");
            }
        }
    }

    /// Admission waits for the first definitions pass (which admits when it ends), unless that
    /// takes too long: a remote that does not answer must not hold up all work.
    pub(crate) fn admission_held(&self) -> bool {
        !self.defs_ready.load(Ordering::SeqCst) && self.started.elapsed() < DEFS_FIRST_PASS_WAIT
    }

    /// The first definitions pass is over (or took too long), so admission is open.
    pub fn ready_to_admit(&self) -> bool {
        !self.admission_held()
    }

    /// Start queued tasks while an LLM session is free for them, best rank
    /// first across every project (Part 7).
    pub fn admit(self: &Arc<Self>) {
        if self.demo || self.is_shutting_down() {
            return;
        }
        if self.admission_held() {
            return;
        }
        if self.admitting.swap(true, Ordering::SeqCst) {
            self.admit_again.store(true, Ordering::SeqCst);
            return;
        }
        // Whatever way this ends, a panic included, the next admit must be able to run.
        let _reset = AdmitReset(&self.admitting);
        self.crash.panic_point("admit");
        loop {
            self.admit_again.store(false, Ordering::SeqCst);
            while !self.is_shutting_down() {
                crate::holds::due_accounts(self, now_ms());
                let Ok(w) = self.store.world() else { break };
                let Some((id, account)) = self.admission(&w) else {
                    break;
                };
                let Some(t) = w.tasks.get(&id) else { break };
                self.record_account(id, &account);
                let entry = self.entry_for(t);
                // Before the next pick: an account waiting for its check takes one task.
                let agent = self
                    .current_def(t.project)
                    .step(&entry.step)
                    .is_some_and(|s| s.kind == mason_definition::StepType::Agent);
                if agent {
                    crate::holds::claim_check(self, &account, id.0, now_ms());
                }
                // The task's numbers are handed out when it is first claimed.
                if let Err(why) = self.ensure_numbers(t.id) {
                    self.record_bug(
                        "numbers",
                        &format!("no numbers could be reserved for task {}: {why}", t.id),
                    );
                }
                if self
                    .emit(EventKind::Admitted {
                        task: t.id,
                        entry: Some(entry),
                    })
                    .is_err()
                {
                    break;
                }
            }
            if !self.admit_again.load(Ordering::SeqCst) {
                break;
            }
        }
        crate::update::reached(crate::update::Milestone::Admitted);
    }

    /// Admit one queued task now, outside the develop queue and the project's in-flight cap
    /// (task 3292: the owner chose a fix-now route for it). The account is the project's own.
    /// Everything after the develop step runs as for any task.
    pub fn admit_now(self: &Arc<Self>, task: TaskId) -> Result<(), String> {
        let w = self.store.world().map_err(|e| e.to_string())?;
        let t = w.tasks.get(&task).ok_or("no such task")?;
        if t.state != State::Queued {
            return Err(format!("#{} is not queued", task.0));
        }
        let account = self.account_of(t.project).to_string();
        self.record_account(task, &account);
        let entry = self.entry_for(t);
        if let Err(why) = self.ensure_numbers(t.id) {
            self.record_bug(
                "numbers",
                &format!("no numbers could be reserved for task {}: {why}", t.id),
            );
        }
        self.emit(EventKind::Admitted {
            task: t.id,
            entry: Some(entry),
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
    }

    /// Run `f` while no task is admitted (a filing that must be finished before its task may
    /// start). Admission resumes, and runs once more, when `f` returns.
    pub fn with_admission_held<T>(self: &Arc<Self>, f: impl FnOnce() -> T) -> T {
        while self.admitting.swap(true, Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let r = {
            let _reset = AdmitReset(&self.admitting);
            f()
        };
        // An admit that came in while admission was held only noted `admit_again` and left:
        // nothing else would run it, so the filed task sat queued until some other event.
        self.admit();
        self.poke();
        r
    }

    /// How many LLM sessions are free to promise to a newly claimed task. A
    /// task that was claimed but has not yet asked for its step's resources
    /// still counts as holding one, so a full pool never produces worktrees
    /// with nothing happening in them.
    pub fn llm_free(&self, w: &mason_engine::World, account: &str) -> u32 {
        let name = crate::sched::llm_resource(account);
        // A task waiting for the owner's approval holds nothing.
        let approving = Activity::Waiting(WaitReason::On(APPROVAL_WAIT.into()));
        let parked_set = self
            .parked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let (mut unclaimed, mut parked) = (0u32, 0u32);
        // A move asked for is a session taken here before the step has started.
        let moving = self.provider_waits.moving_to(account);
        for t in w.tasks.values() {
            if moving.contains(&t.id.0) && t.state.is_step() && !self.broker.has_lease(t.id) {
                unclaimed += 1;
                continue;
            }
            if t.state.is_step()
                && t.activity != approving
                && !self.broker.has_lease(t.id)
                && self.account_of_task(t) == account
                && self.step_needs_session(t)
                // A step waiting for its agent CLI keeps no session from other projects.
                && crate::agentbin::why(self, t.project).is_none()
            {
                // An agent parked on a check holds no session; it is not reserved one.
                if parked_set.contains(&t.id) {
                    parked += 1;
                } else {
                    unclaimed += 1;
                }
            }
        }
        let limit = self.broker.limit(&name).unwrap_or(0);
        let used = self.broker.used(&name);
        let extra = self
            .projects()
            .into_iter()
            .filter(|(_, p)| p.account == account)
            .filter_map(|(_, p)| p.park_extra)
            .max();
        sessions_free(limit, used, unclaimed, parked, extra)
    }

    /// How many agents of `account` are working (hold a session) and how many are parked on
    /// checks (#765).
    pub fn llm_states(&self, w: &mason_engine::World, account: &str) -> (u32, u32) {
        let parked_set = self
            .parked
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let parked = w
            .tasks
            .values()
            .filter(|t| {
                t.state.is_step()
                    && parked_set.contains(&t.id)
                    && !self.broker.has_lease(t.id)
                    && self.account_of_task(t) == account
            })
            .count() as u32;
        (
            self.broker.used(&crate::sched::llm_resource(account)),
            parked,
        )
    }

    /// Mark a task's agent as parked on a check, or as no longer so.
    pub(crate) fn set_parked(&self, task: TaskId, on: bool) {
        let mut p = self.parked.lock().unwrap_or_else(|e| e.into_inner());
        if on {
            if p.insert(task) {
                self.parked_at
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(task, now_ms());
            }
        } else {
            p.remove(&task);
        }
    }

    /// The provider account a project's agent steps use.
    pub fn account_of(&self, project: ProjectId) -> &str {
        self.project(project)
            .map_or(crate::sched::DEFAULT_ACCOUNT, |p| p.account.as_str())
    }

    /// The account the provider proxy chose for a task, if it has chosen one.
    pub fn chosen_account(&self, task: TaskId) -> Option<String> {
        let mut m = self.task_accts.lock().unwrap_or_else(|e| e.into_inner());
        m.entry(task)
            .or_insert_with(|| {
                std::fs::read_to_string(self.chosen_account_file(task))
                    .ok()
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty())
            })
            .clone()
    }

    fn chosen_account_file(&self, task: TaskId) -> std::path::PathBuf {
        self.cfg
            .data_dir
            .join(CHOSEN_ACCOUNT_DIR)
            .join(task.0.to_string())
    }

    /// The account a task's sessions bill to: the proxy's choice, else its project's account.
    pub fn account_of_task(&self, t: &Task) -> String {
        self.chosen_account(t.id)
            .filter(|a| self.accounts.iter().any(|x| &x.name == a))
            .unwrap_or_else(|| self.account_of(t.project).to_string())
    }

    /// Forget the account recorded for a task: its next step is routed afresh.
    pub(crate) fn forget_account(&self, task: TaskId) {
        let _ = std::fs::remove_file(self.chosen_account_file(task));
        self.task_accts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(task, None);
    }

    /// Record the proxy's choice for a task.
    pub(crate) fn record_account(&self, task: TaskId, account: &str) {
        if self.chosen_account(task).as_deref() == Some(account) {
            return;
        }
        let file = self.chosen_account_file(task);
        let wrote = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&file, account));
        if let Err(e) = wrote {
            tracing::warn!(task = task.0, "cannot record the chosen account: {e}");
        }
        self.task_accts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(task, Some(account.to_string()));
        self.note_start(account);
    }

    /// How many of the last [`RECENT_STARTS`] task starts each account took (task 2192).
    pub(crate) fn recent_start_counts(&self) -> std::collections::BTreeMap<String, u32> {
        let mut g = self.recent_starts.lock().unwrap_or_else(|e| e.into_inner());
        let q = g.get_or_insert_with(|| self.rebuild_starts());
        let mut out = std::collections::BTreeMap::new();
        for a in q.iter() {
            *out.entry(a.clone()).or_insert(0) += 1;
        }
        out
    }

    fn note_start(&self, account: &str) {
        let mut g = self.recent_starts.lock().unwrap_or_else(|e| e.into_inner());
        let q = g.get_or_insert_with(|| self.rebuild_starts());
        q.push_back(account.to_string());
        while q.len() > RECENT_STARTS {
            q.pop_front();
        }
    }

    /// The last starts, from the chosen-account files' times, oldest first.
    fn rebuild_starts(&self) -> std::collections::VecDeque<String> {
        let dir = self.cfg.data_dir.join(CHOSEN_ACCOUNT_DIR);
        let mut rows: Vec<(std::time::SystemTime, String)> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let at = e.metadata().ok()?.modified().ok()?;
                let a = std::fs::read_to_string(e.path()).ok()?.trim().to_string();
                (!a.is_empty()).then_some((at, a))
            })
            .collect();
        rows.sort();
        let skip = rows.len().saturating_sub(RECENT_STARTS);
        rows.into_iter().skip(skip).map(|r| r.1).collect()
    }

    /// An account's limit windows with their trend, for routing; read at most every 15 s.
    fn routing_windows_of(
        &self,
        a: &crate::providers::Account,
        now: u64,
    ) -> Vec<crate::proxy::WindowLoad> {
        let mut g = self
            .routing_windows
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if now.saturating_sub(g.0) >= 15 || g.0 == 0 {
            g.0 = now;
            g.1.clear();
            let readings = self
                .store
                .readings_since(now.saturating_sub(86_400))
                .unwrap_or_default();
            for (acct, at, j) in self.store.usage_latest().unwrap_or_default() {
                let Some(snap) = serde_json::from_str(&j)
                    .ok()
                    .and_then(|v| crate::usage::snapshot_from_json(&v))
                else {
                    continue;
                };
                let rows = snap
                    .windows
                    .iter()
                    .filter_map(|w| {
                        let used = w.utilization?;
                        let points: Vec<(u64, f64)> = readings
                            .iter()
                            .filter(|r| r.account == acct && r.window == w.id)
                            .filter_map(|r| r.utilization.map(|u| (r.at, u)))
                            .collect();
                        let cur =
                            crate::pressure::current_period(&points, w.resets_at, w.length_secs);
                        let out = crate::pressure::runs_out_at((at, used), &cur, now);
                        Some(crate::proxy::WindowLoad {
                            label: w.label.clone(),
                            used,
                            resets_in: w.resets_at.map(|r| r.saturating_sub(now)),
                            runs_out_in: out.map(|o| o.saturating_sub(now)),
                            length_secs: w.length_secs,
                        })
                    })
                    .collect();
                g.1.insert(acct, rows);
            }

            // Read costs once per refresh, starting at the earliest applicable reset.
            use crate::providers::Billing;
            let since = self
                .accounts
                .iter()
                .filter_map(|c| match c.billing {
                    Billing::Credits if c.monthly_credit_usd.is_some() => {
                        Some(crate::usage::cycle_start(now, c.cycle_day.unwrap_or(1)))
                    }
                    Billing::Api if c.monthly_budget_usd.is_some() => {
                        Some(crate::usage::cycle_start(now, 1))
                    }
                    _ => None,
                })
                .min();
            if let Some(runs) = since.and_then(|since| self.store.usage_runs_since(since).ok()) {
                for c in &self.accounts {
                    let costs = runs
                        .iter()
                        .filter(|r| r.account == c.name)
                        .filter_map(|r| r.cost_usd.map(|cost| (r.at, cost)));
                    // A credits account reports spend, not utilization: its prepaid amount is its window.
                    let window = if let (crate::providers::Billing::Credits, Some(amount)) =
                        (c.billing, c.monthly_credit_usd)
                    {
                        let day = c.cycle_day.unwrap_or(1);
                        let start = crate::usage::cycle_start(now, day);
                        let spent = costs
                            .filter(|r| (start..=now).contains(&r.0))
                            .map(|r| r.1)
                            .sum();
                        let mut window = crate::pressure::credit_window(now, day, amount, spent);
                        window.label = "credit cycle".into();
                        // Keep overages visible in the routing cache.
                        if amount > 0.0 && spent > amount {
                            window.used = spent / amount;
                        }
                        window
                    } else if let (Billing::Api, Some(amount)) = (c.billing, c.monthly_budget_usd) {
                        crate::pressure::spend_window(
                            "monthly budget",
                            now,
                            crate::usage::cycle_start(now, 1),
                            crate::usage::next_cycle(now, 1),
                            amount,
                            &costs.collect::<Vec<_>>(),
                        )
                    } else {
                        continue;
                    };
                    g.1.entry(c.name.clone()).or_default().push(window);
                }
            }
        }
        g.1.get(&a.name).cloned().unwrap_or_default()
    }

    /// Keep the "billing extra while another account is free" alert up to date from what one
    /// task's request just saw (task 2192).
    fn note_routing_alert(
        &self,
        st: &std::collections::BTreeMap<String, crate::proxy::AccountState>,
        req: &crate::proxy::Request,
    ) {
        let found = crate::proxy::billing_extra_while_free(&self.accounts, st, req);
        let mut g = self
            .routing_alerts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        match found {
            Some(f) => {
                g.update(Some(f));
            }
            None => {
                // The preferred account of this request is no longer billing extra.
                if let Some(first) = crate::proxy::by_priority(&self.accounts).first() {
                    if !st.get(&first.name).is_some_and(|s| s.extra) {
                        g.clear(&first.name);
                    }
                }
            }
        }
    }

    /// What the provider proxy would ask for on behalf of a queued task.
    pub fn proxy_request(&self, t: &Task) -> crate::proxy::Request {
        let resume_on = self
            .chosen_account(t.id)
            .filter(|a| self.accounts.iter().any(|x| &x.name == a));
        self.project_request(t.project, resume_on)
    }

    /// [`Self::proxy_request`] for a project: what a task of it with no session of its own
    /// (`resume_on` none) asks for.
    pub(crate) fn project_request(
        &self,
        pid: ProjectId,
        resume_on: Option<String>,
    ) -> crate::proxy::Request {
        let project = self.project(pid);
        let agent = project.map(|p| p.agent()).unwrap_or_default();
        let def = self.current_def(pid);
        let step = def
            .steps
            .iter()
            .find(|s| s.kind == mason_definition::StepType::Agent);
        let name = step.map_or_else(String::new, |s| s.name.clone());
        // Only the adapters whose CLI can be started; a task that already has an account keeps
        // its provider.
        let adapters = if resume_on.is_some() {
            agent.adapters()
        } else {
            crate::agentbin::startable(self, pid, agent.adapters())
        };
        crate::proxy::Request {
            min_tier: agent
                .min_tier
                .get(&name)
                .and_then(|x| crate::providers::Tier::parse(x)),
            step: name,
            read_only: false,
            // A task that already has an account keeps it: provider sessions do not move.
            resume_on,
            adapters,
            prefer: agent.preferred,
            pin: agent.account,
            allowed: agent.accounts,
            policy: self.llm_policy_for(pid),
            routing: self.llm_routing_for(pid),
            starts: self.recent_start_counts(),
        }
    }

    /// Does the account's next session cost extra money ([`crate::proxy::costs_extra`])?
    /// The store is read only for the account kinds whose cost depends on use.
    fn account_extra(&self, a: &crate::providers::Account) -> bool {
        crate::proxy::costs_extra(a, false)
            || (crate::proxy::costs_extra(a, true) && self.account_past_limit(a))
    }

    /// Every account's holds and cost, without sessions, windows or pacing: what
    /// [`crate::proxy::pacing_lifted`] reads.
    pub(crate) fn hold_states(
        &self,
    ) -> std::collections::BTreeMap<String, crate::proxy::AccountState> {
        let holds = self.proxy_holds();
        self.accounts
            .iter()
            .map(|a| {
                let hold = holds.get(&a.name);
                let st = crate::proxy::AccountState {
                    held: hold.map(|h| h.0.clone()),
                    held_spent: hold.is_some_and(|h| h.2),
                    extra: self.account_extra(a),
                    ..Default::default()
                };
                (a.name.clone(), st)
            })
            .collect()
    }

    /// Every account's state for a side session (task 4593): held as the side gate reads it
    /// (an account waiting for its check is not offered), paced, and one session to queue for
    /// (a side session waits in the broker behind every step).
    pub(crate) fn side_states(
        &self,
        routed: bool,
    ) -> std::collections::BTreeMap<String, crate::proxy::AccountState> {
        let now = now_ms();
        let now_s = crate::usage::now_secs();
        let world = self.world().ok();
        self.hold_states()
            .into_iter()
            .map(|(name, mut st)| {
                st.held = crate::holds::side_held_at(self, &name, now);
                st.held_spent &= st.held.is_some();
                st.paced = self
                    .pace_hold(&name, now_s)
                    .or_else(|| world.as_ref().and_then(|w| self.context_hold(w, &name)));
                st.free = 1;
                if let Some(a) = self.accounts.iter().find(|a| a.name == name) {
                    if routed {
                        st.windows = self.routing_windows_of(a, now_s);
                    }
                    st.no_usage = st.windows.is_empty() && crate::usage::reports_no_usage(a);
                }
                (name, st)
            })
            .collect()
    }

    /// Every account's state for the proxy, for a task: held, paced (the usage pace or the
    /// parked context; an urgent task is exempt from the pace) and free sessions.
    fn proxy_states(
        &self,
        t: &Task,
        free: &std::collections::HashMap<&str, u32>,
        holds: &std::collections::HashMap<String, (String, Option<u64>, bool)>,
        now_s: u64,
        pace: &mut std::collections::HashMap<String, (Option<String>, Option<String>)>,
        w: &mason_engine::World,
    ) -> std::collections::BTreeMap<String, crate::proxy::AccountState> {
        let exempt = t.priority == Priority::Urgent
            && !self.project(t.project).is_some_and(|p| p.pace_urgent);
        let routed = self.llm_routing_for(t.project) != crate::proxy::Routing::PreferredAlways;
        self.accounts
            .iter()
            .map(|a| {
                let (p, c) = pace
                    .entry(a.name.clone())
                    .or_insert_with(|| {
                        (
                            self.pace_hold(&a.name, now_s),
                            self.context_hold(w, &a.name),
                        )
                    })
                    .clone();
                let paced = if exempt { c } else { p.or(c) };
                let hold = holds.get(&a.name);
                let free_at = hold
                    .and_then(|h| h.1)
                    .map(|ms| crate::holds::when(ms / 1000));
                let extra = self.account_extra(a);
                let windows = if routed {
                    self.routing_windows_of(a, now_s)
                } else {
                    vec![]
                };
                (
                    a.name.clone(),
                    crate::proxy::AccountState {
                        held: hold.map(|h| h.0.clone()),
                        held_spent: hold.is_some_and(|h| h.2),
                        paused: None,
                        paced,
                        free: free.get(a.name.as_str()).copied().unwrap_or(0),
                        extra,
                        free_at,
                        no_usage: windows.is_empty() && crate::usage::reports_no_usage(a),
                        windows,
                    },
                )
            })
            .collect()
    }

    /// The accounts that hold: name -> why (any hold kind).
    /// Each with its reset and whether it is a spent amount (`credits` or `budget`).
    pub(crate) fn proxy_holds(
        &self,
    ) -> std::collections::HashMap<String, (String, Option<u64>, bool)> {
        let now = now_ms();
        self.store
            .account_holds()
            .unwrap_or_default()
            .into_iter()
            // A hold whose reset has passed is open; skipping its account would keep any task
            // from reaching the gate that clears it (the expired-hold deadlock).
            // One whose check is due is offered too, so a task goes and checks it (#4590).
            .filter(|h| crate::holds::kept_from_routing(h, now, self.probes.owner(&h.account)))
            .map(|h| {
                let why = crate::holds::describe_with(&h, now, self.probes.owner(&h.account));
                let spent = matches!(h.kind.as_str(), "credits" | "budget");
                (h.account, (why, h.until_ms, spent))
            })
            .collect()
    }

    /// The sessions the proxy may promise on each account: [`Daemon::llm_free`], but at most
    /// one on an account that waits for its check.
    fn routing_free(&self, w: &mason_engine::World) -> std::collections::HashMap<&str, u32> {
        let now = now_ms();
        let unverified: Vec<String> = self
            .store
            .account_holds()
            .unwrap_or_default()
            .into_iter()
            .filter(|h| crate::holds::awaiting_check(h, now, self.probes.owner(&h.account)))
            .map(|h| h.account)
            .collect();
        self.accounts
            .iter()
            .map(|a| {
                let free = self.llm_free(w, &a.name);
                let cap = if unverified.contains(&a.name) {
                    1
                } else {
                    u32::MAX
                };
                (a.name.as_str(), free.min(cap))
            })
            .collect()
    }

    /// Routing inputs for a single task, with window and pace calculations as of `now_s`.
    pub fn proxy_states_at(
        &self,
        w: &mason_engine::World,
        t: &Task,
        now_s: u64,
    ) -> std::collections::BTreeMap<String, crate::proxy::AccountState> {
        let free = self.routing_free(w);
        self.proxy_states(
            t,
            &free,
            &self.proxy_holds(),
            now_s,
            &mut Default::default(),
            w,
        )
    }

    /// The proxy's answer for one queued task.
    pub fn proxy_choice(&self, w: &mason_engine::World, t: &Task) -> crate::proxy::Choice {
        let st = self.proxy_states_at(w, t, crate::usage::now_secs());
        crate::proxy::select(&self.accounts, &st, &self.proxy_request(t))
    }

    /// Where a task whose session waits at a provider limit on `from` could go instead (task
    /// 1645): `to` if named, else the account the proxy picks. `Err` says why not. `force`: the
    /// owner's move, which sets aside the project's pin and agent list.
    pub fn move_target(
        &self,
        w: &mason_engine::World,
        t: &Task,
        from: &str,
        to: Option<&str>,
        force: bool,
    ) -> Result<String, String> {
        let st = self.proxy_states_at(w, t, crate::usage::now_secs());
        crate::moves::pick(&self.accounts, &st, &self.proxy_request(t), from, to, force)
    }

    /// The proxy's answer for each queued task that waits for a session: where it would go, or
    /// every account it skipped and why. For `mason resources`.
    pub fn proxy_waits(&self, w: &mason_engine::World) -> Vec<(TaskId, crate::proxy::Choice)> {
        let free = self.routing_free(w);
        let holds = self.proxy_holds();
        let now_s = crate::usage::now_secs();
        let mut pace = std::collections::HashMap::new();
        w.tasks
            .values()
            .filter(|t| {
                t.state == State::Queued && t.activity == Activity::Waiting(WaitReason::Slot)
            })
            .map(|t| {
                let st = self.proxy_states(t, &free, &holds, now_s, &mut pace, w);
                (
                    t.id,
                    crate::proxy::select(&self.accounts, &st, &self.proxy_request(t)),
                )
            })
            .collect()
    }

    /// Will this task's current step want an LLM session? Only an agent step
    /// does; a test or landing step that has not yet asked for its resources
    /// must not hold a session back from a task that is waiting for one.
    pub(crate) fn step_needs_session(&self, t: &Task) -> bool {
        let def = self
            .pinned_def(&t.def)
            .filter(|_| !t.def.is_empty())
            .unwrap_or_else(|| self.current_def(t.project));
        match def.step(&t.step) {
            Some(s) => s.kind == mason_definition::StepType::Agent,
            None => matches!(
                t.state,
                State::Exploring | State::Developing | State::Review
            ),
        }
    }

    /// Is this queued task held back because its project's check queue is long (s256)? The
    /// count of the project's `run_check` and test-suite requests that wait, and the limit.
    /// Tasks already admitted are not asked; an urgent one is never held.
    pub fn check_hold(&self, w: &mason_engine::World, t: &Task) -> Option<(usize, u32)> {
        self.check_hold_with(w, t, self)
    }

    /// [`Self::check_hold`], asking `reads` for the class limit.
    pub(crate) fn check_hold_with(
        &self,
        w: &mason_engine::World,
        t: &Task,
        reads: &dyn crate::rowreads::RowReads,
    ) -> Option<(usize, u32)> {
        if t.priority == Priority::Urgent || crate::redfix::is_red_fix(t) {
            return None;
        }
        let def = self.current_def(t.project);
        let suite_slots = reads
            .limit("test-suite")
            .or_else(|| def.resources.get("test-suite").copied())
            .unwrap_or(1);
        let waiting = w
            .waits
            .values()
            .filter(|x| {
                w.tasks.get(&x.task).is_some_and(|o| o.project == t.project)
                    && matches!(x.class_name().as_str(), "test-suite" | "test-small")
            })
            .count();
        check_hold_decision(waiting, def.max_check_queue, suite_slots)
    }

    /// Is this task held back from admission because the project's last post-land run was red
    /// (`verify = "after"`, #1673)? Says why. An urgent task (the fix) is never held; tasks
    /// already started are not asked. A red of known reds with a fix going holds nothing
    /// ([`crate::redlane::known_reds_fixes`], #4343).
    pub fn post_land_admission_hold(&self, t: &Task) -> Option<String> {
        self.post_land_admission_hold_at(t, now_ms())
    }

    /// [`Daemon::post_land_admission_hold`] as it is at `now` (ms).
    pub fn post_land_admission_hold_at(&self, t: &Task, now: u64) -> Option<String> {
        if t.priority == Priority::Urgent || crate::redfix::is_red_fix(t) {
            return None;
        }
        match self.world() {
            Ok(w) => self.post_land_hold_reason(&w, t.project, now),
            Err(_) => self.holding_post_land(t.project, now).map(|h| h.reason),
        }
    }

    /// The project's post-land hold, while it is inside `post_land_hold_max_s` (#4344). Past
    /// it new work starts again; the hold stays and still bars landing alone.
    fn holding_post_land(&self, pid: ProjectId, now: u64) -> Option<crate::landing::PostLandHold> {
        let max_s = self.project(pid).map_or(0, |p| p.post_land_hold_max_s);
        self.landing
            .post_land_hold(pid)
            .filter(|h| !h.past_limit(max_s, now))
    }

    /// Why the project's post-land hold holds it, if it does.
    fn post_land_hold_reason(
        &self,
        w: &mason_engine::World,
        pid: ProjectId,
        now: u64,
    ) -> Option<String> {
        let h = self.holding_post_land(pid, now)?;
        crate::redlane::known_reds_fixes(self, w, pid, &h.red)
            .is_none()
            .then_some(h.reason)
    }

    /// The queued task that goes next, if an LLM session is free for it.
    pub fn next_admission(&self, w: &mason_engine::World) -> Option<TaskId> {
        self.admission(w).map(|(t, _)| t)
    }

    /// [`Daemon::next_admission`] and the account the provider proxy chose for it.
    pub fn admission(&self, w: &mason_engine::World) -> Option<(TaskId, String)> {
        let in_flight = crate::file_hold::InFlightCache::default();
        let order = crate::blockers::QueueOrder::of(w);
        // Accounts are separate: a full one holds back only its own projects.
        let free = self.routing_free(w);
        let holds = self.proxy_holds();
        let now_s = crate::usage::now_secs();
        let pace_cache = std::cell::RefCell::new(std::collections::HashMap::new());
        // The provider proxy picks the account; a task it finds none for waits (task 1641).
        let chosen: std::cell::RefCell<std::collections::HashMap<TaskId, String>> =
            Default::default();
        // The red pause and the post-land hold are the same for every task of a project.
        let red_held: std::cell::RefCell<std::collections::HashMap<ProjectId, (bool, bool)>> =
            Default::default();
        let red_held = |p: ProjectId| {
            *red_held.borrow_mut().entry(p).or_insert_with(|| {
                (
                    crate::redlane::project_pause(self, w, p, now_ms()).is_some(),
                    self.post_land_hold_reason(w, p, now_ms()).is_some(),
                )
            })
        };
        let picked = w
            .tasks
            .values()
            .filter(|t| {
                t.state == State::Queued && t.activity == Activity::Waiting(WaitReason::Slot)
            })
            .filter(|t| {
                let st =
                    self.proxy_states(t, &free, &holds, now_s, &mut pace_cache.borrow_mut(), w);
                let req = self.proxy_request(t);
                self.note_routing_alert(&st, &req);
                match crate::proxy::select(&self.accounts, &st, &req) {
                    crate::proxy::Choice::Use { account, .. } => {
                        // Shadow only: logs what measured statistics would have preferred.
                        crate::learning::shadow_observe(self, t.id, &account, &st, &req);
                        chosen.borrow_mut().insert(t.id, account);
                        true
                    }
                    // Every account it may use is held: it is admitted and waits at the hold's
                    // gate, with the hold's text.
                    crate::proxy::Choice::Wait { .. } => {
                        match crate::proxy::held_fallback(&self.accounts, &st, &req) {
                            Some(account) => {
                                chosen.borrow_mut().insert(t.id, account);
                                true
                            }
                            None => false,
                        }
                    }
                }
            })
            // A pause on claims (or on everything) holds a project's queue back.
            .filter(|t| {
                let name = self.project(t.project).map_or("", |p| p.id.as_str());
                crate::attention::paused(self, name, crate::attention::What::Claim).is_none()
            })
            // A project with a live red fix admits nothing else until it is on the base, or
            // the pause's cap passes (`red_pause_max_s`). The fix itself passes every hold
            // below, whatever its priority.
            .filter(|t| {
                crate::redfix::is_red_fix(t)
                    || w.owner_actions.contains_key(&t.id)
                    || !red_held(t.project).0
            })
            // A project whose last post-land run was red admits nothing new but the fix (an
            // urgent task); tasks already started go on (#1673).
            .filter(|t| {
                t.priority == Priority::Urgent
                    || crate::redfix::is_red_fix(t)
                    || !red_held(t.project).1
            })
            // A project whose agent cannot be started claims nothing (s1287).
            .filter(|t| !crate::agentbin::holds_claims(self, t.project))
            // A project whose check queue is long starts nothing new (s256).
            .filter(|t| self.check_hold(w, t).is_none())
            // A task that changes the same files as one in testing, review or landing waits
            // for it to land (s398).
            .filter(|t| self.file_hold_with(w, t, &in_flight).is_none())
            // A project at its `max_in_flight` starts nothing, urgent included (#1275).
            .filter(|t| self.in_flight_hold_for(w, t).is_none())
            // New work waits while tasks wait downstream for a runner or landing (#3129).
            .filter(|t| self.flow_hold(w, t).is_none())
            // (A usage window that will not last, or too much context parked on checks, is
            // an account's state for the proxy above, #1526.)
            // Priority, then most queued dependents, then age (`blockers::AdmissionKey`).
            .min_by_key(|t| order.key(t))
            .map(|t| t.id)?;
        let account = chosen.borrow().get(&picked).cloned()?;
        Some((picked, account))
    }

    /// What a `mason run` made on behalf of `task` is ranked by: the steps
    /// remaining from the step the task is in now, and its priority. `None`
    /// for a task that does not exist or is finished or not running a step.
    /// The stall thresholds of a live task's project, for its `mason run` children
    /// (both off for a person's command and for an unknown task).
    pub fn stall_thresholds(&self, task: TaskId) -> crate::watch::Thresholds {
        self.lease_standing(task)
            .and_then(|_| {
                let w = self.world().ok()?;
                let p = self.project(w.tasks.get(&task)?.project)?;
                Some(crate::watch::Thresholds::new(p.cont_after, p.kill_after))
            })
            .unwrap_or_default()
    }

    /// The name of the project a task belongs to.
    pub fn task_project_name(&self, task: TaskId) -> Option<String> {
        let w = self.world().ok()?;
        let t = w.tasks.get(&task)?;
        self.project(t.project).map(|p| p.id.clone())
    }

    /// The wait line for a task others wait on: for a queued task, that it goes ahead of
    /// same-priority tasks fewer wait on; for a running one with the credit, "starts 30 min
    /// early: #A, #B wait on it".
    pub fn unblock_credit_line(&self, task: TaskId) -> Option<String> {
        let w = self.world().ok()?;
        if w.tasks.get(&task)?.state == State::Queued {
            return crate::blockers::dependents_line(&w, task);
        }
        crate::blockers::credit_line(&w, task, self.unblock_credit_ms)
    }

    pub fn lease_standing(&self, task: TaskId) -> Option<crate::sched::Standing> {
        let w = self.world().ok()?;
        let t = w.tasks.get(&task)?;
        if t.state.is_terminal() || !t.state.is_step() {
            return None;
        }
        let def = self.current_def(t.project);
        Some(crate::sched::Standing {
            steps_remaining: mason_definition::graph::steps_remaining(&def, &t.step),
            priority: t.priority as u8,
            started_at: crate::blockers::ranked_start(&w, t, self.unblock_credit_ms),
            red_fix: crate::redfix::is_red_fix(t),
        })
    }

    /// The scheduling rank of a task about to run `step` (Part 7): not
    /// interactive, steps remaining on the shortest path to landed, tracker
    /// priority, enqueue time, task id.
    pub fn rank_for(
        &self,
        t: &Task,
        def: &mason_definition::Definition,
        step: &str,
    ) -> mason_scheduler::Rank {
        let jump = self.project(t.project).is_some_and(|p| p.priority_jump);
        let rank = mason_scheduler::Rank::new(
            false,
            mason_definition::graph::steps_remaining(def, step),
            t.priority as u8,
            self.world()
                .map_or(t.started_at.unwrap_or(t.enqueued_at).0, |w| {
                    crate::blockers::ranked_start(&w, t, self.unblock_credit_ms)
                }),
            t.id.0,
            jump,
        );
        // No `[remote_runs]`: a node is the only other host, so a freed node slot goes to this
        // task before work that could have gone to GitHub.
        let rank = if self
            .project(t.project)
            .is_some_and(|p| p.services.remote.is_none())
        {
            rank.node_only()
        } else {
            rank
        };
        let landing = def
            .step(step)
            .is_some_and(|s| s.kind == mason_definition::StepType::Landing);
        let rank = if landing { rank.landing() } else { rank };
        // A red fix's work goes ahead of everything else in every queue.
        if crate::redfix::is_red_fix(t) {
            rank.red_fix()
        } else {
            rank
        }
    }

    /// Where a task starts and why, from the definition in force now (Part 4,
    /// "Skipping exploration"). The definition's `explored_entry` is what makes
    /// skipping possible at all.
    pub fn entry_for(&self, t: &Task) -> Entry {
        let def = self.current_def(t.project);
        // A submitted branch (`mason task submit`) is finished work: it starts at the test step.
        if crate::submit::is_submitted(self, t.id.0) || crate::repay::is_repay(self, t.id.0) {
            if let Some(step) = def
                .steps
                .iter()
                .find(|s| s.kind == mason_definition::StepType::Test)
            {
                return Entry {
                    def: def.hash.clone(),
                    step: step.name.clone(),
                    state: step.category,
                    route: Route::Flag,
                };
            }
        }
        let route = self.choose_route(t, &def);
        let step = def
            .entry(route.skipped_exploring())
            .or_else(|| def.step(&def.start))
            .expect("a validated definition has its start step");
        Entry {
            def: def.hash.clone(),
            step: step.name.clone(),
            state: step.category,
            route,
        }
    }

    fn choose_route(&self, t: &Task, def: &mason_definition::Definition) -> Route {
        // Without an explored_entry a project always explores; so does "Explore anyway".
        if def.explored_entry.is_none() || t.force_explore {
            return Route::Explore;
        }
        // The flag counts only from the owner and the owner's agents (or once approved).
        if t.explored_counts() {
            return Route::Flag;
        }
        // The deterministic check: no model, and anything uncertain explores.
        if let Some(idx) = self.file_index(t.project) {
            if mason_definition::clarity::check(&t.body, &|p| idx.exists(p)).clear {
                return Route::Clarity;
            }
        }
        // The project may add a classifier for tasks the rules cannot call.
        if let Some(cmd) = self
            .project(t.project)
            .and_then(|p| p.clarity_classifier.as_deref())
        {
            if crate::jobs::classify(cmd, &t.body) {
                return Route::Classifier;
            }
        }
        Route::Explore
    }

    /// Resume what was in flight: a job for every open step run. This is the
    /// normal path after a restart, not a repair, so it files no bug.
    pub fn recover(self: &Arc<Self>) {
        if let Ok(w) = self.store.world() {
            let now = std::time::Instant::now();
            // A command that kept running under its host through the restart is stopped at
            // its limit even while its job waits in the queue for a lease (#2399).
            let holds = crate::hostholds::running_holds(&self.cfg.hosts_dir());
            for r in w.step_runs.values().filter(|r| r.outcome.is_none()) {
                for h in holds.iter().filter(|h| h.run == Some(r.id.0)) {
                    if let Some(l) = h.limit_s {
                        crate::jobs::watch_limit(
                            &h.dir,
                            Duration::from_secs(l),
                            Arc::new(std::sync::atomic::AtomicBool::new(false)),
                        );
                    }
                }
                self.recovered
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(r.id, now);
                self.start_job(r.task, r.step, r.id);
            }
        }
        // Cleanup after landing is an effect too, and it can be lost to a crash.
        let d = self.clone();
        let _ = self.pool.spawn(move || d.recover_cleanup());
        self.admit();
    }

    /// Remove the worktree and branch of any task that is finished with them
    /// (landed, or cancelled with its branch to be deleted) but still has them.
    /// Safe to repeat; part of normal recovery, so it files no bug.
    fn recover_cleanup(self: &Arc<Self>) {
        use mason_landing::git;
        let Ok(w) = self.world() else { return };
        let done = |t: &Task| {
            t.state == State::Landed || (t.state == State::Canceled && !t.cancel_keeps_branch)
        };
        let mut stale: Vec<TaskId> = vec![];
        for (pid, p) in &self.projects() {
            let refs = git::run(
                &p.path,
                &[
                    "for-each-ref",
                    "--format=%(refname:short)",
                    &format!("refs/heads/mason/{}/", p.id),
                ],
            )
            .unwrap_or_default();
            for b in refs.lines() {
                if let Some(n) = b.rsplit("/t").next().and_then(|x| x.parse::<u64>().ok()) {
                    if w.tasks
                        .get(&TaskId(n))
                        .is_some_and(|t| t.project == *pid && done(t))
                    {
                        stale.push(TaskId(n));
                    }
                }
            }
            for e in std::fs::read_dir(self.cfg.worktrees_dir().join(&p.id))
                .into_iter()
                .flatten()
                .flatten()
            {
                if let Ok(n) = e.file_name().to_string_lossy().parse::<u64>() {
                    if w.tasks
                        .get(&TaskId(n))
                        .is_some_and(|t| t.project == *pid && done(t))
                    {
                        stale.push(TaskId(n));
                    }
                }
            }
        }
        stale.sort();
        stale.dedup();
        for t in stale {
            crate::jobs::cleanup(self, t, true);
        }
    }

    pub fn task_dir(&self, task: TaskId) -> PathBuf {
        self.cfg.task_dir(task.0)
    }

    /// Wake the sockets when the compile queue changes: who holds a slot, who
    /// waits and why. Interactive callers and gate readings change it without an
    /// event, and the monitor's home page shows it.
    fn spawn_compile_watch(self: &Arc<Self>) {
        let mut last = String::new();
        let mut tracker = crate::hung::Tracker::default();
        let mut read_at: Option<std::time::Instant> = None;
        let mut due: Vec<String> = vec![];
        crate::bg::spawn_loop(self, "compile-watch", move |weak| {
            crate::bg::sleep(std::time::Duration::from_secs(2));
            let Some(d) = weak.upgrade() else {
                return false;
            };
            // Holders that stopped making progress, every so often.
            if read_at.is_none_or(|t| t.elapsed() >= crate::hung::EVERY) {
                read_at = Some(std::time::Instant::now());
                crate::hung::check(&d, &mut tracker, now_ms());
                crate::hung::sample_hosts(&d, now_ms());
                crate::jobs::stop_overlong_runs(&d, now_ms());
                crate::hostedcheck::stop_unwanted(&d);
                crate::node_exec::keep_alive(&d);
                crate::remote::reap_adopted(&d);
                crate::remote::reap_untracked(&d);
            }
            // An account's check falls due, or its window resets, with no event to say so.
            let (lifted, waiting) = crate::holds::due_accounts(&d, now_ms());
            if lifted || waiting.iter().any(|a| !due.contains(a)) {
                d.admit();
            }
            due = waiting;
            let c = d.broker.compilation();
            let mut now = format!("{} {}", c.limit, c.used);
            for h in &c.running {
                now.push_str(&format!("|{}:{}", h.label, h.idle_ms / 60_000));
            }
            now.push_str(&format!("|{}", c.notes.len()));
            for w in &c.pending {
                now.push_str(&format!("|{}:{}", w.label, w.cause));
            }
            if now != last {
                last = now;
                d.poke();
            }
            true
        });
    }

    /// Notice a red develop that was fixed, or that the checks of several tasks show (#1023).
    fn spawn_red_watch(self: &Arc<Self>) {
        let every = self
            .cfg
            .sweep_interval
            .max(std::time::Duration::from_secs(60));
        crate::bg::spawn_loop(self, "red-watch", move |weak| {
            crate::bg::sleep(every);
            let Some(d) = weak.upgrade() else {
                return false;
            };
            crate::redwatch::pass(&d);
            true
        });
    }

    /// Test a push to the base that no landing made, at once (#3172).
    fn spawn_outside_push_watch(self: &Arc<Self>) {
        let every = self
            .cfg
            .sweep_interval
            .max(std::time::Duration::from_secs(60));
        crate::bg::spawn_loop(self, "outside-push", move |weak| {
            crate::bg::sleep(every);
            let Some(d) = weak.upgrade() else {
                return false;
            };
            crate::outside_push::pass(&d);
            true
        });
    }

    /// Check the base tip that has no verdict (#4318).
    fn spawn_base_verdict_check(self: &Arc<Self>) {
        let every = self
            .cfg
            .sweep_interval
            .max(std::time::Duration::from_secs(60));
        crate::bg::spawn_loop(self, "base-verdict", move |weak| {
            crate::bg::sleep(every);
            let Some(d) = weak.upgrade() else {
                return false;
            };
            if d.ready_to_admit() {
                crate::base_verdict::pass(&d);
            }
            true
        });
    }

    fn spawn_sweeper(self: &Arc<Self>) {
        let every = self.cfg.sweep_interval;
        // Test daemons left behind are looked for now and then, and not by a young daemon.
        let mut looked = std::time::Instant::now();
        crate::bg::spawn_loop(self, "sweeper", move |weak| {
            crate::bg::sleep(every);
            let Some(d) = weak.upgrade() else {
                return false;
            };
            crate::sweep::sweep_once(&d);
            if looked.elapsed() >= crate::test_orphans::EVERY {
                crate::test_orphans::sweep();
                looked = std::time::Instant::now();
            }
            true
        });
    }
}

/// Free LLM sessions to promise (#765). A task between steps or about to launch (`unclaimed`) is
/// reserved a session; one whose agent is parked on a check (`parked`) is not, since it holds none
/// and a check can take an hour. Parking must not let tasks grow without bound, so at most
/// `limit + park_extra` (default: half the limit, #1526) tasks are in agent steps at once. A parked agent that
/// comes back is `unclaimed` again, so it is served before any new admission.
pub fn sessions_free(
    limit: u32,
    used: u32,
    unclaimed: u32,
    parked: u32,
    park_extra: Option<u32>,
) -> u32 {
    let by_sessions = limit.saturating_sub(used).saturating_sub(unclaimed);
    let cap = limit
        .saturating_add(park_extra.unwrap_or_else(|| crate::pacing::default_park_extra(limit)));
    let by_cap = cap
        .saturating_sub(used)
        .saturating_sub(unclaimed)
        .saturating_sub(parked);
    by_sessions.min(by_cap)
}

/// The limit on waiting checks: `max_check_queue` of the definition (0 turns it off), else twice
/// the test-suite slots. A task is held when more than that many wait; `None` when it is not.
pub fn check_hold_decision(
    waiting: usize,
    max_check_queue: Option<u32>,
    suite_slots: u32,
) -> Option<(usize, u32)> {
    let limit = match max_check_queue {
        Some(n) => n,
        None => suite_slots.saturating_mul(2),
    };
    (limit > 0 && waiting > limit as usize).then_some((waiting, limit))
}

/// Clears `admitting` on every way out of `admit`.
struct AdmitReset<'a>(&'a AtomicBool);

impl Drop for AdmitReset<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// A repository's lock that remembers who holds it: the place in the code that took it and when.
/// Only for saying what git work is stuck on; it adds no way to take the lock out of turn.
#[derive(Clone, Default)]
pub struct RepoLock {
    m: Arc<Mutex<()>>,
    who: Arc<Mutex<Option<(String, u64)>>>,
}

pub struct RepoGuard<'a> {
    _g: std::sync::MutexGuard<'a, ()>,
    who: &'a Mutex<Option<(String, u64)>>,
}

impl Drop for RepoGuard<'_> {
    fn drop(&mut self) {
        *self.who.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl RepoLock {
    /// Take the lock, labelled with the caller's file and line.
    #[track_caller]
    pub fn lock(&self) -> std::sync::LockResult<RepoGuard<'_>> {
        let loc = std::panic::Location::caller();
        let label = format!(
            "{}:{}",
            loc.file().rsplit('/').next().unwrap_or(loc.file()),
            loc.line()
        );
        let (g, poisoned) = match self.m.lock() {
            Ok(g) => (g, false),
            Err(e) => (e.into_inner(), true),
        };
        *self.who.lock().unwrap_or_else(|e| e.into_inner()) = Some((label, now_ms()));
        let guard = RepoGuard {
            _g: g,
            who: &self.who,
        };
        if poisoned {
            Err(std::sync::PoisonError::new(guard))
        } else {
            Ok(guard)
        }
    }

    /// Take the lock only if it is free right now, labelled like `lock`.
    #[track_caller]
    pub fn try_lock(&self) -> std::sync::TryLockResult<RepoGuard<'_>> {
        use std::sync::TryLockError;
        let loc = std::panic::Location::caller();
        let label = format!(
            "{}:{}",
            loc.file().rsplit('/').next().unwrap_or(loc.file()),
            loc.line()
        );
        let (g, poisoned) = match self.m.try_lock() {
            Ok(g) => (g, false),
            Err(TryLockError::Poisoned(e)) => (e.into_inner(), true),
            Err(TryLockError::WouldBlock) => return Err(TryLockError::WouldBlock),
        };
        *self.who.lock().unwrap_or_else(|e| e.into_inner()) = Some((label, now_ms()));
        let guard = RepoGuard {
            _g: g,
            who: &self.who,
        };
        if poisoned {
            Err(TryLockError::Poisoned(std::sync::PoisonError::new(guard)))
        } else {
            Ok(guard)
        }
    }

    pub fn holder(&self) -> Option<(String, u64)> {
        self.who.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

#[cfg(test)]
mod admission_tests {
    use super::check_hold_decision;

    #[test]
    fn a_long_check_queue_holds_the_next_task_and_a_short_one_does_not() {
        // The default is twice the test-suite slots: 2 slots, a limit of 4.
        assert_eq!(check_hold_decision(5, None, 2), Some((5, 4)));
        assert_eq!(
            check_hold_decision(4, None, 2),
            None,
            "at the limit is not over it"
        );
        assert_eq!(check_hold_decision(0, None, 2), None);
        // The definition's own limit; 0 turns it off.
        assert_eq!(check_hold_decision(3, Some(2), 2), Some((3, 2)));
        assert_eq!(check_hold_decision(3, Some(3), 2), None);
        assert_eq!(check_hold_decision(500, Some(0), 2), None);
        // No test-suite slots at all is not a reason to hold everything.
        assert_eq!(check_hold_decision(500, None, 0), None);
    }
}

/// The most labels a late wake keeps.
const LATE_MARKS: usize = 8;

/// The worst stall since the last health check.
pub struct LateWindow {
    /// How late the wake was (ms; 0: no stall).
    pub worst_ms: u64,
    /// The work the stall is put down to.
    pub work: &'static str,
    /// The 1-minute load average when it was recorded, percent of the CPUs (capped at 100).
    pub load_pct: Option<u32>,
    /// The labels marked on the loop thread during it.
    pub marks: Vec<&'static str>,
}

impl Default for LateWindow {
    fn default() -> Self {
        Self {
            worst_ms: 0,
            work: "none",
            load_pct: None,
            marks: Vec::new(),
        }
    }
}

/// The work last marked, the thread that marked it and when.
#[derive(Clone, Copy)]
pub(crate) struct WorkMark {
    label: &'static str,
    thread: std::thread::ThreadId,
    at: Instant,
}

/// The label a stall of `late` may name: the mark, only if it was set on the recording thread
/// (the loop) within the stall window; otherwise `unknown`.
pub(crate) fn window_label(
    mark: &WorkMark,
    me: std::thread::ThreadId,
    late: Duration,
    now: Instant,
) -> &'static str {
    // `none` is the mark a daemon starts with: it names no work.
    if mark.label != "none"
        && mark.thread == me
        && now.saturating_duration_since(mark.at) <= late + Duration::from_millis(50)
    {
        mark.label
    } else {
        "unknown"
    }
}

#[cfg(test)]
mod window_label_tests {
    use super::{window_label, WorkMark};
    use std::time::{Duration, Instant};

    fn mark(thread: std::thread::ThreadId, at: Instant) -> WorkMark {
        WorkMark {
            label: "disk-probe",
            thread,
            at,
        }
    }

    #[test]
    fn only_a_recent_mark_on_the_same_thread_is_named() {
        let me = std::thread::current().id();
        let now = Instant::now();
        let late = Duration::from_millis(700);
        assert_eq!(window_label(&mark(me, now), me, late, now), "disk-probe");
        let other = std::thread::spawn(|| std::thread::current().id())
            .join()
            .unwrap();
        assert_eq!(window_label(&mark(other, now), me, late, now), "unknown");
        let old = now.checked_sub(Duration::from_secs(10)).unwrap_or(now);
        if old != now {
            assert_eq!(window_label(&mark(me, old), me, late, now), "unknown");
        }
    }
}

#[cfg(test)]
mod park_tests {
    use super::sessions_free;

    #[test]
    fn parked_agents_do_not_hold_sessions_back() {
        // llm = 2, two parked: a third queued task is admitted. The default `park_extra` is
        // half the limit (1), so the cap is 3 tasks in agent steps: one more.
        assert_eq!(sessions_free(2, 0, 0, 2, None), 1);
        // With the old default (the whole limit) both free sessions were promised.
        assert_eq!(sessions_free(2, 0, 0, 2, Some(2)), 2);
    }

    #[test]
    fn returning_agents_go_before_new_admissions() {
        // Both checks returned: one holds a session, the other waits (unclaimed): no admission.
        assert_eq!(sessions_free(2, 1, 1, 0, None), 0);
        // Once the first finishes its step, the waiting one is still reserved the session.
        assert_eq!(sessions_free(2, 0, 1, 0, None), 1);
        assert_eq!(sessions_free(2, 1, 1, 0, None), 0);
    }

    #[test]
    fn park_extra_caps_tasks_in_agent_steps() {
        // llm = 2, park_extra = 1: one working + two parked = 3, no fourth.
        assert_eq!(sessions_free(2, 1, 0, 2, Some(1)), 0);
        // Two parked and one working leaves room under a cap of 4 (`park_extra` 2), not under
        // the default cap of 3.
        assert_eq!(sessions_free(2, 1, 0, 2, Some(2)), 1);
        assert_eq!(sessions_free(2, 1, 0, 2, None), 0);
        assert_eq!(sessions_free(2, 0, 0, 2, Some(1)), 1);
    }

    #[test]
    fn a_task_between_steps_counts_as_unclaimed() {
        assert_eq!(sessions_free(2, 0, 1, 0, None), 1);
        assert_eq!(sessions_free(2, 0, 2, 0, None), 0);
    }
}

/// Read, increment and write back the boot counter that numbers lease ids. Written through a
/// temporary file and renamed, so a crash never leaves it empty. It wraps to 1 before the id's
/// 21 epoch bits run out; 0 is never used (that is an unseeded ledger).
fn next_lease_epoch(path: &std::path::Path) -> Result<u64, String> {
    let last = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| t.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let next = if last >= mason_scheduler::Ledger::MAX_EPOCH {
        1
    } else {
        last + 1
    };
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, format!("{next}\n"))
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(next)
}

/// The `gha` units kept for landing: the largest `[remote_runs] landing_units` of the projects
/// that name a repository (the runner pool is account-wide), else the default.
fn landing_units_of<'a>(projects: impl Iterator<Item = &'a ProjectCfg>) -> u32 {
    projects
        .filter_map(|p| p.services.remote.as_ref().map(|r| r.landing_units))
        .max()
        .unwrap_or(crate::sched::DEFAULT_LANDING_UNITS)
}
