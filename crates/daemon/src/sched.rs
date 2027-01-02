// SPDX-License-Identifier: GPL-3.0-or-later

//! The broker: one place that decides who gets a contended resource, for every
//! project at once (Part 7). The decisions come from `mason-scheduler`; the
//! kernel file locks come from `mason-resources`. This module joins them to
//! the daemon: step jobs wait here for their resources, interactive callers
//! (`mason run --needs`) queue here ahead of pipeline work, and every wait can
//! say why.

use crate::cpu::CpuSource;
use crate::disk::DiskSource;
use crate::policyd::PolicySource;
use crate::stall::StallSource;
use mason_core::TaskId;
use mason_resources::{Held, Locks, Take, TakeError};
use mason_scheduler::{
    explain, since, thermal_short, CpuGate, DiskGate, HeatCeiling, Kind, Ledger, Needs, PolicyGate,
    Rank, StallGate, ThermalGate, ThermalHold, WaitCause, COMPILE, GHA, GHA_MACOS, GHA_WORK,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The account of an installation with no providers.toml. Accounts become `llm:<account>` resources.
pub const DEFAULT_ACCOUNT: &str = "claude";

pub fn llm_resource(account: &str) -> String {
    format!("llm:{account}")
}

/// The name that means the whole machine, in a step's `uses`.
pub const EXCLUSIVE: &str = "exclusive";

/// `resources.toml` in the config directory: machine-wide facts.
///
/// ```toml
/// [llm]      # sessions per provider account
/// claude = 2
/// [machine]  # classes held by kernel file locks; `compile` has no count unless set here
/// compile = 4
/// [pools]    # leased by capability: simulators, phones, staging
/// simulator = 2
/// [memory]
/// floor_mb = 2048
/// step_limit_mb = 32768  # the most real memory one process of a step may use before the step
///                        # is stopped (0: no limit; default: an eighth of the machine, at
///                        # least 16 GB and at most half). A suite's `memory_limit_mb` wins
/// [cpu]      # a compile starts only while CPU use is below this percent
/// compile_cpu_max = 50
/// compile_settle_s = 30  # and this long after the last compile started
/// compile_jobs = 3       # and never more than this many at once (0: no count)
/// compile_idle_kill_s = 1800  # stop a task's compile that used no CPU this long (0: never)
/// [disk]     # below this much free disk, no compile and no LLM session starts
/// floor_gb = 20
/// stall_ms = 2000        # no further compile while the build disk is this slow (0: off)
/// [owner_action]
/// close_grace_s = 60     # an owner-action task closes this long after its last tick (Undo works)
/// [order]    # who goes first when work waits for a resource
/// # Line order is fixed (#1273): priority, then when the task first started. `priority_first`
/// # and `max_wait_s` are still read and ignored, so an older file loads.
/// unblock_credit_s = 1800  # a task that queued tasks wait on ranks as if it started this much
///                          # earlier (flat, whatever the number of dependents; 0: off).
///                          # Running tasks' requests only: admission of a queued task
///                          # orders by priority, then dependent count, then age
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceCfg {
    pub llm: BTreeMap<String, u32>,
    pub machine: BTreeMap<String, u32>,
    pub pools: BTreeMap<String, u32>,
    pub memory_floor_mb: Option<u64>,
    /// The most real memory one process of a step may use (0: no limit). Read at the start.
    pub step_limit_mb: Option<u64>,
    /// A compile starts only while overall CPU use is below this percent.
    pub compile_cpu_max: u32,
    /// Seconds between compile starts, so each shows in the CPU reading before
    /// the next is decided. 0 starts every waiter the reading allows at once.
    pub compile_settle_s: u32,
    /// The most compiles at once when no `[machine] compile` is set (0: no
    /// count). A test run is a compile that then spends most of its time on
    /// disk and process launches, which CPU use does not show.
    pub compile_jobs: u32,
    /// Seconds a task's command may hold a compile slot using almost no CPU
    /// before it is stopped (0: never; it still shows as idle).
    pub compile_idle_kill_s: u32,
    /// Free space, in GB, below which nothing new starts (0: no floor).
    pub disk_floor_gb: u64,
    /// How slow an answer from the build disk, in ms, holds further compiles (0: never).
    pub disk_stall_ms: u64,
    /// How busy macOS's `syspolicyd` may be, in percent of one core, before further compiles
    /// wait (0: never). It scans each new executable's first launch.
    pub syspolicyd_max_pct: u32,
    /// The CPU speed limit, in percent, below which no further machine work starts while some
    /// is running (0: never). macOS lowers it for heat or power.
    pub thermal_min_pct: u32,
    /// The CPU die temperature, in °C, at or above which no further machine work starts while
    /// some is running (0: never). Also turns off the SMC power-limit check. Read from the SMC,
    /// since `pmset`'s speed limit stays at 100 while the package is power-limited.
    pub thermal_max_c: u32,
    /// The gates (see `GATES`) that resources.toml sets, for `mason resources`.
    pub from_file: std::collections::BTreeSet<String>,
    /// Seconds a waiting exclusive request freezes ordinary work before it gives that up, and
    /// work runs again until the machine drains (0: no bound), `[order] exclusive_max_wait_s`.
    pub exclusive_max_wait_s: u64,
    /// Seconds an exclusive request may keep a landing's work back: a waiting one then lets it
    /// past, and one that has held the machine that long lets one short landing build run
    /// beside it (0: neither), `[order] exclusive_landing_wait_s` (#5011).
    pub exclusive_landing_wait_s: u64,
    /// How long a waiting runner-pool request sets its units aside before smaller requests that
    /// fit may pass it (0: no bound), `[order] pool_reserve_max_s` (#1960).
    pub pool_reserve_max_s: u64,
    /// Seconds with no unlanded landing batch waiting or holding before the `test-suite` slot
    /// kept for one goes to other work (0: never), `[order] landing_keep_idle_s` (#4621).
    pub landing_keep_idle_s: u64,
    /// The order of the work classes, `[order] classes` (#3121).
    pub class_order: mason_scheduler::ClassOrder,
    /// Runner units maintenance work is guaranteed, `[order] maintenance_min` (default 1).
    pub maintenance_min: Option<u32>,
    /// The percent of the free runner units one flexible request takes while others wait,
    /// `[order] gha_task_share_pct`. `None`: an equal share.
    pub gha_task_share_pct: Option<u32>,
    /// Origins (`[order] exclusive_origins`) that may take the whole machine with `--exclusive`
    /// when they are not a person. Any other non-person request is bounded to all `compile`
    /// units but one instead (#4973).
    pub exclusive_origins: Vec<String>,
    /// Seconds a task's `mason run` may hold `compile` or `test-suite` units while a test step,
    /// a check or a landing waits for them before it is stopped (`[order] task_run_hold_max_s`,
    /// 0: never).
    pub task_run_hold_max_s: u64,
    /// The same bound for a run that is not a task's, such as a person's `mason run`
    /// (`[order] person_run_hold_max_s`, 0, the default: never).
    pub person_run_hold_max_s: u64,
    /// Seconds a task that queued tasks are blocked on counts as started earlier
    /// (`[order] unblock_credit_s`, 0: off).
    pub unblock_credit_s: u64,
    /// Seconds an owner-action task stays open after the owner ticked its last open item, so
    /// an Undo still applies (`[owner_action] close_grace_s`, #2328).
    pub owner_close_grace_s: u64,
}

/// The default `owner_action.close_grace_s`: one minute.
pub const DEFAULT_OWNER_CLOSE_GRACE_S: u64 = 60;

/// The default `order.unblock_credit_s`: half an hour.
pub const DEFAULT_UNBLOCK_CREDIT_S: u64 = 1800;

/// The origin `mason run` reports under `MASON_TASK`.
pub const TASK_ORIGIN: &str = "task";

/// The default `order.task_run_hold_max_s`: half an hour.
pub const DEFAULT_TASK_RUN_HOLD_MAX_S: u64 = 1800;

/// How long a test step, check or landing must have waited before a task's `mason run` that
/// holds the units it wants is stopped.
pub const TASK_RUN_WAITER_MIN_MS: u64 = 5 * 60 * 1000;

/// The size of the `gha-debt` pool until a payment sets the project's `[remote_runs] debt_units`.
pub const DEFAULT_DEBT_CAP_UNITS: u32 = 4;

/// How many `gha` units are kept for landing until a project sets `[remote_runs] landing_units`:
/// work other than a landing's never holds the last of them.
pub const DEFAULT_LANDING_UNITS: u32 = 1;

/// This machine's class for test runs; a landing batch has one slot of it to itself.
const TEST_SUITE: &str = "test-suite";

/// The batch whose verification round started the host in `dir`, if one did.
fn batch_of_host(dir: &Path) -> Option<u64> {
    let name = dir.file_name().and_then(|n| n.to_str());
    name.and_then(crate::hostholds::round_batch)
}

/// The dynamic landing/release reserve of the `gha` pool. A `cap` of 0 keeps the static
/// `landing_units`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReservePolicy {
    /// `[order] reserve_max_units`: the most units the reserve ever holds.
    pub cap: u32,
    /// `[order] landing_lookahead_s`, in ms.
    pub landing_ms: u64,
    /// `[order] release_lookahead_s`, in ms.
    pub release_ms: u64,
}

/// Something expected to need runner units: a task whose test step should end (its landing
/// follows) or a release, with the units it expects to want.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Forecast {
    pub ends_at_ms: u64,
    pub units: u32,
    pub release: bool,
}

/// The units to reserve at `now_ms`: the expected units of every item whose end is within its
/// lookahead, and which ended no longer ago than that lookahead (a reserve nobody used is
/// then given back), at most `policy.cap`.
pub fn reserve_for(items: &[Forecast], now_ms: u64, policy: &ReservePolicy) -> u32 {
    let sum: u64 = items
        .iter()
        .filter(|f| {
            let look = if f.release {
                policy.release_ms
            } else {
                policy.landing_ms
            };
            look > 0
                && f.ends_at_ms <= now_ms.saturating_add(look)
                && now_ms <= f.ends_at_ms.saturating_add(look)
        })
        .map(|f| u64::from(f.units))
        .sum();
    sum.min(u64::from(policy.cap)) as u32
}

/// The default `order.pool_reserve_max_s`: ten minutes.
pub const DEFAULT_POOL_RESERVE_MAX_S: u64 = 600;

/// The default `order.landing_keep_idle_s`: ten minutes.
pub const DEFAULT_LANDING_KEEP_IDLE_S: u64 = 600;

/// The default `order.exclusive_max_wait_s`: ten minutes.
pub const DEFAULT_EXCLUSIVE_MAX_WAIT_S: u64 = 600;
/// The default `order.exclusive_landing_wait_s`: five minutes.
pub const DEFAULT_EXCLUSIVE_LANDING_WAIT_S: u64 = 300;

/// The default `compile_cpu_max`: half the machine.
pub const DEFAULT_COMPILE_CPU_MAX: u32 = 50;

/// The default `compile_settle_s`: twice the time the CPU reading averages over.
pub const DEFAULT_COMPILE_SETTLE_S: u32 = 30;

/// The default `compile_idle_kill_s`: half an hour without CPU is a hang, not a
/// slow test (the slowest of MASON's own tests waits seconds, not minutes).
pub const DEFAULT_COMPILE_IDLE_KILL_S: u32 = 1800;

/// The default `compile_jobs`.
pub const DEFAULT_COMPILE_JOBS: u32 = 3;

/// The default `disk_stall_ms`. Healthy disks answered in under 250 ms even with
/// the machine loaded; the stalls this exists for lasted 20 seconds and more.
pub const DEFAULT_DISK_STALL_MS: u64 = 2000;

/// The default `syspolicyd_max_pct`: three cores. A quiet machine reads under 50%; the
/// 2026-11-16 session loss came at 640 to 770%, and a single cold workspace build's test run
/// reaches about 100 to 200%.
pub const DEFAULT_SYSPOLICYD_MAX_PCT: u32 = 300;

/// The default `thermal_min_pct`. A cool machine reads 100; before the 2026-11-18 resets the
/// owner's iMac Pro read 51 and 27 under light load.
pub const DEFAULT_THERMAL_MIN_PCT: u32 = 80;

/// The default size of the `gha` pool: every GitHub job a remote run uses (#700).
pub const DEFAULT_GHA: u32 = 16;

/// The default size of the `gha-macos` pool: the macOS jobs among them.
pub const DEFAULT_GHA_MACOS: u32 = 4;

/// GitHub's job limit for the account: MASON's limit and other workflows' running jobs together
/// stay under it (#766). `mason resources limit gha_ceiling N` changes it.
pub const DEFAULT_GHA_CEILING: u32 = 20;
/// The name of the ceiling in `mason resources limit` and limits.kv. It is not a pool.
pub const GHA_CEILING: &str = "gha_ceiling";

/// The share of the `gha` limit, in percent, above which a scheduled full-CI run is not started
/// (s1218). `mason resources limit gha_full_share N` changes it. It is not a pool.
pub const DEFAULT_GHA_FULL_SHARE: u32 = 50;
/// The name of the full-CI share in `mason resources limit` and limits.kv. It is not a pool.
pub const GHA_FULL_SHARE: &str = "gha_full_share";

/// Aging of waiting requests: seconds waited per priority level gained, `mason resources limit
/// age_step_s N` (0: how long a request has waited does not count). It is not a pool.
pub const AGE_STEP_S: &str = "age_step_s";
/// The most percent of a machine resource's units that interactive runs may hold while pipeline
/// work waits for it (0: no cap), `mason resources limit interactive_share N`. It is not a pool.
pub const INTERACTIVE_SHARE: &str = "interactive_share";

/// GitHub's macOS job limit for the free plan: a job on a `macos*` runner counts against this
/// as well as against `gha_ceiling` (#819).
pub const DEFAULT_GHA_MACOS_CEILING: u32 = 5;
/// The name of the macOS ceiling in `mason resources limit` and limits.kv. It is not a pool.
pub const GHA_MACOS_CEILING: &str = "gha_macos_ceiling";

/// What the account's other workflows have on GitHub's runners, running or queued, in every
/// repository the projects name (#819). Read by one poller; the broker only holds the numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OtherJobs {
    /// Jobs running, of every kind, macOS ones included. Only these hold `gha` units: GitHub's
    /// concurrency limit applies to running jobs, and a queued one occupies no runner.
    pub gha_running: u32,
    /// Jobs queued, of every kind. Shown, never booked.
    pub gha_queued: u32,
    /// Of the running ones, the jobs on macOS runners.
    pub macos_running: u32,
    /// Of the queued ones, the jobs on macOS runners. Shown, never booked.
    pub macos_queued: u32,
    /// A short label: `mason CI 5 running, star pr-gate 2 queued`.
    pub label: String,
    /// Repositories the token cannot read: their jobs are not counted.
    pub not_counted: Vec<String>,
    /// When the count was last read in full (ms since the epoch); 0: never.
    pub read_at_ms: u64,
    /// The last look failed, so the count is the one from `read_at_ms`.
    pub stale: bool,
}

impl OtherJobs {
    /// Running and queued jobs together, for the display.
    pub fn gha(&self) -> u32 {
        self.gha_running + self.gha_queued
    }
    /// Of those, the macOS ones.
    pub fn macos(&self) -> u32 {
        self.macos_running + self.macos_queued
    }
}

/// The default `thermal_max_c`. On 2026-11-18/19 the owner's iMac Pro sat at 90 °C or more for
/// 647 minutes, 98 °C or more for 97 and peaked at 99.6 °C, with `pmset` reading 100 throughout.
pub const DEFAULT_THERMAL_MAX_C: u32 = 97;

/// How often an open `mason run` wait is added to its task's deadline while it waits (s417).
/// Anything longer than this of a wait in progress is lost if the daemon restarts.
pub const CREDIT_EVERY: Duration = Duration::from_secs(30);

impl Default for ResourceCfg {
    fn default() -> Self {
        ResourceCfg {
            llm: BTreeMap::new(),
            machine: BTreeMap::new(),
            pools: BTreeMap::new(),
            memory_floor_mb: None,
            step_limit_mb: None,
            compile_cpu_max: DEFAULT_COMPILE_CPU_MAX,
            compile_settle_s: DEFAULT_COMPILE_SETTLE_S,
            compile_jobs: DEFAULT_COMPILE_JOBS,
            compile_idle_kill_s: DEFAULT_COMPILE_IDLE_KILL_S,
            disk_floor_gb: crate::disk::DEFAULT_FLOOR_GB,
            disk_stall_ms: DEFAULT_DISK_STALL_MS,
            syspolicyd_max_pct: DEFAULT_SYSPOLICYD_MAX_PCT,
            thermal_min_pct: DEFAULT_THERMAL_MIN_PCT,
            thermal_max_c: DEFAULT_THERMAL_MAX_C,
            from_file: Default::default(),
            exclusive_max_wait_s: DEFAULT_EXCLUSIVE_MAX_WAIT_S,
            exclusive_landing_wait_s: DEFAULT_EXCLUSIVE_LANDING_WAIT_S,
            pool_reserve_max_s: DEFAULT_POOL_RESERVE_MAX_S,
            landing_keep_idle_s: DEFAULT_LANDING_KEEP_IDLE_S,
            class_order: Default::default(),
            maintenance_min: None,
            gha_task_share_pct: None,
            exclusive_origins: vec![],
            task_run_hold_max_s: DEFAULT_TASK_RUN_HOLD_MAX_S,
            person_run_hold_max_s: 0,
            unblock_credit_s: DEFAULT_UNBLOCK_CREDIT_S,
            owner_close_grace_s: DEFAULT_OWNER_CLOSE_GRACE_S,
        }
    }
}

pub fn parse_resource_cfg(text: &str) -> Result<ResourceCfg, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("resources.toml: {e}"))?;
    let mut c = ResourceCfg::default();
    for (key, item) in doc.iter() {
        let table = item
            .as_table_like()
            .ok_or_else(|| format!("resources.toml: `{key}` must be a table"))?;
        for (name, v) in table.iter() {
            // Retired by #1273: priority is always first and nothing ages. Still accepted.
            if key == "order" && matches!(name, "priority_first" | "max_wait_s") {
                continue;
            }
            if key == "order" && name == "exclusive_max_wait_s" {
                c.exclusive_max_wait_s = v.as_integer().filter(|n| *n >= 0).ok_or_else(|| {
                    "resources.toml: order.exclusive_max_wait_s must be a whole number".to_string()
                })? as u64;
                continue;
            }
            if key == "order" && name == "exclusive_landing_wait_s" {
                c.exclusive_landing_wait_s =
                    v.as_integer().filter(|n| *n >= 0).ok_or_else(|| {
                        "resources.toml: order.exclusive_landing_wait_s must be a whole number"
                            .to_string()
                    })? as u64;
                continue;
            }
            if key == "order" && name == "task_run_hold_max_s" {
                c.task_run_hold_max_s = v.as_integer().filter(|n| *n >= 0).ok_or_else(|| {
                    "resources.toml: order.task_run_hold_max_s must be a whole number".to_string()
                })? as u64;
                continue;
            }
            if key == "order" && name == "person_run_hold_max_s" {
                c.person_run_hold_max_s = v.as_integer().filter(|n| *n >= 0).ok_or_else(|| {
                    "resources.toml: order.person_run_hold_max_s must be a whole number".to_string()
                })? as u64;
                continue;
            }
            if key == "order" && name == "classes" {
                let names = v
                    .as_array()
                    .and_then(|a| {
                        a.iter()
                            .map(|x| x.as_str().map(str::to_string))
                            .collect::<Option<Vec<_>>>()
                    })
                    .ok_or_else(|| {
                        "resources.toml: order.classes must be a list of class names".to_string()
                    })?;
                c.class_order = mason_scheduler::ClassOrder::from_names(&names)
                    .map_err(|e| format!("resources.toml: order.classes: {e}"))?;
                continue;
            }
            if key == "order" && name == "maintenance_min" {
                c.maintenance_min = Some(v.as_integer().filter(|n| *n >= 0).ok_or_else(|| {
                    "resources.toml: order.maintenance_min must be a whole number".to_string()
                })? as u32);
                continue;
            }
            if key == "order" && name == "gha_task_share_pct" {
                c.gha_task_share_pct = Some(
                    v.as_integer()
                        .filter(|n| (1..=100).contains(n))
                        .ok_or_else(|| {
                            "resources.toml: order.gha_task_share_pct must be a whole number from 1 to 100"
                                .to_string()
                        })? as u32,
                );
                continue;
            }
            if key == "order" && name == "pool_reserve_max_s" {
                c.pool_reserve_max_s = v.as_integer().filter(|n| *n >= 0).ok_or_else(|| {
                    "resources.toml: order.pool_reserve_max_s must be a whole number".to_string()
                })? as u64;
                continue;
            }
            if key == "order" && name == "landing_keep_idle_s" {
                c.landing_keep_idle_s = v.as_integer().filter(|n| *n >= 0).ok_or_else(|| {
                    "resources.toml: order.landing_keep_idle_s must be a whole number".to_string()
                })? as u64;
                continue;
            }
            if key == "order" && name == "unblock_credit_s" {
                c.unblock_credit_s = v.as_integer().filter(|n| *n >= 0).ok_or_else(|| {
                    "resources.toml: order.unblock_credit_s must be a whole number".to_string()
                })? as u64;
                continue;
            }
            if key == "owner_action" && name == "close_grace_s" {
                c.owner_close_grace_s = v.as_integer().filter(|n| *n >= 0).ok_or_else(|| {
                    "resources.toml: owner_action.close_grace_s must be a whole number".to_string()
                })? as u64;
                continue;
            }
            if key == "order" && name == "exclusive_origins" {
                c.exclusive_origins = v
                    .as_array()
                    .and_then(|a| {
                        a.iter()
                            .map(|x| x.as_str().map(str::to_string))
                            .collect::<Option<Vec<_>>>()
                    })
                    .ok_or_else(|| {
                        "resources.toml: order.exclusive_origins must be a list of names"
                            .to_string()
                    })?;
                continue;
            }
            let n = v
                .as_integer()
                .filter(|n| *n >= 0)
                .ok_or_else(|| format!("resources.toml: {key}.{name} must be a whole number"))?;
            if let Some(g) = GATES.iter().find(|g| gate_key(g) == (key, name)) {
                c.from_file.insert(g.to_string());
            }
            match key {
                "llm" => drop(c.llm.insert(name.to_string(), n as u32)),
                "machine" => drop(c.machine.insert(name.to_string(), n as u32)),
                "pools" => drop(c.pools.insert(name.to_string(), n as u32)),
                "memory" if name == "floor_mb" => c.memory_floor_mb = Some(n as u64),
                "memory" if name == "step_limit_mb" => c.step_limit_mb = Some(n as u64),
                "cpu" if name == "compile_cpu_max" => {
                    if !(1..=100).contains(&n) {
                        return Err(
                            "resources.toml: cpu.compile_cpu_max must be from 1 to 100".into()
                        );
                    }
                    c.compile_cpu_max = n as u32;
                }
                "cpu" if name == "compile_settle_s" => c.compile_settle_s = n as u32,
                "cpu" if name == "compile_jobs" => c.compile_jobs = n as u32,
                "cpu" if name == "compile_idle_kill_s" => c.compile_idle_kill_s = n as u32,
                "cpu" if name == "syspolicyd_max_pct" => c.syspolicyd_max_pct = n as u32,
                "cpu" if name == "thermal_min_pct" => {
                    if !(0..=100).contains(&n) {
                        return Err(
                            "resources.toml: cpu.thermal_min_pct must be from 0 to 100".into()
                        );
                    }
                    c.thermal_min_pct = n as u32;
                }
                "cpu" if name == "thermal_max_c" => {
                    if !(0..=150).contains(&n) {
                        return Err(
                            "resources.toml: cpu.thermal_max_c must be from 0 to 150".into()
                        );
                    }
                    c.thermal_max_c = n as u32;
                }
                "disk" if name == "floor_gb" => c.disk_floor_gb = n as u64,
                "disk" if name == "stall_ms" => c.disk_stall_ms = n as u64,
                other => return Err(format!("resources.toml: unknown setting {other}.{name}")),
            }
        }
    }
    Ok(c)
}

/// The compile gates the owner can change while masond runs (`Broker::set_gate`).
/// Each is `[cpu]`, `[memory]` or `[disk]` in resources.toml; the name is the key,
/// with its table for the two floors.
pub const GATES: &[&str] = &[
    "compile_cpu_max",
    "compile_settle_s",
    "compile_jobs",
    "compile_idle_kill_s",
    "syspolicyd_max_pct",
    "thermal_min_pct",
    "thermal_max_c",
    "stall_ms",
    "memory.floor_mb",
    "disk.floor_gb",
];

/// The table and key in resources.toml of a gate.
fn gate_key(name: &str) -> (&str, &str) {
    match name {
        "memory.floor_mb" => ("memory", "floor_mb"),
        "disk.floor_gb" => ("disk", "floor_gb"),
        "stall_ms" => ("disk", "stall_ms"),
        n => ("cpu", n),
    }
}

/// The same bounds `parse_resource_cfg` holds, and none looser.
fn check_gate(name: &str, v: i64) -> Result<(), String> {
    if !GATES.contains(&name) {
        return Err(format!(
            "unknown gate {name:?}; the gates are {}",
            GATES.join(", ")
        ));
    }
    if name == "compile_cpu_max" {
        if !(1..=100).contains(&v) {
            return Err("compile_cpu_max must be from 1 to 100".into());
        }
    } else if name == "thermal_min_pct" {
        if !(0..=100).contains(&v) {
            return Err("thermal_min_pct must be from 0 to 100".into());
        }
    } else if name == "thermal_max_c" {
        if !(0..=150).contains(&v) {
            return Err("thermal_max_c must be from 0 to 150".into());
        }
    } else if v < 0 {
        return Err(format!("{name} must be a whole number, 0 or more"));
    } else if matches!(
        name,
        "compile_settle_s" | "compile_jobs" | "compile_idle_kill_s" | "syspolicyd_max_pct"
    ) && v > i64::from(u32::MAX)
    {
        return Err(format!("{name} is too large"));
    }
    Ok(())
}

/// What resources.toml (or the default) says for a gate. `None`: no memory floor.
fn base_gate(c: &ResourceCfg, name: &str) -> Option<i64> {
    Some(match name {
        "compile_cpu_max" => i64::from(c.compile_cpu_max),
        "compile_settle_s" => i64::from(c.compile_settle_s),
        "compile_jobs" => i64::from(c.compile_jobs),
        "compile_idle_kill_s" => i64::from(c.compile_idle_kill_s),
        "syspolicyd_max_pct" => i64::from(c.syspolicyd_max_pct),
        "thermal_min_pct" => i64::from(c.thermal_min_pct),
        "thermal_max_c" => i64::from(c.thermal_max_c),
        "stall_ms" => c.disk_stall_ms as i64,
        "memory.floor_mb" => c.memory_floor_mb? as i64,
        _ => c.disk_floor_gb as i64,
    })
}

pub fn load_resource_cfg(config_dir: &Path) -> Result<ResourceCfg, String> {
    match std::fs::read_to_string(config_dir.join("resources.toml")) {
        Ok(t) => parse_resource_cfg(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ResourceCfg::default()),
        Err(e) => Err(format!("resources.toml: {e}")),
    }
}

/// Turn a step's `uses` (and its agent, if any) into what the scheduler needs.
pub fn needs_of(uses: &BTreeMap<String, u32>, account: Option<&str>) -> Needs {
    let mut n = Needs::default();
    for (name, count) in uses {
        if name == EXCLUSIVE {
            n.exclusive = *count > 0;
        } else if *count > 0 {
            n.amounts.insert(name.clone(), *count);
        }
    }
    if let Some(a) = account {
        n.amounts.insert(llm_resource(a), 1);
    }
    n
}

#[derive(Debug, PartialEq, Eq)]
pub struct Cancelled;

/// What the broker holds for one task ([`Broker::task_standing`]).
#[derive(Clone, Debug, Default)]
pub struct TaskStanding {
    /// Its oldest waiting request.
    pub queued: Option<QueuedPlace>,
    /// Its granted leases, one line each.
    pub held: Vec<String>,
    /// Its waiting requests, one line each.
    pub waiting: Vec<String>,
}

/// Where a waiting request is in line.
#[derive(Clone, Debug)]
pub struct QueuedPlace {
    pub class: String,
    /// 1 is next.
    pub place: usize,
    pub since_ms: u64,
    pub why: String,
}

/// A task's `mason run` lease found when its step ended (s688).
#[derive(Clone, Debug)]
pub struct TaskLease {
    pub id: u64,
    pub label: String,
    /// The `mason run` client's pid; 0 when it gave none.
    pub pid: u32,
    /// Granted and still holding units (otherwise it was waiting, and is already closed).
    pub held: bool,
    /// How long it waited (waiting) or held (granted).
    pub ms: u64,
}

/// The resources a task's run may be stopped for holding while others wait (#1955).
const STOPPABLE: [&str; 2] = [COMPILE, "test-suite"];

/// The units of `needs` a run may be stopped for holding.
fn stoppable_units(needs: &Needs) -> BTreeMap<String, u32> {
    needs
        .amounts
        .iter()
        .filter(|(r, n)| **n > 0 && STOPPABLE.contains(&r.as_str()))
        .map(|(r, n)| (r.clone(), *n))
        .collect()
}

/// A `mason run` that holds units, as [`overlong_runs`] looks at it.
#[derive(Clone, Debug)]
pub struct RunView {
    pub id: u64,
    pub label: String,
    /// When it was granted (ms).
    pub since: u64,
    /// The stoppable resources it holds.
    pub units: Vec<String>,
}

/// A waiting request that is not a task's `mason run`, as [`overlong_runs`] looks at it.
#[derive(Clone, Debug)]
pub struct WaiterView {
    pub label: String,
    /// When it began to wait (ms).
    pub since: u64,
    pub resources: Vec<String>,
}

/// Which of `runs` have held units for at least `max_ms` while a waiter that wants one of those
/// units has waited at least `min_wait_ms`: the run's id and the labels of those waiters. Pure.
pub fn overlong_runs(
    runs: &[RunView],
    waiters: &[WaiterView],
    now_ms: u64,
    max_ms: u64,
    min_wait_ms: u64,
) -> Vec<(u64, Vec<String>)> {
    if max_ms == 0 {
        return vec![];
    }
    runs.iter()
        .filter(|r| now_ms.saturating_sub(r.since) >= max_ms)
        .filter_map(|r| {
            let who: Vec<String> = waiters
                .iter()
                .filter(|w| now_ms.saturating_sub(w.since) >= min_wait_ms)
                .filter(|w| w.resources.iter().any(|x| r.units.contains(x)))
                .map(|w| w.label.clone())
                .collect();
            (!who.is_empty()).then_some((r.id, who))
        })
        .collect()
}

/// A run chosen for stopping ([`Broker::overlong_task_runs`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunStop {
    pub id: u64,
    /// `None`: not a task's run.
    pub task: Option<TaskId>,
    pub label: String,
    /// The `mason run` client's pid.
    pub pid: u32,
    pub held_min: u64,
    /// The labels of what was waiting.
    pub waiting: Vec<String>,
    /// What the run's client prints and exits non-zero with.
    pub message: String,
}

/// A request that is not a task's and holds `compile` or `test-suite` units
/// ([`Broker::non_task_holds`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NonTaskHold {
    pub label: String,
    /// The requester's pid; 0 when it gave none.
    pub pid: u32,
    pub units: BTreeMap<String, u32>,
    pub held_ms: u64,
}

/// How the local `compile` slots stand for the debt budget ([`Broker::debt_queue`], #3301).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DebtQueue {
    pub slots: u32,
    pub free: u32,
    pub task_waiting: usize,
    pub owed_waiting: usize,
}

/// A lease holding units of one resource ([`Broker::resource_holders`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceHolder {
    pub id: u64,
    pub task: Option<TaskId>,
    pub label: String,
    pub units: u32,
    pub since_ms: u64,
}

/// A task's `mason run` that holds units now ([`Broker::held_task_runs`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldRun {
    pub task: TaskId,
    pub label: String,
    pub units: BTreeMap<String, u32>,
    pub held_ms: u64,
    /// Labels of the requests waiting for those units.
    pub waiting: Vec<String>,
}

/// A `mason run` request of a task that is queued or running ([`Broker::task_runs`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskRun {
    /// The command, as the request's label names it.
    pub command: String,
    /// The first resource it asks for.
    pub resource: String,
    /// Granted (running); otherwise it waits in line.
    pub held: bool,
    /// Its place in line among the requests for any resource it asks for, from 1; 0 once held.
    pub position: usize,
    /// How long it has waited (until now, or until it was granted).
    pub waited_ms: u64,
    /// How long it has held what it was granted; 0 while it waits.
    pub held_ms: u64,
}

/// What a suite's request for runner units needs to be told where else it could run: the
/// project and task it is for and the suite. Registered with the request
/// ([`Broker::acquire_hopping`]) so that [`crate::gha_hop`] can move it to a node's unit while it
/// still waits for GitHub.
#[derive(Clone)]
pub struct HopTarget {
    pub project: String,
    pub task: Option<TaskId>,
    pub suite: Arc<mason_testing::Suite>,
}

/// A request waiting for runner units that may be moved to a node ([`Broker::hop_candidates`]).
#[derive(Clone)]
pub struct HopCandidate {
    pub id: u64,
    pub target: HopTarget,
    /// When the request began to wait, in ms.
    pub since_ms: u64,
    /// The request's rank: a landing batch's ranks first in every pool's line, a node's too.
    pub rank: Rank,
}

/// A waiting request MASON closed with its lost session: its place, for the same command asked
/// again by the same task.
struct KeptPlace {
    label: String,
    needs: mason_scheduler::Needs,
    rank: Rank,
}

enum Meta {
    Task,
    External {
        /// Another pipeline's name, when this is its work.
        pipeline: Option<String>,
        opened: Instant,
        /// How far this wait has been added to its task's deadline (s417): open waits are
        /// credited as they go, so a daemon restart loses at most [`CREDIT_EVERY`] of one.
        credited: Instant,
        last_poll: Instant,
        granted_at: Option<Instant>,
        /// Seen holding its marker lock at least once.
        locked: bool,
        /// The requester's process id (0: not told), so a watcher can tell a
        /// process tree that is waiting its turn from one that is stuck.
        pid: u32,
        /// The id an earlier boot had for this request, when it was made again (0: not), so
        /// that a repeat of it replaces this one.
        again_of: u64,
    },
    /// A slot of a machine class the kernel says is held, by a process the
    /// broker has no lease for: one that took it before this daemon started
    /// (a `mason run` that outlived the daemon's restart, say). It counts
    /// against the class until the kernel says the slot is free.
    Outside {
        class: String,
    },
    /// Slots held by a command that runs under a step host which outlived the daemon that
    /// granted them (s589). The old daemon took the kernel locks, so they went with it; the
    /// ledger counts them until the host's command ends (`dir` says when). Never compared
    /// with the kernel: there is no lock to find.
    Host {
        dir: PathBuf,
        /// The step run the host's command belongs to, when its record says (#2399).
        run: Option<u64>,
    },
    /// The GitHub runner units of a remote run that outlived the daemon that started it (#700).
    /// Counted as held until the run's record says it has ended (`record`), or the run's own
    /// step asks again for the same `key` and takes them over.
    Remote {
        key: String,
        record: PathBuf,
    },
    /// GitHub runner units used by something that is not MASON (#766): another workflow's
    /// running jobs, or (`ceiling`) the part of MASON's limit that the account-wide ceiling
    /// takes away. Counted as held, never granted or probed.
    Other,
}

struct State {
    ledger: Ledger,
    meta: HashMap<u64, Meta>,
    /// Adopted remote runs a newer check took over (#1253): no longer counted, but their hold,
    /// record and ref remain until the reaper has judged them.
    taken_over: Vec<(String, std::path::PathBuf)>,
    /// Holds of a start whose run GitHub still has queued and whose units would put a pool over
    /// its cap: shown as waiting, not counted, until they fit or start (#2520).
    adopt_waiting: Vec<crate::remote::RemoteHold>,
    by_task: HashMap<TaskId, u64>,
    /// Devices the command of an adopted host is on, locked again here by host directory
    /// (#2399): nobody else is given one while the host's command runs.
    host_devices: HashMap<PathBuf, Vec<mason_devices::lease::DeviceLease>>,
    /// Adopted host entries a recovered step took over: its lease owns them now, and
    /// releases them; the sweep for ended hosts leaves them alone.
    host_owned: HashSet<u64>,
    /// The task of each request made through `acquire` that is still held or waiting. Unlike
    /// `by_task`, a later request of the task does not take an earlier one's place (#4812).
    asked: HashMap<u64, TaskId>,
    /// The task a `mason run` lease was opened for, when it names one.
    lease_tasks: HashMap<u64, TaskId>,
    /// Requests that keep a lease their own caller holds from being released until they end
    /// (#1149): the request's id to that lease's.
    self_waits: BTreeMap<u64, u64>,
    /// The self-deadlocks already logged, by resource, so each is logged once while it lasts.
    deadlocks_logged: BTreeSet<String>,
    /// When each self-deadlock was first seen, by resource, while it lasts.
    deadlock_since: BTreeMap<String, Instant>,
    /// When a self-waiting check was last failed to break a deadlock, by resource.
    deadlock_failed_at: BTreeMap<String, Instant>,
    /// Tasks whose self-waiting check request was failed with "deadlock: retry" and whose
    /// caller has not yet asked why (see [`Broker::take_deadlock_failed`]).
    deadlock_failed: BTreeSet<TaskId>,
    /// How long a self-deadlock must last before the youngest check is failed.
    deadlock_grace: Duration,
    /// Where a `mason run` lease came from (`--origin`, else the caller's working directory),
    /// by lease id (s527).
    origins: HashMap<u64, String>,
    /// An agent step's deadline, by task, while it runs: a `mason run` of that task's
    /// waits in the queue are added to it when granted (s363).
    wait_credit: HashMap<TaskId, mason_adapter_api::DeadlineExtra>,
    /// Places in line kept for a restarted agent step, by task, until the step ends.
    kept_places: HashMap<TaskId, Vec<KeptPlace>>,
    /// Waiting requests for runner units that could move to a node, by request id.
    hops: HashMap<u64, HopTarget>,
    /// Resources whose limit was set by the owner (config or live) and so are
    /// not changed by a definition that happens to declare the same name.
    fixed: HashSet<String>,
    pools: HashSet<String>,
    /// The account-wide cap on GitHub jobs (`gha_ceiling`), and the running jobs of other
    /// workflows with a short label for them (#766).
    gha_ceiling: u32,
    gha_macos_ceiling: u32,
    /// Percent of the `gha` limit a scheduled full-CI run may start under (s1218).
    gha_full_share: u32,
    /// The `gha` units only a landing's runs may hold (`[remote_runs] landing_units`); 0 keeps
    /// none, and then no request asks for the `gha-work` pool.
    landing_units: u32,
    /// The dynamic reserve (`[order] landing_lookahead_s`, `release_lookahead_s`,
    /// `reserve_max_units`): with a cap above 0 it replaces `landing_units`.
    reserve: ReservePolicy,
    /// What is expected to need landing or release units soon, as last reported.
    forecast: Vec<Forecast>,
    /// The units the forecast reserves now, at most the cap.
    reserved: u32,
    /// Landing requests admitted while a reserve was held.
    reserve_used: std::sync::atomic::AtomicU64,
    /// Full-CI runs MASON dispatched and still follows: (schedule row, unit bound sent as
    /// `max_runners`, dispatched at ms). For `mason resources` (#2499).
    full_runs: Vec<(String, u32, u64)>,
    other: OtherJobs,
    floor_mb: Option<u64>,
    /// The memory guard's hold ([`Broker::set_memory_hold`]).
    mem_hold: Option<(u64, u64)>,
    /// resources.toml as read, and the gates changed since (`gates.kv`).
    base: ResourceCfg,
    overrides: BTreeMap<String, i64>,
    /// Whether `compile_jobs` and `compile_settle_s` apply (a CPU reading replaces the count).
    compile_by_cpu: bool,
    stall_ms: u64,
    mem: Option<(Instant, Option<u64>)>,
    rank_seq: u64,
    /// When this boot's lease ids began: no request made before a restart is newer.
    booted_ms: u64,
    cpu_max: u32,
    cpu: Arc<dyn CpuSource>,
    /// The latest reading, kept so the explanation matches the decision.
    cpu_busy: Option<u32>,
    /// Seconds between compile starts, for the report (0: not paced).
    compile_settle_s: u32,
    /// How long each compile holder has used almost no CPU, by lease (from `hung`).
    idle: HashMap<u64, u64>,
    compile_idle_kill_s: u32,
    /// What was done about the queue lately: (when, text), newest last.
    notes: Vec<(u64, String)>,
    disk: Option<DiskCfg>,
    /// The latest reading: when, and the gate if the source could be read.
    disk_read: Option<(Instant, Option<DiskGate>)>,
    /// Grants waiting on a kernel lock that something outside the broker holds, by lease.
    kernel_waits: HashMap<u64, KernelWait>,
    /// The class of a wait being announced, by task (see `wait_class`).
    wait_class: HashMap<TaskId, String>,
    /// The build disk's responsiveness and the limit on it. `None`: no stall gate.
    stall: Option<Arc<dyn StallSource>>,
    /// How busy `syspolicyd` is, and the limit on it. `None`: no syspolicyd gate.
    policy: Option<Arc<dyn PolicySource>>,
    policy_max: u32,
    /// The latest `syspolicyd` reading: (busy %, limit %), `None` with no gate or no reading.
    policy_read: Option<(u32, u32)>,
    /// When the reading first went to the limit or over it and has stayed there since.
    policy_since: Option<u64>,
    /// The CPU speed limit and the level below which machine work waits. `None`: no gate.
    thermal: Option<Arc<dyn crate::thermal::ThermalSource>>,
    thermal_min: u32,
    /// The die temperature at which machine work waits (0: off).
    thermal_max: u32,
    /// The latest reading: (speed %, minimum %), `None` with no gate or no reading.
    thermal_read: Option<(u32, u32)>,
    /// Why the gate holds, when it does: "die 97 °C", "power limited" or the speed limit.
    thermal_why: Option<String>,
    /// When a CPU or thermal hold was last seen in force, and its text (#1025): a hold counts as
    /// active until it has been clear for `compile_settle_s`.
    held_seen: Option<(u64, String)>,
    /// The latest die temperature in °C and whether power limiting has lasted long enough.
    thermal_die: Option<f32>,
    thermal_limited_ms: Option<u64>,
    /// Set while the die is over the hard ceiling (`thermal_max_c + 2`): what an exempt
    /// self-update build says it waits for (s868).
    ceiling_why: Option<String>,
    /// Self-update build leases: whether each is ahead of task work and exempt from the holds.
    update_leases: HashMap<u64, bool>,
    /// What a task run that was stopped for holding the machine says, by lease (#1955).
    stopped_runs: HashMap<u64, String>,
    /// Per whole-machine lease: what ran beside it, for its run to say when it ends (#5011).
    shared_runs: HashMap<u64, Vec<String>>,
    /// When the last scheduling pass ran. A waiter skips its own pass while this is
    /// younger than the broker's tick (see `acquire`).
    last_pass: Option<Instant>,
    /// A pass is reading lock files right now; waiters leave it to finish.
    pass_running: bool,
    /// Scheduling passes run since start, for tests and diagnosis.
    passes: u64,
}

/// The pacing the tests of `pass_due` check against. The waiters themselves pace by the
/// broker's tick (`tick_ms`, see `acquire`); releases and submits still pass at once.
#[cfg(test)]
const PASS_EVERY: Duration = Duration::from_millis(100);

/// Is a waiter's periodic pass due? Not while one ran less than `every` ago: that pass
/// already granted whatever could be granted, and on 2026-11-13 forty waiters each
/// passing ten times a second held the broker lock almost all the time,
/// so monitor views waited 20 s for it.
fn pass_due_in(last: Option<Instant>, every: Duration) -> bool {
    last.is_none_or(|t| t.elapsed() >= every)
}

#[cfg(test)]
fn pass_due(last: Option<Instant>) -> bool {
    pass_due_in(last, PASS_EVERY)
}

/// What the kernel said about lock files, read with the broker lock released.
#[derive(Default)]
struct Probes {
    /// Leases whose marker was probed (holders, not outside holders).
    alive: HashMap<u64, bool>,
    slots: HashMap<String, Vec<Option<mason_resources::HolderInfo>>>,
    /// Ids of every ledger holder when the probe began.
    holders: BTreeSet<u64>,
    /// External leases that were holding when the probe began.
    holding: HashSet<u64>,
}

struct KernelWait {
    /// What it waits for: the machine classes, or "the whole machine".
    resource: String,
    since_ms: u64,
    text: String,
}

/// A wait the owner should be told about, worked out from the broker as it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitAlert {
    pub resource: String,
    /// The request can never fit; the alert is `never-fits:<resource>`. Otherwise
    /// it is `long-wait:<resource>`.
    pub never: bool,
    pub waiting: usize,
    pub idle_ms: u64,
    pub text: String,
}

/// After this long on a kernel lock the task's wait says what it waits for.
const KERNEL_WAIT_SAYS_AFTER: Duration = Duration::from_secs(60);

/// A self-deadlock that lasts this long has its youngest check failed.
const DEADLOCK_GRACE: Duration = Duration::from_secs(5);
/// At most one check is failed per resource in this time.
const DEADLOCK_FAIL_EVERY: Duration = Duration::from_secs(60);

/// The error text a check's caller gets when its request was failed to break a deadlock.
pub const DEADLOCK_RETRY: &str = "deadlock: retry";

/// Each self-deadlock in the ledger as it is: the resource and what to tell the owner.
fn deadlocks_in(st: &State) -> Vec<(String, String)> {
    if st.self_waits.is_empty() {
        return vec![];
    }
    mason_scheduler::self_deadlocks(&st.ledger.snapshot(), &st.self_waits)
        .into_iter()
        .map(|d| {
            let text = format!(
                "Deadlock on {r}: every unit is held by {who}, and each waits for another {r} \
                 unit for its own check, which cannot come free until that check ends. Raise the \
                 limit: mason resources limit {r} {n}",
                r = d.resource,
                who = d.holders.join(", "),
                n = d.unblocking_limit,
            );
            (d.resource, text)
        })
        .collect()
}

/// Why `r` waits, when it is for a unit its own caller holds (#1149): the resources it asks for
/// that are full and that the lease it keeps from being released has units of.
fn own_slot_wait(
    st: &State,
    snap: &mason_scheduler::Snapshot,
    r: &mason_scheduler::Request,
    task: Option<&u64>,
) -> Option<String> {
    let held = st.self_waits.get(&r.id)?;
    let own = snap.holders.iter().find(|h| h.id == *held)?;
    let full: Vec<&str> = r
        .needs
        .amounts
        .iter()
        .filter(|(name, n)| {
            own.needs.amounts.get(*name).copied().unwrap_or(0) > 0
                && snap.used.get(*name).copied().unwrap_or(0) + **n
                    > snap.capacity.get(*name).map_or(0, |c| c.units)
        })
        .map(|(name, _)| name.as_str())
        .collect();
    if full.is_empty() {
        return None;
    }
    let who = task.map_or_else(|| own.label.clone(), |t| format!("#{t}"));
    Some(format!(
        "Waiting for a slot its own agent holds ({who}): {}",
        full.join(", ")
    ))
}

/// Per waiting task: its holders' grant times and the waiting count of its class.
/// Per waiting task: its holders' grant times, the queue depth of its class, its place in that
/// queue, whether a check lease holds it, and the holders' ids ([`SlotHolding::id`]).
pub type WaitHolders = BTreeMap<TaskId, (Vec<u64>, u32, u32, bool, Vec<u64>)>;

/// One holder of units, for the `slot_state` tool and the health check ([`Broker::slot_view`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotHolding {
    pub id: u64,
    pub label: String,
    pub task: Option<u64>,
    /// The requester's pid; 0 when MASON knows none.
    pub pid: u32,
    pub units: BTreeMap<String, u32>,
    pub held_ms: u64,
    /// The measured time of the work, from its earlier runs.
    pub expected_ms: Option<u64>,
    /// A person's run, or a `mason run` that is no task's.
    pub interactive: bool,
    /// Where an outside lease came from (`--origin`, else its working directory).
    pub origin: Option<String>,
    /// MASON holds the units itself (a step, an adopted host or remote run): no pid to check.
    pub daemon_held: bool,
}

/// One waiting request, in the order the scheduler would take them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotWaiting {
    pub label: String,
    pub task: Option<u64>,
    pub units: BTreeMap<String, u32>,
    pub waited_ms: u64,
}

struct DiskCfg {
    source: Arc<dyn DiskSource>,
    /// The data directory and each project's `task_cache` directory.
    paths: Vec<PathBuf>,
    floor_mb: u64,
    every: Duration,
}

/// A read of the machine's state for placement (#832): see [`Broker::load_reading`].
#[derive(Clone, Debug, Default)]
pub struct LoadReading {
    pub used: BTreeMap<String, u32>,
    pub limits: BTreeMap<String, u32>,
    /// Each waiting request: the resources it asks for and how long it has waited, in ms.
    pub waiting: Vec<(Vec<String>, u64)>,
    pub held: Option<String>,
    /// The label of a waiting exclusive request (the whole machine, or a converted one that
    /// drains `compile`), if any: it blocks every other local request until the machine drains,
    /// so nothing placed here now would start (2026-11-23).
    pub exclusive_waiting: Option<String>,
}

/// A hold counts as active until it has been clear for `settle_ms` (#1025): `seen` is when it was
/// last in force and why. A reading that dips below a limit for a moment is still "held". Pure.
pub fn settled_hold(seen: Option<&(u64, String)>, now: u64, settle_ms: u64) -> Option<String> {
    let (at, why) = seen?;
    let clear = now.saturating_sub(*at);
    (clear < settle_ms).then(|| {
        format!(
            "{why}, clear for only {} s of the {} s settle time",
            clear / 1000,
            settle_ms / 1000
        )
    })
}

/// How long before this boot a request made again may claim to have arrived.
pub const RESUME_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;

/// How a request made again after a restart arrives. The default is a new request.
#[derive(Clone, Copy, Debug, Default)]
pub struct Arrival {
    /// The time its place in line counts from (see [`Broker::resume_since`]).
    pub since: Option<u64>,
    /// The id an earlier boot gave it (see [`Broker::earlier_boot`]), 0: none.
    pub again_of: u64,
    /// The requester's process id, 0: not told.
    pub pid: u32,
}

pub struct Broker {
    st: Mutex<State>,
    cv: Condvar,
    locks: Locks,
    limits_file: PathBuf,
    /// How long a grant waits for its kernel locks before the task's wait says so.
    kernel_says_after: Mutex<Duration>,
    /// Wait explanation per waiting task, republished by every `pass`. Readers
    /// clone the `Arc` and never take `st`.
    waits_snap: std::sync::RwLock<Arc<BTreeMap<TaskId, String>>>,
    /// Per task, its queued `mason run`: `(words, asked_ms)`. Apart from `waits_snap`, so queue
    /// depth and ranking read step waits only. Written with it (decision 4019).
    waits_runs: std::sync::RwLock<Arc<RunWaits>>,
    /// The wait of every waiting request that names a landing batch's run (`b<N>-...` in its
    /// label): `(label, words)`, written with `waits_snap` (#2770).
    waits_batch: std::sync::RwLock<Arc<Vec<(String, String)>>>,
    /// The same waits as data, with the chain behind each, the leases that belong to no task
    /// and the queue-held summary (s527). Written with `waits_snap`, so the two agree.
    waits_view: std::sync::RwLock<Arc<crate::waitview::WaitsView>>,
    /// Per waiting task: its holders' grant times and the waiting count of its class.
    waits_holders: std::sync::RwLock<Arc<WaitHolders>>,
    /// Time each task has spent under a CPU cause, updated by every `pass`.
    cpu_hold: Mutex<mason_scheduler::CpuHold>,
    /// The largest of those, for readers that must not take `st`.
    cpu_held_ms: std::sync::atomic::AtomicU64,
    /// Scheduling passes run so far (a test counter).
    pass_count: std::sync::atomic::AtomicUsize,
    /// A waiter's pass interval in ms.
    tick_ms: std::sync::atomic::AtomicU64,
    /// The least time between two tellings of a wait (#4812).
    say_every_ms: std::sync::atomic::AtomicU64,
    /// The heat shed has work stopped (`shed.rs`): a power or speed limit keeps holding new
    /// work then, even with the CPU quiet, so stopping the heat does not let more in.
    shed_holding: std::sync::atomic::AtomicBool,
    /// Test seam: called after the broker lock is released, before lock files are probed.
    #[cfg(test)]
    probe_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// One holder of `compile`, for the idle check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompileHolderInfo {
    pub lease: u64,
    pub label: String,
    pub task: Option<u64>,
    pub interactive: bool,
    /// The process that took the kernel slot (0: unknown).
    pub pid: u32,
}

/// Is `name` a resource of this machine (not an LLM session, a node's units or a GitHub runner
/// pool)?
fn is_local_slot(name: &str) -> bool {
    !name.starts_with("llm:")
        && !name.starts_with("node:")
        && !mason_scheduler::is_gha_pool(name)
        && name != GHA_WORK
}

/// What a granted resource set looks like to the holder. Dropping it releases
/// the kernel locks and the lease, and wakes the next waiter.
pub struct Lease {
    b: Arc<Broker>,
    id: u64,
    task: Option<TaskId>,
    held: Option<Held>,
    /// What the lease was asked for, so a remote run can name the units it holds (#818).
    amounts: BTreeMap<String, u32>,
    /// Where its request stood in line, so a request made again keeps its place (#820).
    rank: Rank,
    asked_ms: u64,
    label: String,
    /// The request was flexible: `amounts` is what it was given, not what it asked for.
    flex: bool,
    /// The lease holds the whole machine.
    exclusive: bool,
}

impl Lease {
    pub fn id(&self) -> u64 {
        self.id
    }

    /// How many runner units this lease was given when it asked for 1 to N (a flexible
    /// request), for the run it holds them for to split that many ways. `None`: not a flexible
    /// lease, so the run keeps its own shard count. Each lease says its own: nothing is shared
    /// between the leases of one task.
    pub fn granted_runners(&self) -> Option<u32> {
        self.flex
            .then(|| self.amounts.get(GHA).copied().unwrap_or(1).max(1))
    }

    /// What of `uses` this lease does not already hold (#1149): a run whose caller holds this
    /// lease while it runs asks the broker for that much only. An exclusive lease covers every
    /// slot of this machine.
    pub fn shortfall(&self, uses: &BTreeMap<String, u32>) -> BTreeMap<String, u32> {
        uses.iter()
            .filter_map(|(name, n)| {
                let short = if name == EXCLUSIVE {
                    if self.exclusive {
                        0
                    } else {
                        *n
                    }
                } else if self.exclusive && is_local_slot(name) {
                    0
                } else {
                    n.saturating_sub(self.amounts.get(name).copied().unwrap_or(0))
                };
                (short > 0).then(|| (name.clone(), short))
            })
            .collect()
    }

    /// Does this lease hold any slot of this machine?
    pub fn holds_local_slot(&self) -> bool {
        self.exclusive || self.amounts.iter().any(|(k, n)| *n > 0 && is_local_slot(k))
    }

    /// The node whose unit this lease holds, if it holds one: the run it was granted for goes
    /// there.
    pub fn node(&self) -> Option<String> {
        self.amounts
            .iter()
            .filter(|(_, n)| **n > 0)
            .find_map(|(k, _)| crate::nodes::nid_of_resource(k).map(str::to_string))
    }

    /// The runner units (`gha`, `gha-macos`) this lease holds.
    /// Does the lease hold `resource` (a slot of this machine, say), as it was asked for?
    pub fn holds(&self, resource: &str) -> bool {
        self.amounts.get(resource).is_some_and(|n| *n > 0)
    }

    /// How many units of `resource` the lease holds (a node's, say, which [`Lease::units`] does
    /// not list).
    pub fn count_of(&self, resource: &str) -> u32 {
        self.amounts.get(resource).copied().unwrap_or(0)
    }

    pub fn units(&self) -> BTreeMap<String, u32> {
        self.amounts
            .iter()
            .filter(|(k, n)| **n > 0 && mason_scheduler::is_gha_pool(k))
            .map(|(k, n)| (k.clone(), *n))
            .collect()
    }
}

/// What can give a lease's runner units back and ask for them again, without owning the lease
/// (#820): the test step's lease is kept by the step, and the run that uses it only gives back
/// the units of its jobs as they finish.
#[derive(Clone)]
pub struct Giver {
    b: Arc<Broker>,
    id: u64,
    task: TaskId,
    /// Where the lease's request stood in line, so a request made again keeps its place.
    rank: Rank,
    asked_ms: u64,
    label: String,
    /// The runner units the lease was granted.
    granted: BTreeMap<String, u32>,
}

impl Giver {
    /// Give back `give` units; the next in line is granted at once.
    pub fn shrink(&self, give: &BTreeMap<String, u32>) {
        let mut give = self.with_debt_cap(give);
        // Whatever the lease holds of the work pool goes back with its `gha` units, even if
        // units were kept for landing when it asked and none are now.
        if let (false, Some(n)) = (self.rank.is_landing(), give.get(GHA).copied()) {
            give.insert(GHA_WORK.to_string(), n);
        }
        self.b.shrink(self.id, &give);
    }

    /// A debt payment holds its `gha` units against the `gha-debt` cap too (#821): units given
    /// back or asked for again move the cap's share with them, or the cap would leak, or the
    /// lease would never read as given back.
    fn with_debt_cap(&self, units: &BTreeMap<String, u32>) -> BTreeMap<String, u32> {
        let mut u = units.clone();
        if let (true, Some(n)) = (self.rank.is_debt(), units.get(GHA)) {
            // Never more than the pool holds, or the request could never be granted (#3390).
            let cap = Broker::declare_debt_pool(&mut lock(&self.b.st));
            u.insert(mason_scheduler::GHA_DEBT.to_string(), (*n).min(cap));
        }
        u
    }

    /// Give back the node units the lease holds: its step runs on GitHub, not on the node
    /// (#2523). Returns what was given back.
    pub fn give_back_node_units(&self) -> BTreeMap<String, u32> {
        let units = self.b.lease_node_units(self.id);
        if !units.is_empty() {
            self.b.shrink(self.id, &units);
        }
        units
    }

    /// Whether the lease holds a slot of this machine now.
    pub fn holds_local_slot(&self) -> bool {
        self.b.lease_holds_local_slot(self.id)
    }

    /// Whether the lease still holds a unit of node resource `res`.
    pub fn holds_node_unit(&self, res: &str) -> bool {
        self.b.lease_node_units(self.id).contains_key(res)
    }

    /// Whether the lease still holds anything.
    pub fn is_held(&self) -> bool {
        self.b.lease_holds(self.id)
    }

    /// Has the lease given back runner units that a run of `units` needs? A run is not short
    /// of units its lease was never granted.
    pub fn short_of(&self, units: &BTreeMap<String, u32>) -> bool {
        let held = self.held();
        units.iter().any(|(k, n)| {
            let granted = self.granted.get(k).copied().unwrap_or(0);
            held.get(k).copied().unwrap_or(0) < (*n).min(granted)
        })
    }

    /// Does a run of `units` need runner units its lease was never granted? A lease for a node's
    /// slot or this machine's has none: a run that goes on to GitHub under it asks for them first,
    /// in line, or it would take a runner ahead of every waiter (a landing included).
    pub fn never_granted(&self, units: &BTreeMap<String, u32>) -> bool {
        units.iter().any(|(k, n)| {
            *n > 0
                && mason_scheduler::is_gha_pool(k)
                && self.granted.get(k).copied().unwrap_or(0) == 0
        })
    }

    /// The runner units the lease holds now.
    pub fn held(&self) -> BTreeMap<String, u32> {
        self.b.lease_units(self.id)
    }

    /// Can the pool ever grant `units`? `false` when a resource's limit is below what is asked.
    pub fn pool_fits(&self, units: &BTreeMap<String, u32>) -> bool {
        units
            .iter()
            .all(|(k, n)| self.b.limit(k).is_none_or(|l| l >= *n))
    }

    /// Ask again for `units`, at the lease's rank and from when it first began to wait.
    /// Waits as [`Broker::acquire`] does.
    pub fn ask_again(
        &self,
        units: BTreeMap<String, u32>,
        alive: &dyn Fn() -> bool,
        on_wait: &mut dyn FnMut(&str),
    ) -> Result<Lease, Cancelled> {
        self.b.acquire_at(
            self.task,
            &self.label,
            self.rank,
            Needs {
                exclusive: false,
                amounts: self.with_debt_cap(&units),
                ..Default::default()
            },
            alive,
            on_wait,
            true,
            None,
            false,
            Some((self.rank, self.asked_ms)),
            None,
            None,
        )
    }
}

impl Lease {
    pub fn giver(&self) -> Giver {
        Giver {
            b: self.b.clone(),
            id: self.id,
            task: self.task.unwrap_or(NO_TASK),
            rank: self.rank,
            asked_ms: self.asked_ms,
            label: self.label.clone(),
            granted: self.units(),
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.held.take());
        self.b.release(self.id, self.task);
    }
}

/// Where a task stands in the pipeline, for ranking a `mason run` made on its
/// behalf.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Standing {
    /// Steps left, for display; they do not order anything.
    pub steps_remaining: u32,
    pub priority: u8,
    /// When the task was first admitted, in ms (#1273): the place every request of the task
    /// holds in every queue, among work of its priority.
    pub started_at: u64,
    /// The task fixes a red on the base: its requests go ahead of all other pipeline work.
    pub red_fix: bool,
}

/// The task of a broker request that is for none (a landing's own runs, a schedule, `mason
/// push`): the broker files it under no task, so its wait is nobody's. Not `TaskId(0)`, which is
/// a real task, the first one ever filed (s4967).
pub const NO_TASK: TaskId = TaskId(u64::MAX);

/// The origin of a request made by a person at a terminal (s552).
pub const PERSON: &str = "person";

/// A request just queued by [`Broker::lease_open_from`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    pub id: u64,
    /// The rank chosen: `person` or `pipeline`.
    pub rank: &'static str,
    /// What was changed on the request, when its `--exclusive` was bounded.
    pub converted: Option<String>,
    /// The earlier copy of this same request that was closed for it (see [`Arrival`]).
    pub replaced: Option<u64>,
}

/// What an interactive caller sees of its request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaseState {
    Waiting {
        explain: String,
    },
    /// Granted. The caller takes the kernel locks itself (so they die with it).
    Granted {
        classes: BTreeMap<String, u32>,
        exclusive: bool,
        capacity: BTreeMap<String, u32>,
        locks_dir: PathBuf,
    },
    Gone,
}

/// The word of `label` that starts with `prefix` (a landing run's id), if any.
fn batch_token<'a>(label: &'a str, prefix: &str) -> Option<&'a str> {
    label
        .split(|c: char| c.is_whitespace() || c == '`')
        .find(|w| w.starts_with(prefix))
}

/// Per task, a queued `mason run`: `(words, asked_ms)`.
pub type RunWaits = BTreeMap<TaskId, (String, u64)>;

/// The oldest queued `mason run` of each task. A task with a run that holds its slot is left
/// out: that run is working, and is judged by what it says.
fn run_waits_of(st: &State, waits: &BTreeMap<u64, mason_scheduler::Wait>, now: u64) -> RunWaits {
    let is_run = |id: &u64| matches!(st.meta.get(id), Some(Meta::External { pipeline: None, .. }));
    let mut out = RunWaits::new();
    if st.lease_tasks.is_empty() {
        return out;
    }
    let running: HashSet<TaskId> = st
        .lease_tasks
        .iter()
        .filter(|(id, _)| is_run(id) && st.ledger.holds(**id))
        .map(|(_, t)| *t)
        .collect();
    for r in st.ledger.snapshot().waiting {
        let Some(task) = st.lease_tasks.get(&r.id).filter(|_| is_run(&r.id)) else {
            continue;
        };
        if running.contains(task) {
            continue;
        }
        if let Some(w) = waits.get(&r.id) {
            let asked = out.get(task).map_or(u64::MAX, |(_, since)| *since);
            if r.since < asked {
                out.insert(*task, (explain(w, now), r.since));
            }
        }
    }
    out
}

/// The words a landing batch's waiting line uses for one request (#2770): the units it wants and
/// how many are free (`8 gha, 2 free`), or for a node `node marmot: 6 of 6 held`, then the
/// scheduler's own explanation (holders, reservation, place in line, what is ahead).
fn batch_waits_of(
    snap: &mason_scheduler::Snapshot,
    waits: &BTreeMap<u64, mason_scheduler::Wait>,
    now: u64,
) -> Vec<(String, String)> {
    let mut out = vec![];
    for r in &snap.waiting {
        let is_batch = r
            .label
            .split(|c: char| c.is_whitespace() || c == '`')
            .any(|w| {
                w.strip_prefix('b')
                    .is_some_and(|x| x.starts_with(|c: char| c.is_ascii_digit()) && x.contains('-'))
            });
        let Some(w) = waits.get(&r.id).filter(|_| is_batch) else {
            continue;
        };
        let used = |res: &str| snap.used.get(res).copied().unwrap_or(0);
        let limit = |res: &str| snap.capacity.get(res).map_or(0, |c| c.units);
        let mut head = vec![];
        for (res, n) in &r.needs.amounts {
            if let Some(node) = res.strip_prefix("node:") {
                head.push(format!("node {node}: {} of {} held", used(res), limit(res)));
            } else {
                head.push(format!(
                    "{n} {res}, {} free",
                    limit(res).saturating_sub(used(res))
                ));
            }
        }
        let text = if head.is_empty() {
            explain(w, now)
        } else {
            format!("{}; {}", head.join(", "), explain(w, now))
        };
        out.push((r.label.clone(), text));
    }
    out
}

/// Put a gate's effective value (the runtime one, else resources.toml's) into `State`.
fn apply_gate(st: &mut State, name: &str) {
    let v = st
        .overrides
        .get(name)
        .copied()
        .or_else(|| base_gate(&st.base, name));
    match name {
        "compile_cpu_max" => st.cpu_max = v.unwrap_or(0) as u32,
        "compile_settle_s" if st.compile_by_cpu => {
            let s = v.unwrap_or(0) as u32;
            st.compile_settle_s = s;
            st.ledger.pace_compiles(u64::from(s) * 1000);
        }
        "compile_jobs" if st.compile_by_cpu && !st.fixed.contains(COMPILE) => {
            let units = match v.unwrap_or(0) {
                0 => std::thread::available_parallelism().map_or(8, |n| n.get()) as u32,
                n => n as u32,
            };
            st.ledger.set_capacity(COMPILE, units, Kind::Machine);
        }
        "compile_idle_kill_s" => st.compile_idle_kill_s = v.unwrap_or(0) as u32,
        "stall_ms" => st.stall_ms = v.unwrap_or(0) as u64,
        "syspolicyd_max_pct" => st.policy_max = v.unwrap_or(0) as u32,
        "thermal_min_pct" => st.thermal_min = v.unwrap_or(0) as u32,
        "thermal_max_c" => st.thermal_max = v.unwrap_or(0) as u32,
        "memory.floor_mb" => {
            st.floor_mb = v.map(|n| n as u64);
            st.mem = None;
        }
        "disk.floor_gb" => {
            if let Some(d) = st.disk.as_mut() {
                d.floor_mb = v.unwrap_or(0) as u64 * 1024;
            }
            st.disk_read = None;
        }
        _ => {}
    }
}

thread_local! {
    static LOCKS_TAKEN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times the calling thread has taken the broker lock (a test counter).
pub fn broker_locks_taken_by_this_thread() -> usize {
    LOCKS_TAKEN.with(|c| c.get())
}

/// Frees a request that `acquire_at` has not turned into a `Lease` yet, when the code between
/// the two unwinds (#2926).
struct AcquireGuard<'a> {
    b: &'a Arc<Broker>,
    id: u64,
    task: TaskId,
    armed: bool,
}

impl Drop for AcquireGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            lock(&self.b.st).kernel_waits.remove(&self.id);
            self.b.release(self.id, Some(self.task));
        }
    }
}

fn lock<'a>(m: &'a Mutex<State>) -> MutexGuard<'a, State> {
    LOCKS_TAKEN.with(|c| c.set(c.get() + 1));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// How long a waiting request that never told us its pid may go without a poll
/// before it is dropped. Generous: polls come every 150 ms, but they queue
/// behind the broker's state lock, which a stalled disk can hold for a minute.
pub const UNPOLLED_WAITER_REAP: Duration = Duration::from_secs(120);

impl Broker {
    pub fn new(
        locks_dir: PathBuf,
        limits_file: PathBuf,
        cfg: &ResourceCfg,
        default_llm: u32,
        cpu: Arc<dyn CpuSource>,
        accounts: &[crate::providers::Account],
    ) -> Result<Arc<Broker>, String> {
        let locks = Locks::new(&locks_dir).map_err(|e| format!("cannot create locks dir: {e}"))?;
        let mut ledger = Ledger::new();
        let mut fixed = HashSet::new();
        let mut pools = HashSet::new();
        // One capacity per account; `[llm]` below sets a name as it always did.
        for a in accounts {
            ledger.set_capacity(
                &llm_resource(&a.name),
                a.sessions.unwrap_or(default_llm),
                Kind::Llm,
            );
        }
        for (a, n) in &cfg.llm {
            ledger.set_capacity(&llm_resource(a), *n, Kind::Llm);
            fixed.insert(llm_resource(a));
        }
        for (c, n) in &cfg.machine {
            ledger.set_capacity(c, *n, Kind::Machine);
            fixed.insert(c.clone());
        }
        for (p, n) in &cfg.pools {
            ledger.set_capacity(p, *n, Kind::Pool);
            fixed.insert(p.clone());
            pools.insert(p.clone());
        }
        // The GitHub runner pools (#700): MASON keeps to 16 of GitHub's 20 jobs at once and 4 of
        // its 5 macOS ones. An owner's `[pools]` entry above, or a live limit below, wins.
        for (p, n) in [(GHA, DEFAULT_GHA), (GHA_MACOS, DEFAULT_GHA_MACOS)] {
            if !cfg.pools.contains_key(p) {
                ledger.set_capacity(p, n, Kind::Pool);
                pools.insert(p.to_string());
            }
        }
        // Reading the machine replaces a count set per project, but CPU use alone
        // lets too many in: a test run is mostly disk and process launches, and
        // everything blocked on a stalled disk reads as idle. So `compile_jobs`
        // caps them, until the owner sets a count live (limits.kv, read below).
        // 0 is one slot per hardware thread, which never holds a compile back,
        // since the CPU gate stops them long before that.
        let compile_by_cpu = cpu.replaces_compile_count() && !cfg.machine.contains_key(COMPILE);
        if compile_by_cpu {
            let units = match cfg.compile_jobs {
                0 => std::thread::available_parallelism().map_or(8, |n| n.get()) as u32,
                n => n,
            };
            ledger.set_capacity(COMPILE, units, Kind::Machine);
            if cfg.compile_settle_s > 0 {
                ledger.pace_compiles(u64::from(cfg.compile_settle_s) * 1000);
            }
        }
        if cfg.exclusive_max_wait_s > 0 {
            ledger.set_exclusive_max_wait(Some(cfg.exclusive_max_wait_s.saturating_mul(1000)));
        }
        if cfg.exclusive_landing_wait_s > 0 {
            ledger.set_exclusive_landing_wait(Some(
                cfg.exclusive_landing_wait_s.saturating_mul(1000),
            ));
        }
        ledger.set_class_order(cfg.class_order);
        if let Some(n) = cfg.maintenance_min {
            ledger.set_maintenance_min(n);
        }
        ledger.set_gha_task_share_pct(cfg.gha_task_share_pct);
        if cfg.pool_reserve_max_s > 0 {
            ledger.set_pool_reserve_max(Some(cfg.pool_reserve_max_s.saturating_mul(1000)));
        }
        ledger.set_landing_keep_idle(Some(cfg.landing_keep_idle_s.saturating_mul(1000)));
        let b = Broker {
            st: Mutex::new(State {
                ledger,
                meta: HashMap::new(),
                taken_over: Vec::new(),
                adopt_waiting: Vec::new(),
                by_task: HashMap::new(),
                host_devices: HashMap::new(),
                host_owned: HashSet::new(),
                fixed,
                pools,
                gha_ceiling: DEFAULT_GHA_CEILING,
                gha_macos_ceiling: DEFAULT_GHA_MACOS_CEILING,
                gha_full_share: DEFAULT_GHA_FULL_SHARE,
                landing_units: 0,
                reserve: ReservePolicy::default(),
                forecast: Vec::new(),
                reserved: 0,
                reserve_used: std::sync::atomic::AtomicU64::new(0),
                full_runs: Vec::new(),
                other: OtherJobs::default(),
                floor_mb: cfg.memory_floor_mb,
                mem_hold: None,
                base: cfg.clone(),
                overrides: BTreeMap::new(),
                compile_by_cpu,
                stall_ms: cfg.disk_stall_ms,
                mem: None,
                rank_seq: 0,
                booted_ms: 0,
                cpu_max: cfg.compile_cpu_max,
                cpu,
                cpu_busy: None,
                asked: HashMap::new(),
                lease_tasks: HashMap::new(),
                self_waits: BTreeMap::new(),
                deadlocks_logged: BTreeSet::new(),
                deadlock_since: BTreeMap::new(),
                deadlock_failed_at: BTreeMap::new(),
                deadlock_failed: BTreeSet::new(),
                deadlock_grace: DEADLOCK_GRACE,
                origins: HashMap::new(),
                wait_credit: HashMap::new(),
                kept_places: HashMap::new(),
                hops: HashMap::new(),
                idle: HashMap::new(),
                compile_idle_kill_s: cfg.compile_idle_kill_s,
                notes: vec![],
                compile_settle_s: if compile_by_cpu {
                    cfg.compile_settle_s
                } else {
                    0
                },
                disk: None,
                disk_read: None,
                kernel_waits: HashMap::new(),
                wait_class: HashMap::new(),
                stall: None,
                policy: None,
                policy_max: cfg.syspolicyd_max_pct,
                policy_read: None,
                policy_since: None,
                thermal: None,
                thermal_min: cfg.thermal_min_pct,
                thermal_max: cfg.thermal_max_c,
                thermal_read: None,
                thermal_why: None,
                held_seen: None,
                thermal_die: None,
                thermal_limited_ms: None,
                ceiling_why: None,
                update_leases: HashMap::new(),
                stopped_runs: HashMap::new(),
                shared_runs: HashMap::new(),
                last_pass: None,
                pass_running: false,
                passes: 0,
            }),
            cv: Condvar::new(),
            locks,
            limits_file,
            waits_snap: Default::default(),
            waits_runs: Default::default(),
            waits_batch: Default::default(),
            waits_view: Default::default(),
            waits_holders: Default::default(),

            cpu_hold: Default::default(),
            cpu_held_ms: Default::default(),
            pass_count: Default::default(),
            tick_ms: std::sync::atomic::AtomicU64::new(100),
            say_every_ms: std::sync::atomic::AtomicU64::new(60_000),
            shed_holding: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            probe_hook: Mutex::new(None),
            kernel_says_after: Mutex::new(KERNEL_WAIT_SAYS_AFTER),
        };
        // Gates changed live survive a restart and win over resources.toml.
        if let Ok(text) = std::fs::read_to_string(b.gates_file()) {
            let mut st = lock(&b.st);
            for line in text.lines() {
                if let Some((name, v)) = line.split_once('\t') {
                    if let Ok(v) = v.trim().parse::<i64>() {
                        if check_gate(name, v).is_ok() {
                            st.overrides.insert(name.to_string(), v);
                            apply_gate(&mut st, name);
                        }
                    }
                }
            }
        }
        // Limits changed live survive a restart.
        if let Ok(text) = std::fs::read_to_string(&b.limits_file) {
            for line in text.lines() {
                if let Some((name, n)) = line.split_once('\t') {
                    if let Ok(n) = n.trim().parse::<u32>() {
                        let mut st = lock(&b.st);
                        if name == GHA_CEILING {
                            st.gha_ceiling = n;
                            continue;
                        }
                        if name == GHA_MACOS_CEILING {
                            st.gha_macos_ceiling = n;
                            continue;
                        }
                        if name == GHA_FULL_SHARE {
                            st.gha_full_share = n.min(100);
                            continue;
                        }
                        if name == AGE_STEP_S || name == INTERACTIVE_SHARE {
                            Self::apply_order_limit(&mut st, name, n);
                            continue;
                        }
                        // A saved `compile` count is the owner's word and replaces
                        // cpu.compile_jobs; the CPU and disk gates still apply.
                        let kind = kind_for(&st, name);
                        st.ledger.set_capacity(name, n, kind);
                        st.fixed.insert(name.to_string());
                    }
                }
            }
        }
        Self::refresh_other(&mut lock(&b.st));
        Ok(Arc::new(b))
    }

    pub fn locks(&self) -> &Locks {
        &self.locks
    }

    /// A definition names a resource it uses: make sure it exists. The first
    /// declaration wins, and an owner's limit is never overridden.
    pub fn declare(&self, name: &str, units: u32) {
        let mut st = lock(&self.st);
        if st.fixed.contains(name) || st.ledger.declared(name) {
            return;
        }
        let kind = kind_for(&st, name);
        st.ledger.set_capacity(name, units, kind);
    }

    /// A device inventory reading sets how many units a device pool has. Unlike
    /// `set_limit` it is not the owner's word: nothing is written to
    /// limits.txt, and an owner-fixed limit wins. Lowering takes nothing from a
    /// holder. Returns whether anything changed.
    pub fn set_pool_units(&self, name: &str, units: u32) -> bool {
        let mut st = lock(&self.st);
        if st.fixed.contains(name) {
            return false;
        }
        if st.ledger.capacity(name).map(|c| c.units) == Some(units) {
            return false;
        }
        st.ledger.set_capacity(name, units, Kind::Pool);
        st.pools.insert(name.to_string());
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
        true
    }

    /// The accounts changed (a reload of `providers.toml`, task 1647): give each one its session
    /// capacity. A capacity the owner fixed (`[llm]` in resources.toml, or a live limit) stands.
    /// Lowering takes nothing from a holder; an account that went away keeps its entry, harmless.
    pub fn sync_llm_accounts(&self, accounts: &[crate::providers::Account], default_llm: u32) {
        let mut st = lock(&self.st);
        for a in accounts {
            let name = llm_resource(&a.name);
            if st.fixed.contains(&name) {
                continue;
            }
            st.ledger
                .set_capacity(&name, a.sessions.unwrap_or(default_llm), Kind::Llm);
        }
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
    }

    /// Set the queue-order limits of the ledger: `age_step_s` and `interactive_share` (0: off).
    fn apply_order_limit(st: &mut State, name: &str, n: u32) {
        if name == AGE_STEP_S {
            st.ledger.set_age_step((n > 0).then(|| u64::from(n) * 1000));
        } else {
            st.ledger.set_interactive_share((n > 0).then_some(n));
        }
    }

    /// Change a limit while things run. Lowering it takes nothing away: it only
    /// stops new grants until the count falls. Survives a restart.
    pub fn set_limit(&self, name: &str, units: u32) -> Result<(), String> {
        let mut st = lock(&self.st);
        if name == EXCLUSIVE {
            return Err("`exclusive` is the whole machine and has no limit".into());
        }
        if name == COMPILE && units == 0 {
            return Err("`compile` needs at least 1: 0 would stop every build and test".into());
        }
        if name == GHA_CEILING {
            st.gha_ceiling = units;
        } else if name == GHA_MACOS_CEILING {
            st.gha_macos_ceiling = units;
        } else if name == AGE_STEP_S {
            Self::apply_order_limit(&mut st, name, units);
        } else if name == INTERACTIVE_SHARE {
            if units > 100 {
                return Err("`interactive_share` is a percent: 0 to 100".into());
            }
            Self::apply_order_limit(&mut st, name, units);
        } else if name == GHA_FULL_SHARE {
            if units > 100 {
                return Err("`gha_full_share` is a percent: 0 to 100".into());
            }
            st.gha_full_share = units;
        } else {
            let kind = kind_for(&st, name);
            st.ledger.set_capacity(name, units, kind);
            st.fixed.insert(name.to_string());
        }
        if name == GHA_CEILING || name == GHA_MACOS_CEILING || name == GHA || name == GHA_MACOS {
            Self::refresh_other(&mut st);
        }
        if name == GHA {
            Self::sync_work_pool(&mut st);
        }
        let mut lines: BTreeMap<String, u32> = std::fs::read_to_string(&self.limits_file)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let (n, u) = l.split_once('\t')?;
                Some((n.to_string(), u.trim().parse().ok()?))
            })
            .collect();
        lines.insert(name.to_string(), units);
        let text: String = lines.iter().map(|(n, u)| format!("{n}\t{u}\n")).collect();
        let _ = std::fs::write(&self.limits_file, text);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
        Ok(())
    }

    /// Keep `units` of the `gha` pool for landing (`[remote_runs] landing_units`; 0 keeps none).
    /// Work other than a landing's may then hold at most the rest of the pool. Lowering takes
    /// nothing from a holder: it only stops new grants until the count falls.
    pub fn set_landing_units(&self, units: u32) {
        let mut st = lock(&self.st);
        if st.landing_units == units {
            return;
        }
        st.landing_units = units;
        Self::sync_work_pool(&mut st);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
    }

    /// The units kept for landing.
    pub fn landing_units(&self) -> u32 {
        lock(&self.st).landing_units
    }

    /// Set the dynamic reserve's limits (`[order]`); a cap of 0 goes back to `landing_units`.
    pub fn set_reserve_policy(&self, policy: ReservePolicy) {
        let mut st = lock(&self.st);
        if st.reserve == policy {
            return;
        }
        st.reserve = policy;
        st.reserved = reserve_for(&st.forecast, crate::daemon::now_ms(), &policy);
        Self::sync_work_pool(&mut st);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
    }

    /// Replace what is expected to need units, and recompute the reserve at `now_ms`. Call it
    /// again later with the same items to let an unused reserve expire.
    pub fn set_forecast(&self, now_ms: u64, items: Vec<Forecast>) {
        let mut st = lock(&self.st);
        st.reserved = reserve_for(&items, now_ms, &st.reserve);
        st.forecast = items;
        Self::sync_work_pool(&mut st);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
    }

    /// The units reserved now by the forecast (0 when the dynamic reserve is off).
    pub fn reserved_units(&self) -> u32 {
        let st = lock(&self.st);
        if st.reserve.cap == 0 {
            0
        } else {
            st.reserved
        }
    }

    /// How many landing requests were admitted while a reserve was held.
    pub fn reserve_used(&self) -> u64 {
        lock(&self.st)
            .reserve_used
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The units kept for landing now: the reserve when it is on, else `landing_units`.
    fn kept_for_landing(st: &State) -> u32 {
        if st.reserve.cap > 0 {
            st.reserved.min(st.reserve.cap)
        } else {
            st.landing_units
        }
    }

    /// Make the `gha-work` pool the size of the `gha` pool less the units kept for landing, never
    /// below 1. With none kept it is the whole pool, so work that was granted under a larger
    /// reserve is never over it.
    ///
    /// While any are kept, one `test-suite` slot of this machine is kept for a landing batch
    /// that has not landed, under the same rule as the runners: `[remote_runs] landing_units`,
    /// or the dynamic reserve when it is on.
    fn sync_work_pool(st: &mut State) {
        let gha = st.ledger.capacity(GHA).map_or(0, |c| c.units);
        let kept = Self::kept_for_landing(st);
        let units = if kept == 0 {
            gha
        } else {
            gha.saturating_sub(kept).max(1)
        };
        if st.ledger.capacity(GHA_WORK).map(|c| c.units) != Some(units) {
            st.ledger.set_capacity(GHA_WORK, units, Kind::Pool);
        }
        st.pools.insert(GHA_WORK.to_string());
        st.ledger.set_landing_keep(TEST_SUITE, kept.min(1));
    }

    /// A request that is not a landing's, and asks for `gha` units, asks for as many from the
    /// `gha-work` pool too (never more than the pool has: a request that big would never be
    /// granted). A landing's asks for none, so the units kept for it are free to it.
    fn add_work_share(st: &State, landing: bool, amounts: &mut BTreeMap<String, u32>) {
        let kept = Self::kept_for_landing(st);
        if landing && kept > 0 && st.reserve.cap > 0 {
            st.reserve_used
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        if kept == 0 || landing || amounts.contains_key(GHA_WORK) {
            return;
        }
        let Some(g) = amounts.get(GHA).copied().filter(|g| *g > 0) else {
            return;
        };
        let cap = st.ledger.capacity(GHA_WORK).map_or(g, |c| c.units);
        amounts.insert(GHA_WORK.to_string(), g.min(cap));
    }

    /// Set what the account's other workflows have on GitHub's runners, running or queued
    /// (#766, #819). They count against `gha` (and `gha-macos` for macOS jobs), and the ceilings
    /// keep MASON's share under what the account has left.
    pub fn set_other_jobs(&self, other: OtherJobs) {
        let mut st = lock(&self.st);
        if st.other == other {
            return;
        }
        st.other = other;
        Self::refresh_other(&mut st);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
    }

    /// Replace the `Other` holders with what the numbers say now: the other workflows' jobs, and
    /// the part of each limit above what its ceiling leaves after them.
    fn refresh_other(st: &mut State) {
        let old: Vec<u64> = st
            .meta
            .iter()
            .filter_map(|(id, m)| matches!(m, Meta::Other).then_some(*id))
            .collect();
        for id in old {
            st.ledger.release(id);
            st.meta.remove(&id);
        }
        let now = crate::daemon::now_ms();
        let label = if st.other.label.is_empty() {
            format!(
                "other workflows: {} running, {} queued",
                st.other.gha_running, st.other.gha_queued
            )
        } else {
            st.other.label.clone()
        };
        for (pool, jobs, ceiling) in [
            (GHA, st.other.gha_running, st.gha_ceiling),
            (GHA_MACOS, st.other.macos_running, st.gha_macos_ceiling),
        ] {
            let limit = st.ledger.capacity(pool).map_or(0, |c| c.units);
            let slack = limit.saturating_sub(ceiling);
            for (units, label) in [
                (jobs.min(limit), label.clone()),
                (
                    slack.min(limit.saturating_sub(jobs.min(limit))),
                    format!("above the account ceiling of {ceiling}"),
                ),
            ] {
                if units == 0 {
                    continue;
                }
                let id = st.ledger.adopt(Needs::of(&[(pool, units)]), &label, now);
                st.meta.insert(id, Meta::Other);
            }
        }
    }

    /// The `gha` pool as `mason resources` shows it: MASON's units, other workflows', the ceiling.
    fn gha_view(st: &State) -> serde_json::Value {
        let snap = st.ledger.snapshot();
        let used: u32 = snap
            .holders
            .iter()
            .filter(|h| !matches!(st.meta.get(&h.id), Some(Meta::Other)))
            .filter_map(|h| h.needs.amounts.get(GHA))
            .sum();
        let now = crate::daemon::now_ms();
        let waiters: Vec<_> = snap
            .waiting
            .iter()
            .filter(|r| {
                r.needs
                    .amounts
                    .keys()
                    .any(|k| mason_scheduler::is_gha_pool(k))
            })
            .enumerate()
            .map(|(i, r)| {
                let (label, _) = mason_scheduler::label_parts(&r.label);
                serde_json::json!({
                    "position": i + 1,
                    "label": label,
                    "kind": gha_kind(&r.label),
                    "waited_ms": now.saturating_sub(r.since),
                    "uses": r.needs.amounts,
                })
            })
            .collect();
        let task_waiting = snap
            .waiting
            .iter()
            .filter(|r| {
                r.needs
                    .amounts
                    .keys()
                    .any(|k| mason_scheduler::is_gha_pool(k))
            })
            .filter(|r| {
                let (label, _) = mason_scheduler::label_parts(&r.label);
                !label.starts_with("debt") && !label.contains("scheduled full test")
            })
            .count() as u32;
        let limit = st.ledger.capacity(GHA).map_or(0, |c| c.units);
        let total = gha_used_without_debt(&snap.holders, snap.used.get(GHA).copied().unwrap_or(0));
        let deferred =
            crate::ci_schedule::full_start_deferred(total, limit, st.gha_full_share, task_waiting);
        serde_json::json!({
            "mason": used,
            "mason_queued": st.meta.values().filter(|m| matches!(m,
                Meta::Remote { record, .. } if crate::remote::record_queued(record))).count(),
            "adopt_waiting": st.adopt_waiting.len(),
            "full_deferred": deferred,
            "other": st.other.gha_running,
            "other_queued": st.other.gha_queued,
            "other_label": st.other.label,
            "ceiling": st.gha_ceiling,
            "landing_units": st.landing_units,
            "reserved_units": if st.reserve.cap == 0 { 0 } else { st.reserved },
            "reserve_max_units": st.reserve.cap,
            "reserve_used": st.reserve_used.load(std::sync::atomic::Ordering::Relaxed),
            "full_share_pct": st.gha_full_share,
            "full_runs": st.full_runs.iter().map(|(name, cap, at)| serde_json::json!({
                "schedule": name,
                "units_at_most": cap,
                "running_ms": now.saturating_sub(*at),
            })).collect::<Vec<_>>(),
            "waiters": waiters,
            "macos": {
                "other": st.other.macos_running,
                "other_queued": st.other.macos_queued,
                "ceiling": st.gha_macos_ceiling,
            },
            "not_counted": st.other.not_counted,
            "read_at_ms": st.other.read_at_ms,
            "stale": st.other.stale,
        })
    }

    /// How many requests wait for GitHub runner units: a debt payment starts only when this is 0.
    /// The waiting requests of task work (not a debt's, not the scheduled full test) that ask
    /// for runner units and nothing else, in rank order, and the units free in each runner pool
    /// (capacity less what is held, other workflows' jobs included). For
    /// [`crate::debtyield`].
    pub fn runner_waiters(&self) -> (Vec<crate::debtyield::Waiter>, BTreeMap<String, u32>) {
        let st = lock(&self.st);
        let snap = st.ledger.snapshot();
        let free = [GHA, GHA_MACOS]
            .into_iter()
            .map(|p| {
                let cap = snap.capacity.get(p).map_or(0, |c| c.units);
                let used = snap.used.get(p).copied().unwrap_or(0);
                (p.to_string(), cap.saturating_sub(used))
            })
            .collect();
        let waiters = snap
            .waiting
            .iter()
            .filter(|r| !r.rank.is_debt() && mason_scheduler::is_runner_request(&r.needs))
            .filter(|r| gha_kind(&r.label) != "debt")
            .map(|r| crate::debtyield::Waiter {
                label: mason_scheduler::label_parts(&r.label).0.to_string(),
                // A floored request takes its floor, not one unit.
                needs: if r.needs.floor > 1 {
                    r.needs.least().amounts
                } else {
                    r.needs.amounts.clone()
                },
                flex: r.needs.flex && r.needs.floor <= 1,
            })
            .collect();
        (waiters, free)
    }

    /// Every request waiting for a slot, whatever it needs (the `[flow] tasks_waiting` signal).
    pub fn waiting_total(&self) -> usize {
        lock(&self.st).ledger.snapshot().waiting.len()
    }

    pub fn gha_waiting(&self) -> usize {
        let st = lock(&self.st);
        st.ledger
            .snapshot()
            .waiting
            .iter()
            .filter(|r| {
                r.needs
                    .amounts
                    .keys()
                    .any(|k| mason_scheduler::is_gha_pool(k))
            })
            .count()
    }

    /// How long the oldest request still waiting for GitHub runner units has waited, in ms at
    /// `now_ms`; 0 when none waits. Waits that have not ended are not in the store's history.
    pub fn oldest_gha_wait_ms(&self, now_ms: u64) -> u64 {
        let st = lock(&self.st);
        st.ledger
            .snapshot()
            .waiting
            .iter()
            .filter(|r| {
                r.needs
                    .amounts
                    .keys()
                    .any(|k| mason_scheduler::is_gha_pool(k))
            })
            .map(|r| now_ms.saturating_sub(r.since))
            .max()
            .unwrap_or(0)
    }

    /// How many requests for GitHub runner units are task work: waiting, not a debt payment and
    /// not the scheduled full test itself. A full-CI dispatch is deferred while this is above 0.
    pub fn gha_task_waiting(&self) -> usize {
        let st = lock(&self.st);
        st.ledger
            .snapshot()
            .waiting
            .iter()
            .filter(|r| is_gha_task_request(r))
            .count()
    }

    /// How long the oldest of the requests [`Self::gha_task_waiting`] counts has waited, in ms
    /// at `now_ms`; 0 when none waits.
    pub fn gha_task_oldest_wait_ms(&self, now_ms: u64) -> u64 {
        let st = lock(&self.st);
        st.ledger
            .snapshot()
            .waiting
            .iter()
            .filter(|r| is_gha_task_request(r))
            .map(|r| now_ms.saturating_sub(r.since))
            .max()
            .unwrap_or(0)
    }

    /// The `gha-macos` pool for a full-CI dispatch (#1655): units in use (MASON's and other
    /// workflows'), the pool's limit, the account's macOS ceiling, and how many task requests
    /// wait for it (not debts, not the scheduled full test).
    pub fn gha_macos_use(&self) -> (u32, u32, u32, u32) {
        let st = lock(&self.st);
        let snap = st.ledger.snapshot();
        let waiting = snap
            .waiting
            .iter()
            .filter(|r| r.needs.amounts.contains_key(GHA_MACOS))
            .filter(|r| {
                let (label, _) = mason_scheduler::label_parts(&r.label);
                !label.starts_with("debt") && !label.contains("scheduled full test")
            })
            .count() as u32;
        (
            snap.used.get(GHA_MACOS).copied().unwrap_or(0),
            st.ledger.capacity(GHA_MACOS).map_or(0, |c| c.units),
            st.gha_macos_ceiling,
            waiting,
        )
    }

    /// Runner capacity now: each node's free job slots, the `gha` pool's `(used, limit)`, and how
    /// many requests wait for any resource (#1715).
    pub fn runners(&self) -> crate::inflight::Runners {
        let st = lock(&self.st);
        let snap = st.ledger.snapshot();
        let nodes = snap
            .capacity
            .iter()
            .filter_map(|(n, c)| {
                let name = n.strip_prefix("node:")?;
                let used = snap.used.get(n).copied().unwrap_or(0);
                Some((name.to_string(), c.units.saturating_sub(used)))
            })
            .collect();
        crate::inflight::Runners {
            nodes,
            gha: (
                snap.used.get(GHA).copied().unwrap_or(0),
                st.ledger.capacity(GHA).map_or(0, |c| c.units),
            ),
            waiting: snap.waiting.len(),
        }
    }

    /// Whether a GitHub runner pool is at its ceiling (#1656): the text a landing batch shows
    /// while one of its CI jobs waits for a runner. `gha-macos` is looked at first.
    pub fn runner_pool_full(&self) -> Option<String> {
        let st = lock(&self.st);
        let snap = st.ledger.snapshot();
        for (pool, what) in [
            (GHA_MACOS, "a GitHub macOS runner"),
            (GHA, "a GitHub runner"),
        ] {
            let limit = st.ledger.capacity(pool).map_or(0, |c| c.units);
            let used = snap.used.get(pool).copied().unwrap_or(0);
            if limit > 0 && used >= limit {
                let other = if st.other.label.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", st.other.label)
                };
                return Some(format!(
                    "waiting for {what}: {used} of {limit} in use{other}"
                ));
            }
        }
        None
    }

    /// A full-CI run of schedule row `name` was dispatched with at most `cap` runners (#2499).
    pub fn note_full_run(&self, name: &str, cap: u32, now_ms: u64) {
        let mut st = lock(&self.st);
        st.full_runs.retain(|(n, _, _)| n != name);
        st.full_runs.push((name.to_string(), cap, now_ms));
    }

    /// The followed full-CI run of schedule row `name` ended or was dropped.
    pub fn end_full_run(&self, name: &str) {
        lock(&self.st).full_runs.retain(|(n, _, _)| n != name);
    }

    /// Units of the `gha` pool in use (MASON's and other workflows'), the pool's limit, and the
    /// percent share a full-CI run may start under.
    pub fn gha_use(&self) -> (u32, u32, u32) {
        let st = lock(&self.st);
        let snap = st.ledger.snapshot();
        (
            snap.used.get(GHA).copied().unwrap_or(0),
            st.ledger.capacity(GHA).map_or(0, |c| c.units),
            st.gha_full_share,
        )
    }

    /// [`Self::gha_use`] for the full test's start check: units held by debt work (the debt
    /// share, which yields to task work and runs no job of its own) are not counted as in use.
    pub fn gha_use_for_full(&self) -> (u32, u32, u32) {
        let st = lock(&self.st);
        let snap = st.ledger.snapshot();
        (
            gha_used_without_debt(&snap.holders, snap.used.get(GHA).copied().unwrap_or(0)),
            st.ledger.capacity(GHA).map_or(0, |c| c.units),
            st.gha_full_share,
        )
    }

    fn gates_file(&self) -> PathBuf {
        self.limits_file.with_file_name("gates.kv")
    }

    /// Change a compile gate while things run, or (`None`) go back to what
    /// resources.toml says. Checked with the bounds `parse_resource_cfg` holds,
    /// applied at once and kept across restarts in `gates.kv`.
    pub fn set_gate(&self, name: &str, value: Option<i64>) -> Result<(), String> {
        if let Some(v) = value {
            check_gate(name, v)?;
        } else if !GATES.contains(&name) {
            check_gate(name, 0)?;
        }
        let mut st = lock(&self.st);
        match value {
            Some(v) => drop(st.overrides.insert(name.to_string(), v)),
            None => drop(st.overrides.remove(name)),
        }
        apply_gate(&mut st, name);
        let text: String = st
            .overrides
            .iter()
            .map(|(n, v)| format!("{n}\t{v}\n"))
            .collect();
        let saved = if text.is_empty() {
            match std::fs::remove_file(self.gates_file()) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            std::fs::write(self.gates_file(), text)
        };
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
        saved.map_err(|e| format!("{name} is changed but could not be kept across a restart: {e}"))
    }

    /// Every gate: its value now, where it came from, and what each other source says.
    pub fn gates(&self) -> Vec<serde_json::Value> {
        self.gates_locked(&lock(&self.st))
    }

    fn gates_locked(&self, st: &State) -> Vec<serde_json::Value> {
        let dflt = ResourceCfg::default();
        GATES
            .iter()
            .map(|name| {
                let over = st.overrides.get(*name).copied();
                let file = base_gate(&st.base, name);
                let source = if over.is_some() {
                    "runtime"
                } else if st.base.from_file.contains(*name) {
                    "resources.toml"
                } else {
                    "default"
                };
                let (lo, hi) = if *name == "compile_cpu_max" {
                    (1, 100)
                } else {
                    (0, i64::MAX)
                };
                serde_json::json!({
                    "name": name,
                    "value": over.or(file),
                    "source": source,
                    "default": base_gate(&dflt, name),
                    "file": if st.base.from_file.contains(*name) { file } else { None },
                    "min": lo,
                    "max": if hi == i64::MAX { serde_json::Value::Null } else { hi.into() },
                })
            })
            .collect()
    }

    /// Turn the disk floor on: free space is read from `source` on the volume of each of
    /// `paths`, at most every `every`. Without this there is no disk gate.
    pub fn set_disk(
        &self,
        source: Arc<dyn DiskSource>,
        paths: Vec<PathBuf>,
        floor_gb: u64,
        every: Duration,
    ) {
        let mut st = lock(&self.st);
        st.disk = Some(DiskCfg {
            source,
            paths,
            floor_mb: st
                .overrides
                .get("disk.floor_gb")
                .map_or(floor_gb, |v| *v as u64)
                * 1024,
            every,
        });
        st.disk_read = None;
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
    }

    /// The disk reading, at most once per `every`, handed to the ledger so the plan sees it.
    fn refresh_disk(&self, st: &mut State) -> Option<DiskGate> {
        let cfg = st.disk.as_ref()?;
        if let Some((at, g)) = st.disk_read {
            if at.elapsed() < cfg.every {
                return g;
            }
        }
        let g = crate::disk::least_free_mb(&*cfg.source, &cfg.paths).map(|free_mb| DiskGate {
            free_mb,
            floor_mb: cfg.floor_mb,
        });
        st.disk_read = Some((Instant::now(), g));
        st.ledger.set_disk(g);
        g
    }

    /// The disk gate if free space is below the floor right now.
    pub fn disk_low(&self) -> Option<DiskGate> {
        let mut st = lock(&self.st);
        self.refresh_disk(&mut st)
            .filter(|g| g.free_mb < g.floor_mb)
    }

    /// Megabytes free on the volume holding `path`, read now, and the floor; `None` when there
    /// is no reading or no floor.
    pub fn disk_free_and_floor(&self, path: &std::path::Path) -> Option<(u64, u64)> {
        let (source, floor) = {
            let st = lock(&self.st);
            let c = st.disk.as_ref()?;
            (c.source.clone(), c.floor_mb)
        };
        let free = source.free_mb(&crate::disk::nearest_existing(path)?)?;
        Some((free, floor))
    }

    /// How many requests the disk gate is holding right now (zero while disk is fine).
    pub fn disk_held(&self) -> usize {
        let mut st = lock(&self.st);
        if self.refresh_disk(&mut st).is_none() {
            return 0;
        }
        let (floor, free) = self.memory_gate(&mut st);
        let gate = self.cpu_gate(&mut st);
        st.ledger
            .waits_gated(crate::daemon::now_ms(), free, floor, gate)
            .waits
            .values()
            .filter(|w| matches!(w.cause, WaitCause::Disk { .. }))
            .count()
    }

    /// Turn the stall gate on: no further compile while `source` reads at or above `max_ms`.
    pub fn set_stall(&self, source: Arc<dyn StallSource>, max_ms: u64) {
        let mut st = lock(&self.st);
        st.stall = Some(source);
        st.stall_ms = st.overrides.get("stall_ms").map_or(max_ms, |v| *v as u64);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
    }

    /// Turn the syspolicyd gate on: no further compile while `source` reads at or above `max_pct`.
    pub fn set_policy(&self, source: Arc<dyn PolicySource>, max_pct: u32) {
        let mut st = lock(&self.st);
        st.policy = Some(source);
        st.policy_max = st
            .overrides
            .get("syspolicyd_max_pct")
            .map_or(max_pct, |v| *v as u32);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
    }

    /// Turn the thermal gate on: no further machine work while `source` reads below `min_pct`
    /// and some is running.
    pub fn set_thermal(&self, source: Arc<dyn crate::thermal::ThermalSource>, min_pct: u32) {
        let mut st = lock(&self.st);
        st.thermal = Some(source);
        st.thermal_min = st
            .overrides
            .get("thermal_min_pct")
            .map_or(min_pct, |v| *v as u32);
        if let Some(v) = st.overrides.get("thermal_max_c") {
            st.thermal_max = *v as u32;
        }
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
    }

    /// The thermal reading: (speed %, minimum %). `None` with no gate or no reading.
    pub fn thermal_read(&self) -> Option<(u32, u32)> {
        let mut st = lock(&self.st);
        self.cpu_gate(&mut st);
        st.thermal_read
    }

    /// What the thermal gate sees: the die temperature in °C and how long the SMC has
    /// power-limited the package in ms (each `None` without a reading), and why the gate holds
    /// work, if it does ("die 97 °C", "power limited").
    pub fn thermal_smc(&self) -> (Option<f32>, Option<u64>, Option<String>) {
        let mut st = lock(&self.st);
        self.cpu_gate(&mut st);
        (
            st.thermal_die,
            st.thermal_limited_ms,
            st.thermal_why.clone(),
        )
    }

    /// Tell the thermal gate whether the heat shed has work stopped now.
    pub fn set_shed_holding(&self, holding: bool) {
        self.shed_holding
            .store(holding, std::sync::atomic::Ordering::Relaxed);
    }

    /// The machine's CPU busy share, read afresh. `None` without a reading.
    pub fn cpu_busy_pct(&self) -> Option<u32> {
        let mut st = lock(&self.st);
        self.cpu_gate(&mut st);
        st.cpu_busy
    }

    /// The die limit of the thermal gate in °C (0: the die is ignored), owner overrides applied.
    pub fn thermal_max_c(&self) -> u32 {
        lock(&self.st).thermal_max
    }

    /// Read the CPU and stall sources afresh. Every plan is made right after
    /// this, so the ledger's stall reading is always current.
    fn cpu_gate(&self, st: &mut State) -> Option<CpuGate> {
        let max_ms = st.stall_ms;
        let stall = st.stall.as_ref().filter(|_| max_ms > 0).and_then(|source| {
            source
                .slow_ms()
                .map(|slow_ms| StallGate { slow_ms, max_ms })
        });
        st.ledger.set_stall(stall);
        let max_pct = st.policy_max;
        let policy = st
            .policy
            .as_ref()
            .filter(|_| max_pct > 0)
            .and_then(|source| {
                source
                    .busy_pct()
                    .map(|busy_pct| PolicyGate { busy_pct, max_pct })
            });
        st.ledger.set_policy(policy);
        st.policy_read = policy.map(|p| (p.busy_pct, p.max_pct));
        let (min_pct, max_c) = (st.thermal_min, st.thermal_max);
        let readings = st
            .thermal
            .as_ref()
            .map(|s| (s.speed_pct(), s.die_c(), s.limited_ms()));
        st.thermal_die = readings.and_then(|r| r.1);
        st.thermal_limited_ms = readings.and_then(|r| r.2);
        // Hot when the speed limit is low, the die is at its maximum, or power limiting has gone
        // on for 30 s. The gate carries which, so every wait names the condition that holds it.
        // A power or speed limit counts only while the machine is busy (or work is already
        // stopped for heat): with the CPU quiet the machine runs fine under it.
        st.cpu_busy = st.cpu.busy_pct();
        let loaded = crate::thermal::loaded(
            st.cpu_busy,
            self.shed_holding.load(std::sync::atomic::Ordering::Relaxed),
        );
        let hot = readings
            .and_then(|(sp, die, lim)| crate::thermal::hot(sp, die, lim, loaded, min_pct, max_c));
        let thermal = readings
            .and_then(|(sp, _, _)| sp.or(hot.map(|_| 100)))
            .filter(|_| min_pct > 0 || max_c > 0)
            .map(|speed_pct| ThermalGate {
                speed_pct,
                min_pct,
                hold: match hot {
                    Some(crate::thermal::Hot::Die(c)) => ThermalHold::Die { c, max_c },
                    Some(crate::thermal::Hot::Limited(ms)) => ThermalHold::PowerLimited { ms },
                    Some(crate::thermal::Hot::Speed(_)) | None => ThermalHold::Speed,
                },
            });
        st.ledger.set_thermal(thermal);
        // The hard ceiling the owner's update build never ignores: 2 °C over the hold.
        let ceiling = readings
            .and_then(|r| r.1)
            .filter(|c| max_c > 0 && *c > (max_c + 2) as f32);
        let ceiling = ceiling.map(|c| HeatCeiling {
            die_c: c.round() as u32,
            ceiling_c: max_c + 2,
        });
        st.ledger.set_heat_ceiling(ceiling);
        st.ceiling_why = ceiling.map(|c| {
            format!(
                "update waits: die {} °C over the {} °C ceiling",
                c.die_c, c.ceiling_c
            )
        });
        st.thermal_read = thermal.map(|t| (t.speed_pct, t.min_pct));
        st.thermal_why = hot.map(|h| h.why());
        match policy {
            Some(p) if p.busy_pct >= p.max_pct => {
                if st.policy_since.is_none() {
                    st.policy_since = Some(crate::daemon::now_ms());
                }
            }
            _ => st.policy_since = None,
        }
        if let Some(why) = Self::hold_text(st) {
            st.held_seen = Some((crate::daemon::now_ms(), why));
        }
        st.cpu_busy.map(|busy_pct| CpuGate {
            busy_pct,
            max_pct: st.cpu_max,
        })
    }

    /// The hold in force on this reading, if any ("held for heat (die 99 °C)").
    fn hold_text(st: &State) -> Option<String> {
        if let Some(why) = st.thermal_why.clone() {
            Some(format!("held for heat ({why})"))
        } else {
            st.cpu_busy
                .filter(|b| *b >= st.cpu_max && st.cpu_max > 0)
                .map(|b| format!("held for CPU ({b}% busy, limit {}%)", st.cpu_max))
        }
    }

    /// The `syspolicyd` reading, read afresh: (busy %, limit %, since when it has been at or
    /// over the limit). `None` while there is no gate or no reading.
    pub fn policy_hold(&self) -> Option<(u32, u32, Option<u64>)> {
        let mut st = lock(&self.st);
        self.cpu_gate(&mut st);
        st.policy_read.map(|(b, m)| (b, m, st.policy_since))
    }

    /// The overall CPU reading the compile gate uses, to read from outside the broker.
    pub fn cpu_source(&self) -> Arc<dyn CpuSource> {
        lock(&self.st).cpu.clone()
    }

    /// How long the primary CPU reading has been missing (ms), once that is long
    /// enough to alert on. The gate is on its fallback meanwhile.
    pub fn cpu_missing_ms(&self) -> Option<(u64, &'static str)> {
        let st = lock(&self.st);
        st.cpu
            .primary_missing_ms()
            .filter(|ms| *ms > crate::cpu::MISSING_ALERT_MS)
            .map(|ms| (ms, st.cpu.source()))
    }

    /// Hold every request that uses this machine while anything runs on it, or stop doing so:
    /// the memory free and the floor it is under, in MB, as the memory guard read them.
    pub fn set_memory_hold(&self, hold: Option<(u64, u64)>) {
        let mut st = lock(&self.st);
        let ended = st.mem_hold.is_some() && hold.is_none();
        st.mem_hold = hold;
        drop(st);
        if ended {
            self.cv.notify_all();
        }
    }

    /// The memory floor and what is free, `(floor, free)`: the guard's while it holds, else the
    /// owner's `floor_mb`.
    fn memory_gate(&self, st: &mut State) -> (Option<u64>, Option<u64>) {
        match st.mem_hold {
            Some((free, floor)) => (Some(floor), Some(free)),
            None => (st.floor_mb, self.free_memory(st)),
        }
    }

    fn free_memory(&self, st: &mut State) -> Option<u64> {
        st.floor_mb?;
        if let Some((at, v)) = st.mem {
            if at.elapsed() < Duration::from_secs(1) {
                return v;
            }
        }
        let v = measure_free_memory_mb();
        st.mem = Some((Instant::now(), v));
        v
    }

    /// Reap holders that died, then grant whatever can be granted. Called by
    /// everything that waits, and after everything that releases, so the next
    /// waiter starts at once.
    ///
    /// The lock files are probed with the broker lock released (a stalled disk
    /// must not block every reader of the broker); the guard comes back
    /// re-taken, and what changed meanwhile is ignored.
    fn pass<'a>(&'a self, mut st: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        use std::sync::atomic::Ordering::Relaxed;
        self.pass_count.fetch_add(1, Relaxed);
        st.passes += 1;
        // Claimed now, so a waiter that wakes while the files are read does not
        // start a second pass.
        st.last_pass = Some(Instant::now());
        st.pass_running = true;
        // Free space and free memory (`vm_stat`) are read below, with the lock released.
        let want_disk = st.disk.as_ref().and_then(|cfg| {
            let fresh = st.disk_read.is_some_and(|(at, _)| at.elapsed() < cfg.every);
            (!fresh).then(|| (cfg.source.clone(), cfg.paths.clone(), cfg.floor_mb))
        });
        let want_mem = st.floor_mb.is_some()
            && st
                .mem
                .is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(1));
        let mut probes = Probes::default();
        let snap = st.ledger.snapshot();
        probes.holders = snap.holders.iter().map(|h| h.id).collect();
        for (id, m) in &st.meta {
            if matches!(m, Meta::External { .. }) && st.ledger.holds(*id) {
                probes.holding.insert(*id);
            }
        }
        let alive_ids: Vec<u64> = snap
            .holders
            .iter()
            .map(|h| h.id)
            .filter(|id| {
                !matches!(
                    st.meta.get(id),
                    Some(
                        Meta::Outside { .. }
                            | Meta::Host { .. }
                            | Meta::Remote { .. }
                            | Meta::Other
                    )
                )
            })
            .collect();
        let classes: Vec<(String, u32)> = snap
            .capacity
            .iter()
            .filter(|(_, c)| c.kind == Kind::Machine)
            .map(|(k, c)| (k.clone(), c.units))
            .collect();
        drop(st);
        #[cfg(test)]
        {
            let hook = self
                .probe_hook
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(h) = hook {
                h();
            }
        }
        for id in alive_ids {
            probes.alive.insert(id, self.locks.alive(id));
        }
        for (class, units) in classes {
            let v = self.locks.slots(&class, units);
            probes.slots.insert(class, v);
        }
        let disk = want_disk.map(|(source, paths, floor_mb)| {
            crate::disk::least_free_mb(&*source, &paths)
                .map(|free_mb| DiskGate { free_mb, floor_mb })
        });
        let mem = want_mem.then(measure_free_memory_mb);
        let mut st = lock(&self.st);
        if let Some(g) = disk {
            st.disk_read = Some((Instant::now(), g));
            st.ledger.set_disk(g);
        }
        if let Some(v) = mem {
            st.mem = Some((Instant::now(), v));
        }
        self.apply_pass(&mut st, Some(&probes));
        st.pass_running = false;
        st
    }

    /// A pass for a release: grant what the freed units allow, at once, with no
    /// lock-file I/O. The next full pass does the reaping.
    fn quick_pass(&self, st: &mut State) {
        self.pass_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        st.passes += 1;
        self.refresh_disk(st);
        self.apply_pass(st, None);
    }

    /// The part of a pass that needs the lock and does no lock-file I/O.
    /// With no `probes` it only grants (and publishes); reaping dead holders and
    /// counting outside holders wait for the next full pass.
    fn apply_pass(&self, st: &mut State, probes: Option<&Probes>) {
        let now = crate::daemon::now_ms();
        let mut changed = false;
        let ids: Vec<u64> = if probes.is_some() {
            st.meta.keys().copied().collect()
        } else {
            vec![]
        };
        for id in ids {
            let Some(Meta::External {
                pipeline: _,
                opened,
                last_poll,
                granted_at,
                locked,
                pid,
                ..
            }) = st.meta.get_mut(&id)
            else {
                continue;
            };
            let mut silent_for = None;
            let dead = if st.ledger.holds(id) {
                // Granted since the probe began: nothing was read for it.
                let probes = probes.expect("ids is empty without probes");
                let Some(&alive) = probes
                    .alive
                    .get(&id)
                    .filter(|_| probes.holding.contains(&id))
                else {
                    continue;
                };
                if alive {
                    *locked = true;
                    false
                } else {
                    // Locked once and now free is the kernel saying the holder is
                    // gone. Not yet locked: with a known pid the client is gone only
                    // when its process is (a stalled machine must not cost a healthy
                    // client its grant); with no pid there is a grace period.
                    *locked
                        || if *pid > 0 {
                            !mason_step_host::registry::pid_alive(*pid)
                        } else {
                            granted_at.is_none_or(|g| g.elapsed() > Duration::from_secs(5))
                        }
                }
            } else {
                let _ = opened;
                if *pid > 0 {
                    // The requester is known: it is gone only when its process
                    // is. A late poll (a stalled disk holding the state lock)
                    // costs it nothing.
                    !mason_step_host::registry::pid_alive(*pid)
                } else {
                    let silent = last_poll.elapsed();
                    if silent > UNPOLLED_WAITER_REAP {
                        silent_for = Some(silent);
                        true
                    } else {
                        false
                    }
                }
            };
            if let Some(silent) = silent_for {
                let label = st
                    .ledger
                    .snapshot()
                    .waiting
                    .iter()
                    .find(|r| r.id == id)
                    .map(|r| r.label.clone())
                    .unwrap_or_default();
                tracing::warn!(
                    lease = id,
                    label = %label,
                    silent_s = silent.as_secs(),
                    "dropping a waiting request that has not polled and has no pid"
                );
            }
            if dead {
                st.ledger.release(id);
                st.meta.remove(&id);
                changed = true;
            }
        }
        if probes.is_some() {
            changed |= Self::release_ended_hosts(st);
            changed |= Self::release_ended_remote(st);
        }
        if let Some(probes) = probes {
            changed |= self.count_outside_holders(st, now, probes);
        }
        let (floor, free) = self.memory_gate(st);
        let gate = self.cpu_gate(st);
        let p = st.ledger.schedule_gated(now, free, floor, gate);
        // An agent waiting for its own `mason run` is not working: its deadline grows by the
        // wait, as it does for a `run_check` (s363). Open waits are added as they go, every
        // [`CREDIT_EVERY`], and the rest when granted (s417).
        let granted: HashSet<u64> = p.grants.iter().copied().collect();
        let State {
            meta,
            lease_tasks,
            wait_credit,
            ..
        } = &mut *st;
        for (id, m) in meta.iter_mut() {
            let Meta::External {
                credited,
                granted_at,
                ..
            } = m
            else {
                continue;
            };
            let grant = granted.contains(id);
            if granted_at.is_some() || !(grant || credited.elapsed() >= CREDIT_EVERY) {
                continue;
            }
            if grant {
                *granted_at = Some(Instant::now());
            }
            let w = credited.elapsed();
            *credited = Instant::now();
            if let Some(extra) = lease_tasks.get(id).and_then(|t| wait_credit.get(t)) {
                extra.add(w);
            }
        }
        if changed || !p.grants.is_empty() {
            self.cv.notify_all();
        }
        let stuck = deadlocks_in(st);
        for (resource, text) in &stuck {
            if !st.deadlocks_logged.contains(resource) {
                tracing::error!(%resource, "{text}");
            }
        }
        st.deadlocks_logged = stuck.iter().map(|(r, _)| r.clone()).collect();
        self.break_deadlocks(st, &stuck);
        self.publish_waits(st, now, free, floor, gate);
    }

    /// Fail the youngest self-waiting check of each resource whose self-deadlock has lasted
    /// the grace period, at most once per resource per minute. Its wait ends as cancelled, its
    /// caller reads [`DEADLOCK_RETRY`] from [`Broker::take_deadlock_failed`] and retries, and
    /// the other holders can finish. Nothing else is failed.
    fn break_deadlocks(&self, st: &mut State, stuck: &[(String, String)]) {
        let now = Instant::now();
        st.deadlock_since
            .retain(|r, _| stuck.iter().any(|(s, _)| s == r));
        for (resource, _) in stuck {
            let since = *st.deadlock_since.entry(resource.clone()).or_insert(now);
            if now.duration_since(since) < st.deadlock_grace {
                continue;
            }
            if st
                .deadlock_failed_at
                .get(resource)
                .is_some_and(|t| t.elapsed() < DEADLOCK_FAIL_EVERY)
            {
                continue;
            }
            let snap = st.ledger.snapshot();
            let youngest = snap
                .waiting
                .iter()
                .filter(|w| {
                    st.self_waits.contains_key(&w.id)
                        && w.needs.amounts.get(resource).copied().unwrap_or(0) > 0
                })
                .max_by_key(|w| (w.since, w.id))
                .map(|w| w.id);
            let Some(id) = youngest else { continue };
            // A request for no task asks under `NO_TASK` why it failed.
            let task = st.lease_tasks.get(&id).copied().unwrap_or(NO_TASK);
            tracing::error!(%resource, id, "self-deadlock: failing the youngest self-waiting check ({DEADLOCK_RETRY})");
            st.ledger.release(id);
            st.self_waits.remove(&id);
            st.deadlock_failed.insert(task);
            st.deadlock_failed_at.insert(resource.clone(), now);
            st.deadlock_since.remove(resource);
            self.cv.notify_all();
        }
    }

    /// Was `task`'s check request failed to break a self-deadlock? Reads and clears the mark.
    pub fn take_deadlock_failed(&self, task: TaskId) -> bool {
        lock(&self.st).deadlock_failed.remove(&task)
    }

    /// Set how long a self-deadlock lasts before a check is failed (tests).
    pub fn set_deadlock_grace(&self, d: Duration) {
        lock(&self.st).deadlock_grace = d;
    }

    /// Store the wait explanation of every waiting task, for readers that must
    /// not take the broker lock. The one place the snapshot is written.
    fn publish_waits(
        &self,
        st: &mut State,
        now: u64,
        free: Option<u64>,
        floor: Option<u64>,
        gate: Option<CpuGate>,
    ) {
        let waits = st.ledger.waits_gated(now, free, floor, gate);
        let by_id: HashMap<u64, TaskId> = st.by_task.iter().map(|(t, id)| (*id, *t)).collect();
        let snap: BTreeMap<TaskId, String> = waits
            .waits
            .iter()
            .filter_map(|(id, w)| by_id.get(id).map(|t| (*t, explain(w, now))))
            .collect();
        *self.waits_snap.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(snap);
        let runs = run_waits_of(st, &waits.waits, now);
        *self.waits_runs.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(runs);
        let batch_waits = batch_waits_of(&st.ledger.snapshot_at(now), &waits.waits, now);
        *self.waits_batch.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(batch_waits);
        let view = Self::wait_view_of(st, &waits.waits, now);
        *self.waits_view.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(view);
        let mut depth: HashMap<String, u32> = HashMap::new();
        for (id, w) in waits.waits.iter() {
            if by_id.contains_key(id) {
                *depth.entry(w.class()).or_default() += 1;
            }
        }
        let holders: WaitHolders = waits
            .waits
            .iter()
            .filter_map(|(id, w)| {
                by_id.get(id).map(|t| {
                    (
                        *t,
                        (
                            w.held_by.iter().map(|h| h.since).collect(),
                            depth.get(&w.class()).copied().unwrap_or(0),
                            w.position as u32,
                            w.held_by.iter().any(|h| is_check_lease(&h.label)),
                            w.held_by.iter().map(|h| h.id).collect(),
                        ),
                    )
                })
            })
            .collect();
        *self
            .waits_holders
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Arc::new(holders);

        let mut hold = self.cpu_hold.lock().unwrap_or_else(|e| e.into_inner());
        hold.observe(
            now,
            waits
                .waits
                .iter()
                .filter_map(|(id, w)| by_id.get(id).map(|t| (t.0, w.is_cpu()))),
        );
        self.cpu_held_ms
            .store(hold.max_held_ms(), std::sync::atomic::Ordering::Relaxed);
    }

    /// The most time one waiting task has spent under a CPU cause (at most one pass old).
    pub fn cpu_gate_held_ms(&self) -> u64 {
        self.cpu_held_ms.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Build the structured view of one plan from the broker's state.
    fn wait_view_of(
        st: &mut State,
        waits: &BTreeMap<u64, mason_scheduler::Wait>,
        now: u64,
    ) -> crate::waitview::WaitsView {
        let State {
            ledger,
            meta,
            by_task,
            lease_tasks,
            origins,
            ..
        } = st;
        origins.retain(|id, _| meta.contains_key(id));
        let snap = ledger.snapshot_at(now);
        let step_tasks: HashMap<u64, u64> = by_task.iter().map(|(t, id)| (*id, t.0)).collect();
        let task_of: HashMap<u64, u64> = step_tasks
            .iter()
            .map(|(id, t)| (*id, *t))
            .chain(lease_tasks.iter().map(|(id, t)| (*id, t.0)))
            .collect();
        let leases: HashMap<u64, String> = meta
            .iter()
            .filter_map(|(id, m)| match m {
                Meta::External { pipeline, .. } => Some((
                    *id,
                    origins
                        .get(id)
                        .cloned()
                        .or_else(|| pipeline.clone())
                        .unwrap_or_else(|| "cli".into()),
                )),
                Meta::Outside { .. } => Some((*id, "held outside the queue".into())),
                Meta::Host { .. } => {
                    Some((*id, "held by a step host from before the restart".into()))
                }
                Meta::Remote { .. } => Some((*id, "a GitHub run from before the restart".into())),
                Meta::Other => Some((*id, "not MASON's".into())),
                Meta::Task => None,
            })
            .collect();
        crate::waitview::build(&crate::waitview::Inputs {
            now,
            snap: &snap,
            waits,
            task_of: &task_of,
            step_tasks: &step_tasks,
            leases: &leases,
        })
    }

    /// The waits as data (at most one pass old): what each waiting task is held back by, the
    /// leases that belong to no task, and what most of the queue is held by.
    pub fn wait_view(&self) -> Arc<crate::waitview::WaitsView> {
        self.waits_view
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Holder grant times and class queue depth per waiting task (at most one pass old).
    pub fn waits_holders(&self) -> Arc<WaitHolders> {
        self.waits_holders
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Say where lease `id` came from.
    pub fn lease_set_origin(&self, id: u64, origin: &str) {
        let mut st = lock(&self.st);
        if st.meta.contains_key(&id) && !origin.trim().is_empty() {
            st.origins.insert(id, origin.trim().to_string());
        }
    }

    /// What the scheduler says of the waiting requests that belong to batch `batch`'s runs
    /// (those whose label names a run id starting `b<batch>-`), at most one pass old (#2770).
    pub fn batch_waits(&self, batch: u64) -> Vec<(String, String)> {
        let prefix = format!("b{batch}-");
        self.waits_batch
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(l, _)| batch_token(l, &prefix).is_some())
            .cloned()
            .collect()
    }

    /// The published wait explanations (at most one pass old).
    pub fn waits_snapshot(&self) -> Arc<BTreeMap<TaskId, String>> {
        self.waits_snap
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Make the ledger count every machine slot the kernel says is held. A slot
    /// held by a process the broker has no lease for (it took it before this
    /// daemon started) would otherwise look free: the broker granted it, and the
    /// grantee could not take the lock ("a slot is held by another process"),
    /// again and again until the holder ended. Each such slot is adopted as an
    /// outside holder, and released once the kernel says the slot is free.
    /// Only leases holding their locks are compared with the kernel, so a grant
    /// whose holder has not taken them yet never hides an outside holder.
    fn count_outside_holders(&self, st: &mut State, now: u64, probes: &Probes) -> bool {
        let snap = st.ledger.snapshot();
        // A holder came or went while the files were read: the reading and the
        // ledger no longer describe the same moment. The next pass redoes it.
        if snap.holders.iter().map(|h| h.id).collect::<BTreeSet<_>>() != probes.holders {
            return false;
        }
        let mut changed = false;
        for (class, cap) in snap
            .capacity
            .iter()
            .filter(|(_, c)| c.kind == Kind::Machine)
        {
            let Some(slots) = probes.slots.get(class) else {
                continue;
            };
            let kernel = slots.iter().filter(|s| s.is_some()).count() as u32;
            let mut outside: Vec<u64> = st
                .meta
                .iter()
                .filter(|(_, m)| matches!(m, Meta::Outside { class: c } if c == class))
                .map(|(id, _)| *id)
                .collect();
            outside.sort_unstable();
            // Only leases that hold their locks: a grant that has not taken them
            // yet is not one of the slots the kernel counts.
            let ours: u32 = snap
                .holders
                .iter()
                .filter(|h| {
                    !outside.contains(&h.id) && probes.alive.get(&h.id).copied().unwrap_or(false)
                })
                .map(|h| {
                    if h.needs.exclusive {
                        cap.units
                    } else {
                        h.needs.amounts.get(class).copied().unwrap_or(0)
                    }
                })
                .sum();
            let want = kernel.saturating_sub(ours) as usize;
            while outside.len() > want {
                let id = outside.pop().expect("not empty");
                st.ledger.release(id);
                st.meta.remove(&id);
                changed = true;
            }
            let mut labels = slots.iter().flatten().map(|h| h.label.clone());
            while outside.len() < want {
                let what = labels.next().unwrap_or_else(|| "unknown".into());
                let needs = Needs {
                    exclusive: false,
                    amounts: BTreeMap::from([(class.clone(), 1)]),
                    ..Default::default()
                };
                let id = st
                    .ledger
                    .adopt(needs, &format!("{what} (held outside the queue)"), now);
                st.meta.insert(
                    id,
                    Meta::Outside {
                        class: class.clone(),
                    },
                );
                outside.push(id);
                changed = true;
            }
        }
        changed
    }

    /// Count, as held, the slots of every command that still runs under a step host the
    /// previous daemon started (s589). Called once, before the first grant: until it is,
    /// the machine classes would look free. Each is released when its host's command ends.
    /// Only machine classes the broker knows are counted; the rest are not slots.
    pub fn adopt_hosts(&self, holds: &[crate::hostedcheck::HostHold]) {
        self.adopt_hosts_with(holds, None);
    }

    /// [`Broker::adopt_hosts`], and with `leases` the devices each command is on are taken
    /// again too, so that no other task is given one while it runs (#2399). Returns a line for
    /// each device that could not be taken: someone else holds it, a conflict to be told.
    pub fn adopt_hosts_with(
        &self,
        holds: &[crate::hostedcheck::HostHold],
        leases: Option<&Arc<mason_devices::lease::Leases>>,
    ) -> Vec<String> {
        let mut conflicts = vec![];
        let mut st = lock(&self.st);
        let now = crate::daemon::now_ms();
        let caps = st.ledger.snapshot().capacity;
        for h in holds {
            if let Some(leases) = leases {
                for dev in &h.devices {
                    match leases.try_take(dev, &format!("{} (from before the restart)", h.label)) {
                        Some(l) => st.host_devices.entry(h.dir.clone()).or_default().push(l),
                        None => {
                            let line = format!(
                                "device {dev} is in use by the command of {} and cannot be locked again: another process holds it",
                                h.label
                            );
                            tracing::warn!(%line, "host conflict");
                            conflicts.push(line);
                        }
                    }
                }
            }
            let amounts: BTreeMap<String, u32> = h
                .uses
                .iter()
                .filter(|(k, n)| **n > 0 && caps.get(*k).is_some_and(|c| c.kind == Kind::Machine))
                .map(|(k, n)| (k.clone(), *n))
                .collect();
            if amounts.is_empty() {
                continue;
            }
            let needs = Needs {
                exclusive: false,
                amounts,
                ..Default::default()
            };
            let id = st.ledger.adopt(
                needs,
                &format!("{} (from before the restart)", h.label),
                now,
            );
            // A batch's own run from before it landed is not other work's slot.
            let name = h.dir.file_name().and_then(|n| n.to_str());
            if name.and_then(crate::hostholds::round_batch).is_some() {
                st.ledger.set_landing_holder(id);
            }
            st.meta.insert(
                id,
                Meta::Host {
                    dir: h.dir.clone(),
                    run: h.run,
                },
            );
        }
        conflicts
    }

    /// The step run `run` of `task` asks for units that a host it started before the restart
    /// still holds: hand it that adopted entry, with the same ledger id and the same units, as
    /// its lease, instead of queueing a second request beside its own surviving command
    /// (#2399). `None` when no running host of that run holds all of `needs` (or `needs` asks for
    /// nothing, or for the whole machine): the step then asks as any other. A landing batch's
    /// host is recorded under the landing step's run, and is the batch's to take.
    pub fn take_over_host(
        self: &Arc<Self>,
        task: TaskId,
        run: u64,
        needs: &Needs,
        rank: Rank,
    ) -> Option<Lease> {
        self.take_over(task, needs, rank, |dir, r| {
            r == Some(run) && batch_of_host(dir).is_none()
        })
    }

    /// [`Broker::take_over_host`] for a reopened landing batch, ranked as its first task
    /// `task`: a batch's runs belong to no step run of their own, so its host is known by its
    /// id, that of one of the batch's verification rounds.
    pub fn take_over_batch_host(
        self: &Arc<Self>,
        batch: u64,
        task: TaskId,
        needs: &Needs,
        rank: Rank,
    ) -> Option<Lease> {
        self.take_over(task, needs, rank, |dir, _| {
            batch_of_host(dir) == Some(batch)
        })
    }

    /// Does a host that batch `batch` started on this machine before a restart still run?
    pub fn batch_has_host(&self, batch: u64) -> bool {
        use mason_step_host::registry::{status_of, HostState};
        lock(&self.st).meta.values().any(|m| {
            matches!(m, Meta::Host { dir, .. } if batch_of_host(dir) == Some(batch)
                && matches!(status_of(dir), Ok(s) if s.state == HostState::Running))
        })
    }

    /// Make the adopted entry of a running host that `is` accepts, and that holds all of
    /// `needs`, the lease of `task`. An entry is handed out once, so its units count once.
    fn take_over(
        self: &Arc<Self>,
        task: TaskId,
        needs: &Needs,
        rank: Rank,
        is: impl Fn(&Path, Option<u64>) -> bool,
    ) -> Option<Lease> {
        use mason_step_host::registry::{status_of, HostState};
        // A request for nothing would take any host, and keep its units as long as it lasts.
        if needs.exclusive || needs.amounts.is_empty() {
            return None;
        }
        let mut st = lock(&self.st);
        let (id, amounts, label) = st.meta.iter().find_map(|(id, m)| {
            let Meta::Host { dir, run } = m else {
                return None;
            };
            if !is(dir, *run) || st.host_owned.contains(id) {
                return None;
            }
            let held = st.ledger.holder(*id)?;
            let covered = needs
                .amounts
                .iter()
                .all(|(k, n)| held.needs.amounts.get(k).is_some_and(|h| h >= n));
            (covered && matches!(status_of(dir), Ok(s) if s.state == HostState::Running))
                .then(|| (*id, held.needs.amounts.clone(), held.label.clone()))
        })?;
        st.host_owned.insert(id);
        st.by_task.insert(task, id);
        Some(Lease {
            b: self.clone(),
            id,
            task: Some(task),
            held: None,
            amounts,
            rank,
            asked_ms: crate::daemon::now_ms(),
            label,
            flex: false,
            exclusive: false,
        })
    }

    /// The size of the `gha-debt` pool, which is declared here if it is not yet. A payment
    /// makes the pool, so after a restart a request may name it before any payment has asked: it
    /// gets the default size, and the payment sets the project's own when it asks.
    fn declare_debt_pool(st: &mut State) -> u32 {
        let name = mason_scheduler::GHA_DEBT;
        if let Some(c) = st.ledger.capacity(name) {
            return c.units;
        }
        st.ledger
            .set_capacity(name, DEFAULT_DEBT_CAP_UNITS, Kind::Pool);
        st.pools.insert(name.to_string());
        DEFAULT_DEBT_CAP_UNITS
    }

    /// A debt payment's `gha` units count against the `gha-debt` cap too, as the lease that held
    /// them did before a restart (#821). Adopted debts may together exceed the cap, being already
    /// out: no new payment is granted until they end.
    fn count_against_debt_cap(
        st: &mut State,
        kind: &str,
        label: &str,
        amounts: &mut BTreeMap<String, u32>,
    ) {
        let Some(gha) = amounts.get(GHA).copied() else {
            return;
        };
        // Work other than a landing's counts against the work pool as well; adopted work may
        // together exceed it, being already out: no new request for it is granted until they end.
        Self::add_work_share(st, kind == "batch" || label.starts_with("batch"), amounts);
        if kind != "debt" {
            return;
        }
        // Clamped to the pool: an adopted run with more units than the pool is counted at the
        // pool's size, not left to wait forever (#3390).
        let cap = Self::declare_debt_pool(st);
        amounts.insert(mason_scheduler::GHA_DEBT.to_string(), gha.min(cap));
    }

    /// Count, as held, the runner units of every remote run whose record says it is still in
    /// progress (#700). Called with [`Broker::adopt_hosts`], before the first grant.
    pub fn adopt_remote(&self, holds: &[crate::remote::RemoteHold]) {
        let mut st = lock(&self.st);
        let now = crate::daemon::now_ms();
        // Runs GitHub is running are out whatever the cap says: counted first. A run still
        // queued there is counted only while its units fit the pool; the rest wait (#2520).
        let mut order: Vec<&crate::remote::RemoteHold> = holds.iter().collect();
        order.sort_by_key(|h| h.queued);
        for h in order {
            if h.queued && Self::over_cap(&st, h) {
                st.adopt_waiting.push(h.clone());
                continue;
            }
            Self::adopt_hold(&mut st, h, now, "from before the restart");
        }
    }

    /// Whether counting `h`'s units would put a pool over its limit.
    fn over_cap(st: &State, h: &crate::remote::RemoteHold) -> bool {
        let used = st.ledger.snapshot().used;
        h.units.iter().any(|(k, n)| {
            *n > 0
                && st.pools.contains(k)
                && st
                    .ledger
                    .capacity(k)
                    .is_some_and(|c| used.get(k).copied().unwrap_or(0).saturating_add(*n) > c.units)
        })
    }

    fn adopt_hold(st: &mut State, h: &crate::remote::RemoteHold, now: u64, why: &str) {
        let mut amounts: BTreeMap<String, u32> = h
            .units
            .iter()
            .filter(|(k, n)| **n > 0 && st.pools.contains(*k))
            .map(|(k, n)| (k.clone(), *n))
            .collect();
        if amounts.is_empty() {
            return;
        }
        Self::count_against_debt_cap(st, &h.kind, &h.label, &mut amounts);
        let id = st.ledger.adopt(
            Needs {
                exclusive: false,
                amounts,
                ..Default::default()
            },
            &format!("{} ({why})", h.label),
            now,
        );
        st.meta.insert(
            id,
            Meta::Remote {
                key: h.key.clone(),
                record: h.record.clone(),
            },
        );
    }

    /// The adopted runs still queued at GitHub and not counted, for `mason resources`.
    pub fn adopt_waiting(&self) -> Vec<crate::remote::RemoteHold> {
        lock(&self.st).adopt_waiting.clone()
    }

    /// Count the waiting adopted runs that have started at GitHub, or that now fit the pool;
    /// forget those whose run ended. A queued run is not counted while a landing request waits
    /// for the same pool, so the landing is not held behind runs that have not started.
    fn promote_adopt_waiting(st: &mut State) {
        if st.adopt_waiting.is_empty() {
            return;
        }
        let now = crate::daemon::now_ms();
        let landing_pools: BTreeSet<String> = st
            .ledger
            .snapshot()
            .waiting
            .iter()
            .filter(|r| r.rank.is_landing())
            .flat_map(|r| r.needs.amounts.keys().cloned())
            .collect();
        let waiting = std::mem::take(&mut st.adopt_waiting);
        for h in waiting {
            if crate::remote::record_ended(&h.record) {
                continue;
            }
            let queued = crate::remote::record_queued(&h.record);
            let blocked = queued
                && (Self::over_cap(st, &h) || h.units.keys().any(|k| landing_pools.contains(k)));
            if blocked {
                st.adopt_waiting.push(h);
            } else {
                Self::adopt_hold(st, &h, now, "from before the restart");
            }
        }
    }

    /// Count as held the runner units of a dispatched run that no lease holds (#1957): a run
    /// out at GitHub must be counted so the test steps that wait are not passed by it. Held
    /// until the record ends. Nothing if a hold for this record is already counted. Returns
    /// whether it adopted. Apart from [`Broker::adopt_remote`], which counts the holds of a start.
    pub fn adopt_out_remote(&self, h: &crate::remote::RemoteHold) -> bool {
        let mut st = lock(&self.st);
        let counted = st
            .meta
            .values()
            .any(|m| matches!(m, Meta::Remote { record, .. } if *record == h.record));
        if counted || st.adopt_waiting.iter().any(|w| w.record == h.record) {
            return false;
        }
        let mut amounts: BTreeMap<String, u32> = h
            .units
            .iter()
            .filter(|(k, n)| **n > 0 && st.pools.contains(*k))
            .map(|(k, n)| (k.clone(), *n))
            .collect();
        if amounts.is_empty() {
            return false;
        }
        Self::count_against_debt_cap(&mut st, &h.kind, &h.label, &mut amounts);
        let id = st.ledger.adopt(
            Needs {
                exclusive: false,
                amounts,
                ..Default::default()
            },
            &h.label,
            crate::daemon::now_ms(),
        );
        st.meta.insert(
            id,
            Meta::Remote {
                key: h.key.clone(),
                record: h.record.clone(),
            },
        );
        true
    }

    /// The units counted for the adopted run behind `record` (for the tests).
    #[cfg(test)]
    pub(crate) fn lease_units_of_adopted(&self, record: &std::path::Path) -> BTreeMap<String, u32> {
        let st = lock(&self.st);
        let id = st.meta.iter().find_map(|(id, m)| match m {
            Meta::Remote { record: r, .. } if r == record => Some(*id),
            _ => None,
        });
        id.map(|id| {
            st.ledger
                .snapshot()
                .holders
                .iter()
                .find(|h| h.id == id)
                .map(|h| h.needs.amounts.clone())
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// The holders' labels (for the tests).
    #[cfg(test)]
    pub(crate) fn holder_labels(&self) -> Vec<String> {
        lock(&self.st)
            .ledger
            .snapshot()
            .holders
            .iter()
            .map(|h| h.label.clone())
            .collect()
    }

    /// One probe of the adopted runs' records (for the tests).
    #[cfg(test)]
    pub(crate) fn probe_remote_for_test(&self) {
        let mut st = lock(&self.st);
        Self::release_ended_remote(&mut st);
    }

    /// The (key, record) of each adopted remote run still counted as held.
    pub fn adopted_remote(&self) -> Vec<(String, std::path::PathBuf)> {
        let st = lock(&self.st);
        // The waiting ones too: the reaper judges them like the counted ones (#2520).
        st.meta
            .values()
            .filter_map(|m| match m {
                Meta::Remote { key, record } => Some((key.clone(), record.clone())),
                _ => None,
            })
            .chain(
                st.adopt_waiting
                    .iter()
                    .map(|h| (h.key.clone(), h.record.clone())),
            )
            .collect()
    }

    /// Cut each counted adopted run to `want(record)` runner jobs (0 when every job is done) when it holds more:
    /// GitHub finished the rest. An adopted run is booked at its jobs still out when it is
    /// found, and no thread of ours gives a unit back as each later job ends, so without this
    /// it held a finished job's runner until the whole run ended (on 2026-12-16 a run with 7 of
    /// 8 jobs done held 8). Never grows a hold. Returns `(key, held, now)` for each one cut.
    pub fn shrink_adopted_to(
        &self,
        want: &dyn Fn(&std::path::Path) -> Option<u32>,
    ) -> Vec<(String, u32, u32)> {
        let mut st = lock(&self.st);
        let adopted: Vec<(u64, String, std::path::PathBuf)> = st
            .meta
            .iter()
            .filter_map(|(id, m)| match m {
                Meta::Remote { key, record } => Some((*id, key.clone(), record.clone())),
                _ => None,
            })
            .collect();
        let mut out = vec![];
        for (id, key, record) in adopted {
            let Some(want) = want(&record) else {
                continue;
            };
            let Some(h) = st.ledger.holder(id) else {
                continue;
            };
            let held = h.needs.amounts.get(GHA).copied().unwrap_or(0);
            if want >= held {
                continue;
            }
            let cut = held - want;
            // Every runner pool share the run holds moves with its jobs: one unit per job.
            let give: BTreeMap<String, u32> = h
                .needs
                .amounts
                .iter()
                .filter(|(k, _)| {
                    mason_scheduler::is_gha_pool(k)
                        || k.as_str() == GHA_WORK
                        || k.as_str() == mason_scheduler::GHA_DEBT
                })
                .map(|(k, n)| (k.clone(), (*n).min(cut)))
                .collect();
            st.ledger.shrink(id, &give);
            out.push((key, held, want));
        }
        if !out.is_empty() {
            st = self.pass(st);
            drop(st);
            self.cv.notify_all();
        }
        out
    }

    /// The counted adopted runs as `(holder id, key, record, runner units held)`, for the
    /// reconcile against GitHub's job list.
    pub fn adopted_remote_held(
        &self,
    ) -> Vec<(u64, String, std::path::PathBuf, BTreeMap<String, u32>)> {
        let st = lock(&self.st);
        st.meta
            .iter()
            .filter_map(|(id, m)| match m {
                Meta::Remote { key, record } => {
                    let units = st
                        .ledger
                        .holder(*id)?
                        .needs
                        .amounts
                        .iter()
                        .filter(|(k, n)| **n > 0 && mason_scheduler::is_gha_pool(k))
                        .map(|(k, n)| (k.clone(), *n))
                        .collect();
                    Some((*id, key.clone(), record.clone(), units))
                }
                _ => None,
            })
            .collect()
    }

    /// Cut the holder `id` (a lease's or an adopted run's) to `want` units of each runner pool
    /// named there: GitHub has fewer jobs of the run queued or in progress than it holds units.
    /// Never grows a hold, and the waiters are woken to take the freed units. Returns
    /// `(pool, held, now)` for each pool cut.
    pub fn shrink_remote_to(
        &self,
        id: u64,
        want: &BTreeMap<String, u32>,
    ) -> Vec<(String, u32, u32)> {
        let mut st = lock(&self.st);
        let Some(h) = st.ledger.holder(id) else {
            return vec![];
        };
        let mut give: BTreeMap<String, u32> = BTreeMap::new();
        let mut out = vec![];
        for (pool, w) in want {
            if !mason_scheduler::is_gha_pool(pool) {
                continue;
            }
            let held = h.needs.amounts.get(pool).copied().unwrap_or(0);
            if *w >= held {
                continue;
            }
            let cut = held - *w;
            give.insert(pool.clone(), cut);
            if pool == GHA {
                // The work and debt shares move with the run's jobs.
                for k in [GHA_WORK, mason_scheduler::GHA_DEBT] {
                    if let Some(n) = h.needs.amounts.get(k) {
                        give.insert(k.to_string(), (*n).min(cut));
                    }
                }
            }
            out.push((pool.clone(), held, *w));
        }
        if out.is_empty() {
            return out;
        }
        st.ledger.shrink(id, &give);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
        out
    }

    /// Release the adopted remote runs (counted or waiting) for which `release(key, record)` says
    /// so, and return them: one run, one hold, and a run GitHub has finished holds nothing.
    pub fn release_adopted_where(
        &self,
        release: &dyn Fn(&str, &std::path::Path) -> bool,
    ) -> Vec<(String, std::path::PathBuf)> {
        let mut st = lock(&self.st);
        let ids: Vec<u64> = st
            .meta
            .iter()
            .filter_map(|(id, m)| match m {
                Meta::Remote { key, record } => release(key, record).then_some(*id),
                _ => None,
            })
            .collect();
        let mut out = vec![];
        for id in ids {
            st.ledger.release(id);
            if let Some(Meta::Remote { key, record }) = st.meta.remove(&id) {
                out.push((key, record));
            }
        }
        let before = st.adopt_waiting.len();
        st.adopt_waiting.retain(|h| {
            let drop = release(&h.key, &h.record);
            if drop {
                out.push((h.key.clone(), h.record.clone()));
            }
            !drop
        });
        if !out.is_empty() || st.adopt_waiting.len() != before {
            Self::promote_adopt_waiting(&mut st);
        }
        out
    }

    /// The runs taken over by a newer check whose hold, record and ref the reaper still owes a
    /// verdict (#1253).
    pub fn taken_over_remote(&self) -> Vec<(String, std::path::PathBuf)> {
        lock(&self.st).taken_over.clone()
    }

    /// Stop tracking taken-over runs whose `keep` says no (their record is gone).
    pub fn forget_taken_over(&self, keep: &dyn Fn(&std::path::Path) -> bool) {
        lock(&self.st).taken_over.retain(|(_, r)| keep(r));
    }

    /// The run `key` asks for its units again after a restart: give back those adopted for it,
    /// so it is not counted twice. Returns whether there were any.
    pub fn take_over_remote(&self, key: &str) -> bool {
        let mut st = lock(&self.st);
        let ids: Vec<u64> = st
            .meta
            .iter()
            .filter_map(|(id, m)| match m {
                Meta::Remote { key: k, .. } if k == key => Some(*id),
                _ => None,
            })
            .collect();
        for id in &ids {
            st.ledger.release(*id);
            st.meta.remove(id);
        }
        !ids.is_empty()
    }

    /// [`Broker::take_over_remote`] for every adopted run whose key `matches`: a check's key is
    /// its run id, which the caller knows only by its prefix (#818).
    pub fn take_over_remote_where(&self, matches: &dyn Fn(&str) -> bool) -> bool {
        let mut st = lock(&self.st);
        let ids: Vec<u64> = st
            .meta
            .iter()
            .filter_map(|(id, m)| match m {
                Meta::Remote { key: k, .. } if matches(k) => Some(*id),
                _ => None,
            })
            .collect();
        for id in &ids {
            st.ledger.release(*id);
            if let Some(Meta::Remote { key, record }) = st.meta.remove(id) {
                if !st.taken_over.iter().any(|(_, r)| *r == record) {
                    st.taken_over.push((key, record));
                }
            }
        }
        !ids.is_empty()
    }

    /// Give back the units of an adopted remote run that has ended.
    fn release_ended_remote(st: &mut State) -> bool {
        let ended: Vec<u64> = st
            .meta
            .iter()
            .filter_map(|(id, m)| match m {
                Meta::Remote { record, .. } => crate::remote::record_ended(record).then_some(*id),
                _ => None,
            })
            .collect();
        for id in &ended {
            st.ledger.release(*id);
            st.meta.remove(id);
        }
        let before = st.adopt_waiting.len();
        Self::promote_adopt_waiting(st);
        !ended.is_empty() || st.adopt_waiting.len() != before
    }

    /// Give back the slots of a host whose command ended (or whose host is gone).
    fn release_ended_hosts(st: &mut State) -> bool {
        use mason_step_host::registry::{status_of, HostState};
        let ended: Vec<u64> = st
            .meta
            .iter()
            .filter_map(|(id, m)| match m {
                Meta::Host { dir, .. } => (!st.host_owned.contains(id)
                    && !matches!(
                        status_of(dir),
                        Ok(s) if s.state == HostState::Running
                    ))
                .then_some(*id),
                _ => None,
            })
            .collect();
        for id in &ended {
            st.ledger.release(*id);
            st.meta.remove(id);
        }
        // Devices of a host that ended are let go (a lease that took the host over lets go of
        // its own when it is released).
        let owned: HashSet<PathBuf> = st
            .meta
            .values()
            .filter_map(|m| match m {
                Meta::Host { dir, .. } => Some(dir.clone()),
                _ => None,
            })
            .collect();
        let gone: Vec<PathBuf> = st
            .host_devices
            .keys()
            .filter(|d| {
                !owned.contains(*d)
                    && !matches!(status_of(d), Ok(s) if s.state == HostState::Running)
            })
            .cloned()
            .collect();
        for d in &gone {
            st.host_devices.remove(d);
        }
        !ended.is_empty() || !gone.is_empty()
    }

    /// Record, for the length of one `on_wait` call, what the wait is for. The callback reads
    /// it with `wait_class`.
    fn say_class(&self, task: TaskId, class: Option<String>) {
        let mut st = lock(&self.st);
        match class {
            Some(c) => {
                st.wait_class.insert(task, c);
            }
            None => {
                st.wait_class.remove(&task);
            }
        }
    }

    /// What the wait `task` has just announced is for. Only meaningful inside `on_wait`.
    pub fn wait_class(&self, task: TaskId) -> Option<String> {
        lock(&self.st).wait_class.get(&task).cloned()
    }

    /// Wait for a step's resources, all at once. `alive` says whether the step
    /// is still wanted (a cancelled task stops waiting). `on_wait` is called
    /// once, with the explanation, if the step has to wait at all. Time spent
    /// here is outside every step timeout, which only start afterwards.
    pub fn acquire(
        self: &Arc<Self>,
        task: TaskId,
        label: &str,
        rank: Rank,
        needs: Needs,
        alive: &dyn Fn() -> bool,
        on_wait: &mut dyn FnMut(&str),
    ) -> Result<Lease, Cancelled> {
        self.acquire_as(
            task, label, rank, needs, alive, on_wait, false, None, false, None,
        )
    }

    /// [`Broker::acquire`] with how long the work is expected to hold it (s385), so it may
    /// run while the machine drains for an exclusive request if it will be done in time.
    /// `beside` as in [`Broker::acquire_beside`].
    #[allow(clippy::too_many_arguments)]
    pub fn acquire_expecting(
        self: &Arc<Self>,
        task: TaskId,
        label: &str,
        rank: Rank,
        needs: Needs,
        alive: &dyn Fn() -> bool,
        on_wait: &mut dyn FnMut(&str),
        beside: bool,
        expected_ms: Option<u64>,
    ) -> Result<Lease, Cancelled> {
        self.acquire_as(
            task,
            label,
            rank,
            needs,
            alive,
            on_wait,
            beside,
            expected_ms,
            false,
            None,
        )
    }

    /// [`Broker::acquire_expecting`] that never queues: the lease when it is granted at once,
    /// else the request is withdrawn and `Err(Cancelled)` comes back. For a request that has a
    /// better place to wait and is only taking a unit that has just come free (a check that left
    /// the runner queue for a node): it is a step's own request, not one made beside it.
    pub fn try_acquire_expecting(
        self: &Arc<Self>,
        task: TaskId,
        label: &str,
        rank: Rank,
        needs: Needs,
        expected_ms: Option<u64>,
    ) -> Result<Lease, Cancelled> {
        self.acquire_as(
            task,
            label,
            rank,
            needs,
            &|| true,
            &mut |_| {},
            false,
            expected_ms,
            true,
            None,
        )
    }

    /// [`Broker::acquire`] for one of several requests a step makes at once (s345: suites run
    /// side by side). It is recorded like a `mason run` command's request, beside the step's
    /// own, so it never takes the step's place in `by_task`.
    pub fn acquire_beside(
        self: &Arc<Self>,
        task: TaskId,
        label: &str,
        rank: Rank,
        needs: Needs,
        alive: &dyn Fn() -> bool,
        on_wait: &mut dyn FnMut(&str),
    ) -> Result<Lease, Cancelled> {
        self.acquire_as(
            task, label, rank, needs, alive, on_wait, true, None, false, None,
        )
    }

    /// [`Broker::acquire_beside`] for a check whose caller holds the lease `blocks`, a slot of
    /// this machine, until the check ends (#1149). The request is ranked ahead of all other
    /// pipeline work but a landing ([`Rank::holding`]), so it does not wait behind other tasks'
    /// step starts, and is recorded so that a self-deadlock is seen and explained.
    pub fn acquire_for_check(
        self: &Arc<Self>,
        task: TaskId,
        label: &str,
        rank: Rank,
        needs: Needs,
        blocks: u64,
        alive: &dyn Fn() -> bool,
    ) -> Result<Lease, Cancelled> {
        self.acquire_as(
            task,
            label,
            rank,
            needs,
            alive,
            &mut |_| {},
            true,
            None,
            false,
            Some(blocks),
        )
    }

    /// [`Broker::acquire_beside`] that never queues (#1025): the lease when it is granted at once,
    /// else the request is withdrawn and `Err(Cancelled)` comes back. Two callers cannot both
    /// take the last unit: the grant is decided under the broker's lock.
    pub fn try_acquire_beside(
        self: &Arc<Self>,
        task: TaskId,
        label: &str,
        rank: Rank,
        needs: Needs,
    ) -> Result<Lease, Cancelled> {
        self.acquire_as(
            task,
            label,
            rank,
            needs,
            &|| true,
            &mut |_| {},
            true,
            None,
            true,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn acquire_as(
        self: &Arc<Self>,
        task: TaskId,
        label: &str,
        rank: Rank,
        needs: Needs,
        alive: &dyn Fn() -> bool,
        on_wait: &mut dyn FnMut(&str),
        beside: bool,
        expected_ms: Option<u64>,
        nowait: bool,
        blocks: Option<u64>,
    ) -> Result<Lease, Cancelled> {
        self.acquire_at(
            task,
            label,
            rank,
            needs,
            alive,
            on_wait,
            beside,
            expected_ms,
            nowait,
            None,
            blocks,
            None,
        )
    }

    /// [`Broker::acquire_expecting`] for a suite's request for runner units, which may be moved to
    /// a node's unit while it waits ([`Broker::retarget_to_node`]): it is registered under `hop`
    /// from the moment it queues until it is granted or withdrawn.
    #[allow(clippy::too_many_arguments)]
    pub fn acquire_hopping(
        self: &Arc<Self>,
        task: TaskId,
        label: &str,
        rank: Rank,
        needs: Needs,
        alive: &dyn Fn() -> bool,
        on_wait: &mut dyn FnMut(&str),
        beside: bool,
        expected_ms: Option<u64>,
        hop: HopTarget,
    ) -> Result<Lease, Cancelled> {
        self.acquire_at(
            task,
            label,
            rank,
            needs,
            alive,
            on_wait,
            beside,
            expected_ms,
            false,
            None,
            None,
            Some(hop),
        )
    }

    /// The requests waiting for runner units that were made with [`Broker::acquire_hopping`], in
    /// the order the broker would grant them.
    pub fn hop_candidates(&self) -> Vec<HopCandidate> {
        let st = lock(&self.st);
        if st.hops.is_empty() {
            return vec![];
        }
        st.ledger
            .snapshot()
            .waiting
            .iter()
            .filter(|r| {
                r.needs
                    .amounts
                    .keys()
                    .any(|k| mason_scheduler::is_gha_pool(k))
            })
            .filter_map(|r| {
                st.hops.get(&r.id).map(|t| HopCandidate {
                    id: r.id,
                    target: t.clone(),
                    since_ms: r.since,
                    rank: r.rank,
                })
            })
            .collect()
    }

    /// Does a request of `task` in `project` wait for runner units and hold none yet? A run GitHub
    /// has been given a runner for (or a dispatched one) is not waiting.
    pub fn task_waits_for_runner(&self, project: &str, task: u64) -> bool {
        self.hop_candidates()
            .iter()
            .any(|c| c.target.project == project && c.target.task.is_some_and(|t| t.0 == task))
    }

    /// How many requests wait for units of `resource` (a node's, say).
    pub fn waiting_for(&self, resource: &str) -> u32 {
        let st = lock(&self.st);
        st.ledger
            .snapshot()
            .waiting
            .iter()
            .filter(|r| r.needs.amounts.get(resource).is_some_and(|n| *n > 0))
            .count() as u32
    }

    /// How many requests wait for units of `resource` and rank ahead of `rank`: what a request of
    /// that rank would really queue behind there (a lower-ranked waiter never delays it).
    pub fn waiting_ahead_of(&self, resource: &str, rank: Rank) -> u32 {
        let st = lock(&self.st);
        st.ledger
            .snapshot()
            .waiting
            .iter()
            .filter(|r| r.rank < rank && r.needs.amounts.get(resource).is_some_and(|n| *n > 0))
            .count() as u32
    }

    /// How many units of `resource` are held by work below the landing band: everything that is
    /// not a landing batch's own work. A landing run's width counts only these as busy (they
    /// are what it queues behind); units other waiting requests merely want are not busy.
    pub fn units_held_below_landing(&self, resource: &str) -> u32 {
        let st = lock(&self.st);
        st.ledger
            .snapshot()
            .holders
            .iter()
            .filter(|h| gha_kind(&h.label) != "landing")
            .map(|h| h.needs.amounts.get(resource).copied().unwrap_or(0))
            .sum()
    }

    /// Does anything that is not a landing batch's work hold a unit of `resource`? A landing
    /// request queued for it is granted the next unit such a holder frees, ahead of every lower
    /// rank that waits.
    pub fn held_below_landing(&self, resource: &str) -> bool {
        let st = lock(&self.st);
        st.ledger.snapshot().holders.iter().any(|h| {
            h.needs.amounts.get(resource).is_some_and(|n| *n > 0) && gha_kind(&h.label) != "landing"
        })
    }

    /// Change a waiting request for runner units into one for `units` (a node's), keeping its
    /// place in line: same id, rank and arrival, so it does not lose its turn to newer work for
    /// the node. Its other needs stay; its runner units (and a debt's cap share) go. Only a
    /// request that has not been granted moves: `None` once it holds anything, was withdrawn, or
    /// was not made with [`Broker::acquire_hopping`]. Otherwise when it began to wait, in ms.
    pub fn retarget_to_node(&self, id: u64, units: BTreeMap<String, u32>) -> Option<u64> {
        let mut st = lock(&self.st);
        st.hops.get(&id)?;
        let req = st
            .ledger
            .snapshot()
            .waiting
            .into_iter()
            .find(|r| r.id == id)?;
        let mut needs = req.needs.clone();
        needs.amounts.retain(|k, _| {
            !mason_scheduler::is_gha_pool(k) && k != mason_scheduler::GHA_DEBT && k != GHA_WORK
        });
        needs.amounts.extend(units);
        needs.flex = false;
        if !st.ledger.retarget(id, needs) {
            return None;
        }
        st.hops.remove(&id);
        self.quick_pass(&mut st);
        drop(st);
        self.cv.notify_all();
        Some(req.since)
    }

    /// [`Broker::acquire_as`]. `again`: a request made again for a lease that gave its units
    /// back (#820): its rank as the first request had it, and when that began waiting, so it
    /// keeps its place in line.
    #[allow(clippy::too_many_arguments)]
    fn acquire_at(
        self: &Arc<Self>,
        task: TaskId,
        label: &str,
        rank: Rank,
        needs: Needs,
        alive: &dyn Fn() -> bool,
        on_wait: &mut dyn FnMut(&str),
        beside: bool,
        expected_ms: Option<u64>,
        nowait: bool,
        again: Option<(Rank, u64)>,
        blocks: Option<u64>,
        hop: Option<HopTarget>,
    ) -> Result<Lease, Cancelled> {
        let mut needs = needs;
        let (rank, asked_ms) = {
            match again {
                Some((r, since)) => (r, since),
                None => {
                    // A check whose caller holds a slot until it ends goes ahead of other
                    // pipeline work (#1149).
                    let rank = match blocks {
                        Some(_) => rank.holding(),
                        None => rank,
                    };
                    (rank, crate::daemon::now_ms())
                }
            }
        };
        let id = {
            let mut st = lock(&self.st);
            Self::add_work_share(&st, rank.is_landing(), &mut needs.amounts);
            if needs.amounts.contains_key(mason_scheduler::GHA_DEBT) {
                Self::declare_debt_pool(&mut st);
            }
            let id = st.ledger.submit(rank, needs.clone(), label, asked_ms);
            st.ledger.set_expected(id, expected_ms);
            st.meta.insert(id, Meta::Task);
            {
                let State { asked, ledger, .. } = &mut *st;
                asked.retain(|i, _| ledger.holds(*i) || ledger.is_waiting(*i));
                if task != NO_TASK {
                    asked.insert(id, task);
                }
            }
            if let Some(h) = hop {
                st.hops.insert(id, h);
            }
            if let Some(held) = blocks {
                st.self_waits.insert(id, held);
            }
            if task == NO_TASK {
            } else if beside {
                st.lease_tasks.insert(id, task);
            } else {
                st.by_task.insert(task, id);
            }
            // Granted in the same hold as the submit: admission reads the ledger
            // and must never see a lease that is neither held nor waiting.
            self.quick_pass(&mut st);
            id
        };
        // From here to `Ok(Lease)` caller code runs (`on_wait`, `alive`); a panic in it must
        // not leave the entry granted or waiting for good (#2926).
        let mut guard = AcquireGuard {
            b: self,
            id,
            task,
            armed: true,
        };
        // What the caller was last told, and when the explanation was last looked at.
        let mut told: Option<(String, Instant)> = None;
        let mut last_check = Instant::now();
        loop {
            // The check and the wait share one hold of the lock, so a release
            // that happens in between cannot be missed (it needs the lock). A pass
            // that another waiter ran moments ago already granted what it could,
            // and grants wake every waiter, so this one only checks its own lease.
            let mut st = lock(&self.st);
            // One pass serves every waiter: run it only if none ran lately.
            let tick =
                Duration::from_millis(self.tick_ms.load(std::sync::atomic::Ordering::Relaxed));
            if !st.pass_running && pass_due_in(st.last_pass, tick) {
                st = self.pass(st);
            }
            if st.ledger.holds(id) {
                st.hops.remove(&id);
                break;
            }
            // Withdrawn from outside (released, or sent back to GitHub, #1025): the wait is over.
            if !st.ledger.is_waiting(id) {
                st.meta.remove(&id);
                st.lease_tasks.remove(&id);
                st.self_waits.remove(&id);
                if st.by_task.get(&task) == Some(&id) {
                    st.by_task.remove(&task);
                }
                {
                    guard.armed = false;
                    return Err(Cancelled);
                }
            }
            if nowait {
                drop(st);
                self.release(id, Some(task));
                {
                    guard.armed = false;
                    return Err(Cancelled);
                }
            }
            let again =
                Duration::from_millis(self.say_every_ms.load(std::sync::atomic::Ordering::Relaxed));
            if told.as_ref().is_none_or(|(_, at)| at.elapsed() >= again) {
                let (floor, free) = self.memory_gate(&mut st);
                let now = crate::daemon::now_ms();
                let gate = self.cpu_gate(&mut st);
                let waits = st.ledger.waits_gated(now, free, floor, gate);
                let text = waits
                    .waits
                    .get(&id)
                    .map(|w| explain(w, now))
                    .unwrap_or_else(|| "Waiting for resources".into());
                let class = waits.waits.get(&id).map(|w| w.class());
                drop(st);
                if told.as_ref().is_none_or(|(t, _)| *t != text) {
                    self.say_class(task, class);
                    on_wait(&text);
                    self.say_class(task, None);
                }
                told = Some((text, Instant::now()));
                continue;
            }
            if last_check.elapsed() > Duration::from_millis(400) {
                drop(st);
                last_check = Instant::now();
                if !alive() {
                    self.release(id, Some(task));
                    {
                        guard.armed = false;
                        return Err(Cancelled);
                    }
                }
                continue;
            }
            let _ = self.cv.wait_timeout(st, Duration::from_millis(100));
        }
        // What was granted: a flexible request holds what it was given, not what it asked for.
        let granted = {
            let st = lock(&self.st);
            let granted = st
                .ledger
                .holder(id)
                .map_or_else(|| needs.amounts.clone(), |h| h.needs.amounts.clone());
            granted
        };
        // The grant is accounting; the kernel locks make it real.
        let (take, caps, beside) = {
            let mut st = lock(&self.st);
            let snap = st.ledger.snapshot();
            let machine = |r: &String| {
                snap.capacity
                    .get(r)
                    .is_some_and(|c| c.kind == Kind::Machine)
            };
            (
                Take {
                    classes: needs
                        .amounts
                        .iter()
                        .filter(|(r, _)| machine(r))
                        .map(|(r, n)| (r.clone(), *n))
                        .collect(),
                    exclusive: needs.exclusive,
                },
                snap.capacity
                    .iter()
                    .filter(|(_, c)| c.kind == Kind::Machine)
                    .map(|(r, c)| (r.clone(), c.units))
                    .collect::<BTreeMap<_, _>>(),
                // The scheduler grants machine work while the machine is held whole only to a
                // landing build that runs beside the holder (#5011).
                !needs.exclusive
                    && needs.amounts.keys().any(&machine)
                    && Self::note_beside(&mut st, &snap.holders, label),
            )
        };
        let began = Instant::now();
        let began_ms = crate::daemon::now_ms();
        let says_after = *self
            .kernel_says_after
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut said = false;
        let mut last_io: Option<String> = None;
        let held = loop {
            let now = crate::daemon::now_ms();
            let taken = match self.locks.take(id, label, now, &take, &caps) {
                // The whole-machine holder keeps `machine.lock`.
                Err(TakeError::Busy) if beside => {
                    self.locks.take_beside(id, label, now, &take, &caps)
                }
                taken => taken,
            };
            match taken {
                Ok(h) => break h,
                Err(TakeError::Busy) => {}
                Err(TakeError::Io(e)) => {
                    // Once per distinct error, not every 25 ms.
                    let m = e.to_string();
                    if last_io.as_deref() != Some(m.as_str()) {
                        tracing::warn!(error = %m, "taking resource locks failed; retrying");
                        last_io = Some(m);
                    }
                }
            }
            if !said && began.elapsed() >= says_after {
                said = true;
                let (resource, text) = self.kernel_wait_text(&take, &caps, last_io.as_deref());
                lock(&self.st).kernel_waits.insert(
                    id,
                    KernelWait {
                        resource,
                        since_ms: began_ms,
                        text: text.clone(),
                    },
                );
                self.say_class(task, Some("outside-pipeline".into()));
                on_wait(&text);
                self.say_class(task, None);
            }
            std::thread::sleep(Duration::from_millis(25));
            if !alive() {
                lock(&self.st).kernel_waits.remove(&id);
                self.release(id, Some(task));
                {
                    guard.armed = false;
                    return Err(Cancelled);
                }
            }
        };
        {
            let mut st = lock(&self.st);
            st.kernel_waits.remove(&id);
            st.self_waits.remove(&id);
        }
        guard.armed = false;
        Ok(Lease {
            b: self.clone(),
            id,
            task: Some(task),
            held: Some(held),
            amounts: granted,
            rank,
            asked_ms,
            label: label.to_string(),
            flex: needs.flex,
            exclusive: needs.exclusive,
        })
    }

    /// A landing build was granted beside whatever holds the whole machine: say so on each such
    /// holder, for its run's own output. Returns whether there was one. Wait reasons name both
    /// already, as holders.
    fn note_beside(st: &mut State, holders: &[mason_scheduler::Holder], build: &str) -> bool {
        let now = crate::daemon::now_ms();
        let mut any = false;
        for h in holders.iter().filter(|h| h.needs.exclusive) {
            any = true;
            let mins = now.saturating_sub(h.since) / 60_000;
            let note = format!(
                "a landing build ({build}) ran beside this whole-machine run once it had held \
                 the machine {mins} min; ask with --quiet when a measurement needs the machine \
                 to itself"
            );
            tracing::info!(lease = h.id, run = %h.label, "{note}");
            st.shared_runs.entry(h.id).or_default().push(note);
        }
        any
    }

    /// Say that request `id` needs a quiet machine: no landing build is run beside it.
    pub fn lease_set_quiet(&self, id: u64) {
        lock(&self.st).ledger.set_quiet(id);
    }

    /// What ran beside lease `id`, once; taken when it releases its lease.
    pub fn take_shared(&self, id: u64) -> Vec<String> {
        lock(&self.st).shared_runs.remove(&id).unwrap_or_default()
    }

    /// What a grant that cannot take its kernel locks is waiting for, and a name for it.
    fn kernel_wait_text(
        &self,
        take: &Take,
        caps: &BTreeMap<String, u32>,
        io_error: Option<&str>,
    ) -> (String, String) {
        let names: Vec<&str> = take.classes.keys().map(String::as_str).collect();
        let resource = if take.exclusive || names.is_empty() {
            "the whole machine".to_string()
        } else {
            names.join(", ")
        };
        let mut labels: Vec<String> = take
            .classes
            .keys()
            .flat_map(|c| self.locks.slots(c, caps.get(c).copied().unwrap_or(0)))
            .flatten()
            .map(|h| h.label)
            .collect();
        labels.sort();
        labels.dedup();
        let mut text = format!(
            "Granted, but waiting for the kernel lock on {resource}, which something outside the queue holds"
        );
        if !labels.is_empty() {
            text.push_str(&format!(" ({})", labels.join(", ")));
        }
        if let Some(e) = io_error {
            text.push_str(&format!("; taking it also failed: {e}"));
        }
        (resource, text)
    }

    /// Waits to tell the owner about: requests that can never fit (always), and waits on a
    /// resource that has granted nothing for `long_after_ms` (0: none of these), including
    /// grants stuck on a kernel lock. One per resource and cause. This only observes.
    pub fn wait_alerts(&self, long_after_ms: u64) -> Vec<WaitAlert> {
        let mut st = lock(&self.st);
        self.refresh_disk(&mut st);
        let (floor, free) = self.memory_gate(&mut st);
        let now = crate::daemon::now_ms();
        let gate = self.cpu_gate(&mut st);
        let mut out: Vec<WaitAlert> = st
            .ledger
            .stalls(now, free, floor, gate, long_after_ms)
            .into_iter()
            .map(|s| {
                let text = match &s.cause {
                    WaitCause::TooBig {
                        resource,
                        need,
                        limit,
                    } => format!(
                        "{} needs {need} of {resource} but its limit is {limit}, so it can never run. \
                         Raise it: mason resources limit {resource} {need}",
                        s.label
                    ),
                    WaitCause::Unknown { resource } => format!(
                        "{} needs `{resource}`, which nothing declares, so it can never run. \
                         Declare it with: mason resources limit {resource} <units>",
                        s.label
                    ),
                    _ => format!(
                        "{} waiting on {}, nothing granted on it for {}: {}",
                        s.waiting,
                        s.resource,
                        since(now, now.saturating_sub(s.idle_ms)),
                        s.text
                    ),
                };
                let text = if s.never && s.waiting > 1 {
                    format!("{text} (and {} more)", s.waiting - 1)
                } else {
                    text
                };
                WaitAlert {
                    resource: s.resource,
                    never: s.never,
                    waiting: s.waiting,
                    idle_ms: s.idle_ms,
                    text,
                }
            })
            .collect();
        if long_after_ms > 0 {
            let mut kernel: BTreeMap<String, WaitAlert> = BTreeMap::new();
            for k in st.kernel_waits.values() {
                let idle_ms = now.saturating_sub(k.since_ms);
                if idle_ms < long_after_ms {
                    continue;
                }
                let e = kernel.entry(k.resource.clone()).or_insert(WaitAlert {
                    resource: format!("kernel-lock:{}", k.resource),
                    never: false,
                    waiting: 0,
                    idle_ms: 0,
                    text: String::new(),
                });
                e.waiting += 1;
                e.idle_ms = e.idle_ms.max(idle_ms);
                if e.text.is_empty() {
                    e.text = k.text.clone();
                }
            }
            for mut e in kernel.into_values() {
                e.text = format!(
                    "{} waiting on {}, for {}: {}",
                    e.waiting,
                    e.resource,
                    since(now, now.saturating_sub(e.idle_ms)),
                    e.text
                );
                out.push(e);
            }
        }
        out
    }

    /// The resources stuck in a self-deadlock now (#1149), each with the alert's text.
    pub fn deadlock_alerts(&self) -> Vec<(String, String)> {
        deadlocks_in(&lock(&self.st))
    }

    /// Test seam: how long a grant waits for kernel locks before it says so.
    pub fn set_kernel_says_after(&self, after: Duration) {
        *self
            .kernel_says_after
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = after;
    }

    #[cfg(test)]
    pub(crate) fn release_for_test(&self, id: u64, task: TaskId) {
        self.release(id, Some(task));
    }

    fn release(&self, id: u64, task: Option<TaskId>) {
        let mut st = lock(&self.st);
        st.ledger.release(id);
        if let Some(Meta::Host { dir, .. }) = st.meta.remove(&id) {
            // A lease that took an adopted host over: its units and its devices go together.
            st.host_devices.remove(&dir);
        }
        st.host_owned.remove(&id);
        st.hops.remove(&id);
        st.lease_tasks.remove(&id);
        st.self_waits.remove(&id);
        if let Some(t) = task {
            if st.by_task.get(&t) == Some(&id) {
                st.by_task.remove(&t);
            }
        }
        self.quick_pass(&mut st);
        drop(st);
        self.cv.notify_all();
    }

    /// What the broker holds for `task` now: every request of it, whichever took its place in
    /// `by_task`.
    pub fn task_standing(&self, task: TaskId) -> TaskStanding {
        let mut st = lock(&self.st);
        let (floor, free) = self.memory_gate(&mut st);
        let now = crate::daemon::now_ms();
        let gate = self.cpu_gate(&mut st);
        let waits = st.ledger.waits_gated(now, free, floor, gate);
        let snap = st.ledger.snapshot();
        let ids: HashSet<u64> = st
            .asked
            .iter()
            .chain(st.lease_tasks.iter())
            .filter(|(_, t)| **t == task)
            .map(|(id, _)| *id)
            .chain(st.by_task.get(&task).copied())
            .collect();
        let line = |label: &str, needs: &Needs| {
            let uses: Vec<String> = needs
                .amounts
                .iter()
                .map(|(k, n)| format!("{k}={n}"))
                .collect();
            format!("{label} ({})", uses.join(" "))
        };
        let mut out = TaskStanding {
            held: snap
                .holders
                .iter()
                .filter(|h| ids.contains(&h.id))
                .map(|h| line(&h.label, &h.needs))
                .collect(),
            ..Default::default()
        };
        for r in snap.waiting.iter().filter(|r| ids.contains(&r.id)) {
            out.waiting.push(line(&r.label, &r.needs));
            if out.queued.as_ref().is_some_and(|q| q.since_ms <= r.since) {
                continue;
            }
            let wait = waits.waits.get(&r.id);
            out.queued = Some(QueuedPlace {
                class: wait.map_or_else(|| "resources".into(), |w| w.class()),
                place: wait.map_or(1, |w| w.position),
                since_ms: r.since,
                why: wait.map_or_else(|| "Waiting for resources".into(), |w| explain(w, now)),
            });
        }
        out
    }

    /// Does this task have a lease, waiting or held?
    pub fn has_lease(&self, task: TaskId) -> bool {
        lock(&self.st).by_task.contains_key(&task)
    }

    /// Does this task hold (granted, not waiting) a lease that uses an
    /// `llm:` resource, i.e. is a model session running for it right now?
    pub fn llm_held_by(&self, task: TaskId) -> bool {
        let st = lock(&self.st);
        let Some(id) = st.by_task.get(&task) else {
            return false;
        };
        st.ledger.holder(*id).is_some_and(|h| {
            h.needs
                .amounts
                .iter()
                .any(|(k, n)| *n > 0 && k.starts_with("llm:"))
        })
    }

    /// Test seams for the shared pass.
    #[cfg(test)]
    fn set_say_every_for_test(&self, d: Duration) {
        self.say_every_ms
            .store(d.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    }

    #[cfg(test)]
    fn set_tick_for_test(&self, d: Duration) {
        self.tick_ms
            .store(d.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    }

    /// Make the last pass look a tick old and wake every waiter.
    #[cfg(test)]
    fn expire_pass_for_test(&self) {
        lock(&self.st).last_pass = None;
        self.cv.notify_all();
    }

    /// The tasks holding an `llm:` lease right now, under one hold of the lock: the
    /// home view used to call `llm_held_by` once per task, each queuing for the lock.
    pub fn llm_holders(&self) -> HashSet<TaskId> {
        let st = lock(&self.st);
        st.by_task
            .iter()
            .filter(|(_, id)| {
                st.ledger.holder(**id).is_some_and(|h| {
                    h.needs
                        .amounts
                        .iter()
                        .any(|(k, n)| *n > 0 && k.starts_with("llm:"))
                })
            })
            .map(|(t, _)| *t)
            .collect()
    }

    /// The tasks with an `llm:` lease, per resource: `(task, since_ms, waiting)`, running
    /// sessions first, then those admitted and queued at the gate, oldest first in each.
    pub fn llm_sessions(&self) -> BTreeMap<String, Vec<(TaskId, u64, bool)>> {
        let st = lock(&self.st);
        let snap = st.ledger.snapshot();
        let task_of: HashMap<u64, TaskId> = st.by_task.iter().map(|(t, id)| (*id, *t)).collect();
        let mut out: BTreeMap<String, Vec<(TaskId, u64, bool)>> = BTreeMap::new();
        let rows = snap
            .holders
            .iter()
            .map(|h| (h.id, &h.needs, h.since, false))
            .chain(snap.waiting.iter().map(|r| (r.id, &r.needs, r.since, true)));
        for (id, needs, since, waiting) in rows {
            let Some(task) = task_of.get(&id) else {
                continue;
            };
            for (k, n) in &needs.amounts {
                if *n > 0 && k.starts_with("llm:") {
                    out.entry(k.clone())
                        .or_default()
                        .push((*task, since, waiting));
                }
            }
        }
        for v in out.values_mut() {
            v.sort_by_key(|(t, since, w)| (*w, *since, t.0));
        }
        out
    }

    /// What this machine is doing, read only, for placement (#832): per resource the units held
    /// and the limit, each waiting request's resource names and age (ms since it asked, on the
    /// `now` given), and the hold in force, if any ("held for heat (99 °C)"). Changes nothing.
    pub fn load_reading(&self, now: u64) -> LoadReading {
        let mut st = lock(&self.st);
        self.cpu_gate(&mut st);
        let snap = st.ledger.snapshot();
        let held = Self::hold_text(&st).or_else(|| {
            settled_hold(
                st.held_seen.as_ref(),
                now,
                u64::from(st.compile_settle_s) * 1000,
            )
        });
        LoadReading {
            used: snap.used,
            limits: snap
                .capacity
                .iter()
                .map(|(k, c)| (k.clone(), c.units))
                .collect(),
            waiting: snap
                .waiting
                .iter()
                .map(|r| {
                    (
                        r.needs.amounts.keys().cloned().collect(),
                        now.saturating_sub(r.since),
                    )
                })
                .collect(),
            held,
            exclusive_waiting: snap
                .waiting
                .iter()
                .find(|r| r.needs.exclusive || r.drains_compile)
                .map(|r| r.label.clone()),
        }
    }

    /// How the local `compile` slots stand for the debt budget (#3301): the slots, those free,
    /// and the task work and debt work waiting for one.
    pub fn debt_queue(&self) -> DebtQueue {
        let snap = lock(&self.st).ledger.snapshot();
        let slots = snap.capacity.get(COMPILE).map_or(0, |c| c.units);
        let used = snap.used.get(COMPILE).copied().unwrap_or(0);
        let mut q = DebtQueue {
            slots,
            free: slots.saturating_sub(used),
            task_waiting: 0,
            owed_waiting: 0,
        };
        for r in snap
            .waiting
            .iter()
            .filter(|r| r.needs.amounts.contains_key(COMPILE))
        {
            if r.rank.is_owed() {
                q.owed_waiting += 1;
            } else {
                q.task_waiting += 1;
            }
        }
        q
    }

    /// Set the share of each shared resource held for debt work while it waits (`None`: no
    /// budget) and plan again when it changed (#3301).
    pub fn set_debt_share(&self, pct: Option<u32>) {
        let mut st = lock(&self.st);
        if st.ledger.debt_share_pct() == pct {
            return;
        }
        st.ledger.set_debt_share_pct(pct);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
    }

    /// The debt share now held, if any (#3301).
    pub fn debt_share(&self) -> Option<u32> {
        lock(&self.st).ledger.debt_share_pct()
    }

    /// Units of a resource held right now.
    pub fn used(&self, name: &str) -> u32 {
        lock(&self.st)
            .ledger
            .snapshot()
            .used
            .get(name)
            .copied()
            .unwrap_or(0)
    }

    pub fn limit(&self, name: &str) -> Option<u32> {
        lock(&self.st).ledger.capacity(name).map(|c| c.units)
    }

    /// [`Self::limit`] of each of `names` under one lock; a name with no limit has no entry.
    pub fn limits<'n>(&self, names: impl IntoIterator<Item = &'n str>) -> BTreeMap<String, u32> {
        let st = lock(&self.st);
        names
            .into_iter()
            .filter_map(|n| Some((n.to_string(), st.ledger.capacity(n)?.units)))
            .collect()
    }

    /// Why a task's step is waiting, from the last published pass (never
    /// takes the broker lock), or `None` if it is not waiting.
    pub fn explain_task(&self, task: TaskId) -> Option<String> {
        self.waits_snapshot().get(&task).cloned()
    }

    /// The tasks whose own `mason run` waits for a slot and has none running (at most one pass
    /// old).
    pub fn run_waits_snapshot(&self) -> Arc<RunWaits> {
        self.waits_runs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    // ---- interactive callers: `mason run --needs` ----

    /// Queue an interactive request. It outranks pipeline work.
    pub fn lease_open(&self, label: &str, uses: &BTreeMap<String, u32>) -> u64 {
        self.lease_open_as(label, uses, None)
    }

    /// Queue the daemon's own request for a release job built on this Mac, in the release work
    /// class: ahead of landing, test and develop work, so a busy queue does not starve it.
    pub fn lease_open_release(&self, label: &str, uses: &BTreeMap<String, u32>) -> u64 {
        let new = Arrival::default();
        let (id, _) = self.open_lease(label, uses, None, None, false, new, |st, now| {
            Rank::new(false, 1, 1, now, st.rank_seq, false).release()
        });
        id
    }

    /// Queue a request from `mason run`. With no `standing` it is a person's
    /// and outranks pipeline work. With one, it was made on behalf of a task
    /// and is ranked as that task's pipeline work: the task's steps remaining
    /// and priority, but *this request's* arrival time and sequence number
    /// (never the task's own enqueue time, so a caller cannot borrow an old
    /// task's place in line) and never the project's priority jump. A standing
    /// can therefore only lower a request from the interactive rank, never
    /// raise it above what omitting the task would give.
    pub fn lease_open_as(
        &self,
        label: &str,
        uses: &BTreeMap<String, u32>,
        standing: Option<Standing>,
    ) -> u64 {
        self.lease_open_expecting(label, uses, standing, None)
    }

    /// [`Broker::lease_open_as`] with how long the command is expected to hold what it takes
    /// (s400), from the times of its earlier runs, so a drain it holds can be passed by short
    /// work. `None`: unknown, as before.
    pub fn lease_open_expecting(
        &self,
        label: &str,
        uses: &BTreeMap<String, u32>,
        standing: Option<Standing>,
        expected_ms: Option<u64>,
    ) -> u64 {
        self.lease_open_from(label, uses, standing, expected_ms, None)
            .id
    }

    /// [`Broker::lease_open_expecting`] with who is really waiting (s552). `origin` is `None` or
    /// `person` for a person at a terminal: ranked first, and `--exclusive` takes the whole
    /// machine. Any other origin (an agent, a hook, no terminal, a task's environment) is
    /// ranked as pipeline work, next after landings (the task's own standing when it has one),
    /// and its `--exclusive` becomes all `compile` units but one unless `[order] exclusive_origins`
    /// names the origin. What was chosen is returned and shown on the request's label.
    pub fn lease_open_from(
        &self,
        label: &str,
        uses: &BTreeMap<String, u32>,
        standing: Option<Standing>,
        expected_ms: Option<u64>,
        origin: Option<&str>,
    ) -> Opened {
        let new = Arrival::default();
        self.lease_open_resumed(label, uses, standing, expected_ms, origin, new)
    }

    /// [`Broker::lease_open_from`] for a request that may be made again after a restart: it
    /// takes its place in line, and its wait, from `arrival.since`. A copy this boot opened
    /// for the same earlier id and process, whose reply was lost, is closed first and named in
    /// [`Opened::replaced`], or it could be granted and hold what this one waits for.
    pub fn lease_open_resumed(
        &self,
        label: &str,
        uses: &BTreeMap<String, u32>,
        standing: Option<Standing>,
        expected_ms: Option<u64>,
        origin: Option<&str>,
        arrival: Arrival,
    ) -> Opened {
        let person = standing.is_none() && origin.is_none_or(|o| o == PERSON);
        let (uses, converted) = match origin {
            Some(o) if o != PERSON => self.bound_exclusive(uses, o),
            _ => (uses.clone(), None),
        };
        let shown = match &converted {
            Some(c) => format!("{label} [{c}]"),
            None => label.to_string(),
        };
        // A task's exclusive is dropped, not turned into a drain of `compile`.
        let drains = converted.is_some() && origin != Some(TASK_ORIGIN);
        let (id, replaced) = self.open_lease(
            &shown,
            &uses,
            None,
            expected_ms,
            drains,
            arrival,
            |st, now| {
                if person {
                    return Rank::new(true, 0, 0, now, st.rank_seq, false);
                }
                let (steps, priority, started) = standing.map_or((0, 0, now), |s| {
                    (s.steps_remaining, s.priority, s.started_at)
                });
                let rank = Rank::new(false, steps, priority, started, st.rank_seq, false);
                let red = standing.is_some_and(|s| s.red_fix);
                // A develop step's ad-hoc run ranks after test steps and landings that want the
                // same units, whatever its task's age (#1955); a red fix's runs go ahead of all.
                if red && origin == Some(TASK_ORIGIN) {
                    rank.red_fix().check()
                } else if red {
                    rank.red_fix()
                } else if standing.is_some() && origin == Some(TASK_ORIGIN) {
                    // Task work after test steps, not a debt payment (#3390).
                    rank.after_tests().check()
                } else {
                    rank
                }
            },
        );
        Opened {
            id,
            rank: if person { "person" } else { "pipeline" },
            converted,
            replaced,
        }
    }

    /// A non-person request for the whole machine, unless the owner allows `origin`, asks for
    /// all `compile` units but one instead (s552, #4973). Returns the uses to queue and what was changed.
    pub fn bound_exclusive(
        &self,
        uses: &BTreeMap<String, u32>,
        origin: &str,
    ) -> (BTreeMap<String, u32>, Option<String>) {
        let st = lock(&self.st);
        if uses.get(EXCLUSIVE).copied().unwrap_or(0) == 0
            || st.base.exclusive_origins.iter().any(|o| o == origin)
        {
            return (uses.clone(), None);
        }
        let mut out = uses.clone();
        if origin == TASK_ORIGIN {
            // A task's step never takes the machine, nor all of `compile`: what it asked
            // for in `--needs`, and at least one `compile` unit.
            out.remove(EXCLUSIVE);
            let n = out.entry(COMPILE.to_string()).or_insert(1);
            *n = (*n).max(1);
            let compile = out[COMPILE];
            return (
                out,
                Some(format!(
                    "exclusive is not available to a task's step; running with compile={compile}"
                )),
            );
        }
        // One unit stays free (#4973), so a landing's build can run beside it: the request was
        // never promised a quiet machine. With one unit there is nothing to keep.
        let all = st.ledger.capacity(COMPILE).map_or(1, |c| c.units.max(1));
        let (units, share) = if all >= 2 {
            (all - 1, format!("all but one of the {all} compile units"))
        } else {
            (all, "the only compile unit".to_string())
        };
        out.remove(EXCLUSIVE);
        out.insert(COMPILE.to_string(), units);
        (
            out,
            Some(format!(
                "exclusive from {origin} is {share}, not the machine"
            )),
        )
    }

    /// Queue a request from another pipeline. It is ranked as pipeline work,
    /// never as a person's: `steps` and `priority` from the caller, this
    /// request's own arrival, and the machine's ordering rule. A person's
    /// request still sorts ahead of it.
    pub fn lease_open_outside(
        &self,
        label: &str,
        uses: &BTreeMap<String, u32>,
        o: &crate::outside::Outside,
    ) -> u64 {
        self.lease_open_outside_resumed(label, uses, o, Arrival::default())
            .0
    }

    /// [`Broker::lease_open_outside`] for a request that may be made again, as
    /// [`Broker::lease_open_resumed`]. Returns its id and the copy it replaced.
    pub fn lease_open_outside_resumed(
        &self,
        label: &str,
        uses: &BTreeMap<String, u32>,
        o: &crate::outside::Outside,
        arrival: Arrival,
    ) -> (u64, Option<u64>) {
        let (uses, converted) = self.bound_exclusive(uses, &o.pipeline);
        let uses = &uses;
        let label = match &converted {
            Some(c) => format!("{label} [{c}]"),
            None => label.to_string(),
        };
        let shown = crate::outside::display_label(&o.pipeline, &label);
        self.open_lease(
            &shown,
            uses,
            Some(o.pipeline.clone()),
            None,
            converted.is_some(),
            arrival,
            |st, now| Rank::new(false, o.steps, o.priority, now, st.rank_seq, false),
        )
    }

    /// Queue the self-update build's `compile` slot (s868). With `promoted` (the owner started
    /// the update, or an automatic one has waited `update_wait_max`) it is ranked ahead of all
    /// task work and the CPU, stall, syspolicyd, thermal and pacing holds do not apply to it,
    /// except the hard heat ceiling. Without, it is the lowest pipeline work (s473).
    pub fn lease_open_update(&self, label: &str, promoted: bool) -> u64 {
        let uses = BTreeMap::from([(COMPILE.to_string(), 1u32)]);
        let id = if promoted {
            self.open_lease(
                label,
                &uses,
                Some("mason".into()),
                None,
                false,
                Arrival::default(),
                |st, now| Rank::new(true, 0, 0, now, st.rank_seq, false),
            )
            .0
        } else {
            let o = crate::outside::Outside {
                pipeline: "mason".into(),
                steps: crate::outside::MAX_PROGRESS,
                priority: 3,
            };
            self.lease_open_outside(label, &uses, &o)
        };
        let mut st = lock(&self.st);
        st.update_leases.insert(id, promoted);
        if promoted {
            st.ledger.set_hold_exempt(id, true);
        }
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn open_lease(
        &self,
        label: &str,
        uses: &BTreeMap<String, u32>,
        pipeline: Option<String>,
        expected_ms: Option<u64>,
        drains_compile: bool,
        arrival: Arrival,
        rank_of: impl FnOnce(&State, u64) -> Rank,
    ) -> (u64, Option<u64>) {
        let mut st = lock(&self.st);
        // Under the same lock as the open, so two copies cannot both survive.
        let replaced = Self::close_copy(&mut st, arrival);
        let now = arrival.since.unwrap_or_else(crate::daemon::now_ms);
        st.rank_seq += 1;
        let rank = rank_of(&st, now);
        let needs = needs_of(uses, None);
        for r in needs.amounts.keys() {
            if !st.ledger.declared(r) {
                // An interactive caller may name a class nobody declared yet;
                // give it one slot rather than make it wait forever.
                let kind = kind_for(&st, r);
                st.ledger.set_capacity(r, 1, kind);
            }
        }
        let id = st.ledger.submit(rank, needs, label, now);
        st.ledger.set_expected(id, expected_ms);
        st.ledger.set_drains_compile(id, drains_compile);
        st.meta.insert(
            id,
            Meta::External {
                pipeline,
                opened: Instant::now(),
                credited: Instant::now(),
                last_poll: Instant::now(),
                granted_at: None,
                locked: false,
                pid: arrival.pid,
                again_of: arrival.again_of,
            },
        );
        self.quick_pass(&mut st);
        drop(st);
        if replaced.is_some() {
            self.cv.notify_all();
        }
        (id, replaced)
    }

    /// Close the request this boot already has for `arrival`'s earlier id and process, unless
    /// its marker lock was seen held. Without a process id nothing says it is the same caller.
    fn close_copy(st: &mut State, arrival: Arrival) -> Option<u64> {
        if arrival.again_of == 0 || arrival.pid == 0 {
            return None;
        }
        let copy = st.meta.iter().find_map(|(id, m)| match m {
            Meta::External {
                again_of,
                pid,
                locked: false,
                ..
            } if (*again_of, *pid) == (arrival.again_of, arrival.pid) => Some(*id),
            _ => None,
        })?;
        st.ledger.release(copy);
        st.meta.remove(&copy);
        st.lease_tasks.remove(&copy);
        st.self_waits.remove(&copy);
        st.update_leases.remove(&copy);
        Some(copy)
    }

    /// Note which task a `mason run` lease was opened for, so that a change of
    /// the task's priority reaches it.
    /// While an agent step of `task` runs, add the time its `mason run` commands wait in
    /// the queue to its deadline (s363). [`Broker::stop_crediting_waits`] ends it.
    pub fn credit_waits_to(&self, task: TaskId, extra: mason_adapter_api::DeadlineExtra) {
        lock(&self.st).wait_credit.insert(task, extra);
    }

    /// The agent step of `task` ended: its `mason run` waits no longer count for it.
    pub fn stop_crediting_waits(&self, task: TaskId) {
        let mut st = lock(&self.st);
        st.wait_credit.remove(&task);
        st.kept_places.remove(&task);
    }

    /// Put waiting request `id` in work class `class` (#3121). `false` when it is not waiting.
    pub fn lease_set_class(&self, id: u64, class: mason_scheduler::Class) -> bool {
        let mut st = lock(&self.st);
        let moved = match st.ledger.rank_of(id) {
            Some(r) if st.ledger.is_waiting(id) => {
                st.ledger.rerank(id, r.with_class(class));
                true
            }
            _ => false,
        };
        if moved {
            st = self.pass(st);
            drop(st);
            self.cv.notify_all();
        }
        moved
    }

    pub fn lease_set_task(&self, id: u64, task: TaskId) {
        let mut st = lock(&self.st);
        if st.meta.contains_key(&id) {
            st.lease_tasks.insert(id, task);
            if Self::take_kept_place(&mut st, id, task) {
                st = self.pass(st);
                drop(st);
                self.cv.notify_all();
            }
        }
    }

    /// Give waiting request `id` the place a lost session of its task left for the same command
    /// and resources, once. Its priority is the new request's.
    fn take_kept_place(st: &mut State, id: u64, task: TaskId) -> bool {
        let snap = st.ledger.snapshot();
        let Some(r) = snap.waiting.iter().find(|r| r.id == id) else {
            return false;
        };
        let Some(kept) = st.kept_places.get_mut(&task) else {
            return false;
        };
        let Some(i) = kept
            .iter()
            .position(|k| k.label == r.label && k.needs == r.needs)
        else {
            return false;
        };
        let k = kept.remove(i);
        st.ledger
            .rerank(id, k.rank.with_priority(r.rank.priority()));
        true
    }

    /// The task a `mason run` lease was opened for.
    pub fn lease_task(&self, id: u64) -> Option<TaskId> {
        lock(&self.st).lease_tasks.get(&id).copied()
    }

    /// The `mason run` requests of `task` that are queued or running, oldest first. A request
    /// whose client has gone is reaped first, as at any pass.
    pub fn task_runs(&self, task: TaskId) -> Vec<TaskRun> {
        let mut st = lock(&self.st);
        if !st.lease_tasks.values().any(|t| *t == task) {
            return vec![];
        }
        st = self.pass(st);
        let out = Self::runs_of(&st, task);
        drop(st);
        self.cv.notify_all();
        out
    }

    fn runs_of(st: &State, task: TaskId) -> Vec<TaskRun> {
        let snap = st.ledger.snapshot();
        let mut ids: Vec<u64> = st
            .lease_tasks
            .iter()
            .filter(|(_, t)| **t == task)
            .map(|(id, _)| *id)
            .collect();
        ids.sort_unstable();
        let own = format!("task {} ", task.0);
        ids.into_iter()
            .filter_map(|id| {
                let Some(Meta::External {
                    pipeline: None,
                    opened,
                    granted_at,
                    ..
                }) = st.meta.get(&id)
                else {
                    return None;
                };
                let waiting = snap.waiting.iter().position(|r| r.id == id);
                let (label, needs) = match waiting {
                    Some(i) => (&snap.waiting[i].label, &snap.waiting[i].needs),
                    None => {
                        let h = snap.holders.iter().find(|h| h.id == id)?;
                        (&h.label, &h.needs)
                    }
                };
                let resource = needs
                    .amounts
                    .keys()
                    .next()
                    .map_or_else(|| EXCLUSIVE.to_string(), Clone::clone);
                // In rank order: every request before it that wants one of the same.
                let position = waiting.map_or(0, |i| {
                    1 + snap.waiting[..i]
                        .iter()
                        .filter(|r| {
                            r.needs
                                .amounts
                                .keys()
                                .any(|k| needs.amounts.contains_key(k))
                        })
                        .count()
                });
                let granted = granted_at.filter(|_| waiting.is_none());
                Some(TaskRun {
                    command: label.strip_prefix(&own).unwrap_or(label).to_string(),
                    resource,
                    held: waiting.is_none(),
                    position,
                    waited_ms: granted
                        .map_or_else(|| opened.elapsed(), |g| g.duration_since(*opened))
                        .as_millis() as u64,
                    held_ms: granted.map_or(0, |g| g.elapsed().as_millis() as u64),
                })
            })
            .collect()
    }

    /// `task`'s agent session was lost and is started again in the same step: close its waiting
    /// `mason run` requests (their clients are gone with it) and keep their places in line for
    /// the same commands asked again before the step ends. Returns what was waiting.
    pub fn keep_places(&self, task: TaskId) -> Vec<TaskRun> {
        let mut st = lock(&self.st);
        let waiting: Vec<TaskRun> = Self::runs_of(&st, task)
            .into_iter()
            .filter(|r| !r.held)
            .collect();
        let snap = st.ledger.snapshot();
        let mut closed = false;
        for r in &snap.waiting {
            let mine = st.lease_tasks.get(&r.id) == Some(&task)
                && matches!(
                    st.meta.get(&r.id),
                    Some(Meta::External { pipeline: None, .. })
                );
            if !mine {
                continue;
            }
            st.ledger.release(r.id);
            st.meta.remove(&r.id);
            st.lease_tasks.remove(&r.id);
            st.kept_places.entry(task).or_default().push(KeptPlace {
                label: r.label.clone(),
                needs: r.needs.clone(),
                rank: r.rank,
            });
            closed = true;
        }
        if closed {
            st = self.pass(st);
        }
        drop(st);
        if closed {
            self.cv.notify_all();
        }
        waiting
    }

    /// Give a task's waiting requests (its step's and those of its `mason run`
    /// commands) a new tracker priority, in place: each keeps its arrival time,
    /// progress and landing status. Returns how many were re-ranked.
    pub fn set_task_priority(&self, task: TaskId, priority: u8) -> usize {
        let mut st = lock(&self.st);
        let mut ids: Vec<u64> = st.by_task.get(&task).copied().into_iter().collect();
        ids.extend(
            st.lease_tasks
                .iter()
                .filter(|(_, t)| **t == task)
                .map(|(id, _)| *id),
        );
        let mut n = 0;
        for id in ids {
            if let Some(rank) = st.ledger.rank_of(id) {
                st.ledger.rerank(id, rank.with_priority(priority));
                n += 1;
            }
        }
        if n > 0 {
            st = self.pass(st);
            drop(st);
            self.cv.notify_all();
        }
        n
    }

    /// Note which process asked for lease `id`.
    pub fn lease_set_pid(&self, id: u64, pid: u32) {
        if let Some(Meta::External { pid: p, .. }) = lock(&self.st).meta.get_mut(&id) {
            *p = pid;
        }
    }

    /// The processes of requests that are still waiting for their turn. A tree
    /// with one of these in it is waiting, not stuck.
    pub fn waiting_pids(&self) -> std::collections::HashSet<u32> {
        let st = lock(&self.st);
        st.meta
            .iter()
            .filter_map(|(id, m)| match m {
                Meta::External { pid, .. } if *pid > 0 && !st.ledger.holds(*id) => Some(*pid),
                _ => None,
            })
            .collect()
    }

    /// Move a waiting pipeline lease ahead of ordinary task work, behind landings and persons
    /// (both keep their rank). Used by the coverage maps after a bounded wait, so a stale map is
    /// not starved forever by the task work it slows down. Maintenance work cannot take the
    /// holding rank: it takes the guaranteed one, and asks for one unit of each pool only.
    /// `false` when the lease is not waiting any more.
    pub fn lease_promote(&self, id: u64) -> bool {
        let mut st = lock(&self.st);
        let moved = match st.ledger.rank_of(id) {
            Some(r) if st.ledger.is_waiting(id) => {
                if r.is_maintenance() {
                    let snap = st.ledger.snapshot();
                    if let Some(w) = snap.waiting.iter().find(|w| w.id == id) {
                        let mut needs = w.needs.clone();
                        needs.amounts.values_mut().for_each(|n| *n = (*n).min(1));
                        st.ledger.retarget(id, needs);
                    }
                    st.ledger.rerank(id, r.guaranteed());
                } else {
                    st.ledger.rerank(id, r.holding());
                }
                true
            }
            _ => false,
        };
        if moved {
            st = self.pass(st);
        }
        drop(st);
        if moved {
            self.cv.notify_all();
        }
        moved
    }

    /// Where an interactive request stands. Polling is its heartbeat.
    pub fn lease_poll(&self, id: u64) -> LeaseState {
        let mut st = lock(&self.st);
        if let Some(Meta::External { last_poll, .. }) = st.meta.get_mut(&id) {
            *last_poll = Instant::now();
        }
        st = self.pass(st);
        if st.ledger.holds(id) {
            let snap = st.ledger.snapshot();
            let h = snap.holders.iter().find(|h| h.id == id).expect("holds");
            let machine = |r: &String| {
                snap.capacity
                    .get(r)
                    .is_some_and(|c| c.kind == Kind::Machine)
            };
            return LeaseState::Granted {
                classes: h
                    .needs
                    .amounts
                    .iter()
                    .filter(|(r, _)| machine(r))
                    .map(|(r, n)| (r.clone(), *n))
                    .collect(),
                exclusive: h.needs.exclusive,
                capacity: snap
                    .capacity
                    .iter()
                    .filter(|(_, c)| c.kind == Kind::Machine)
                    .map(|(r, c)| (r.clone(), c.units))
                    .collect(),
                locks_dir: self.locks.dir().to_path_buf(),
            };
        }
        if !st.ledger.is_waiting(id) {
            return LeaseState::Gone;
        }
        let (floor, free) = self.memory_gate(&mut st);
        let now = crate::daemon::now_ms();
        let gate = self.cpu_gate(&mut st);
        let waits = st.ledger.waits_gated(now, free, floor, gate);
        let outside = matches!(
            st.meta.get(&id),
            Some(Meta::External {
                pipeline: Some(_),
                ..
            })
        );
        let update = st.update_leases.get(&id).copied();
        let ceiling_why = st.ceiling_why.clone();
        let snap = st.ledger.snapshot();
        LeaseState::Waiting {
            explain: waits
                .waits
                .get(&id)
                .map(|w| {
                    let first = snap
                        .waiting
                        .iter()
                        .find(|r| r.id == id)
                        .and_then(|r| r.needs.amounts.keys().next());
                    match (outside, first) {
                        _ if update == Some(true) => match &ceiling_why {
                            Some(t) => t.clone(),
                            None => OWNER_UPDATE_NOTE.to_string(),
                        },
                        (true, Some(r)) => crate::outside::outside_explain(r, w.position - 1),
                        _ => explain(w, now),
                    }
                })
                .unwrap_or_else(|| "Waiting".into()),
        }
    }

    /// Give back `give` units of what lease `id` holds, and grant the next in line at once
    /// (#820). Left with nothing, the lease is released whole.
    pub fn shrink(&self, id: u64, give: &BTreeMap<String, u32>) -> bool {
        let mut st = lock(&self.st);
        let had = st.ledger.shrink(id, give);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
        had
    }

    /// Number this daemon boot's lease ids: call once, before any lease is opened.
    pub fn set_epoch(&self, epoch: u64) {
        let mut st = lock(&self.st);
        st.ledger.set_epoch(epoch);
        st.booted_ms = crate::daemon::now_ms();
    }

    /// Whether `id` was handed out by an earlier boot.
    pub fn earlier_boot(&self, id: u64) -> bool {
        Self::earlier(&lock(&self.st), id)
    }

    fn earlier(st: &State, id: u64) -> bool {
        let epoch = Ledger::epoch_of(id);
        epoch != 0 && epoch < st.ledger.epoch()
    }

    /// The arrival time a request made again after a restart may keep. `old` must be an id of
    /// an earlier boot, and `since_ms` no later than this boot began (so never in the future,
    /// nor ahead of anything that arrived since) and at most [`RESUME_MAX_AGE_MS`] before it.
    /// `None`: it queues as a new request.
    pub fn resume_since(&self, old: u64, since_ms: u64) -> Option<u64> {
        let st = lock(&self.st);
        let earlier = Self::earlier(&st, old);
        let oldest = st.booted_ms.saturating_sub(RESUME_MAX_AGE_MS);
        (earlier && (oldest..=st.booted_ms).contains(&since_ms)).then_some(since_ms)
    }

    /// Remove the free lease markers of other boots from the locks directory.
    pub fn sweep_lease_markers(&self, epoch: u64) -> usize {
        self.locks.sweep_other_epochs(epoch)
    }

    /// The boot epoch of the ids this broker hands out.
    pub fn epoch(&self) -> u64 {
        lock(&self.st).ledger.epoch()
    }

    /// Would [`Broker::lease_close_external`] accept this id? Changes nothing.
    pub fn external_check_id(&self, id: u64) -> Result<(), bool> {
        Self::external_check(&lock(&self.st), id)
    }

    fn external_check(st: &State, id: u64) -> Result<(), bool> {
        if Ledger::epoch_of(id) != st.ledger.epoch() {
            return Err(true);
        }
        match st.meta.get(&id) {
            Some(Meta::External { .. }) => Ok(()),
            // Gone already (a retry of a release): nothing to close, nothing wrong.
            None if !st.ledger.holds(id) && !st.ledger.is_waiting(id) => Ok(()),
            _ => Err(false),
        }
    }

    /// Close a lease only if it is an external one (a `mason run`'s) of this boot: what an
    /// HTTP release may do. A pipeline step's own lease, an adopted host or another boot's id
    /// is left alone. `Err(true)`: an id of another epoch; `Err(false)`: not external.
    pub fn lease_close_external(&self, id: u64) -> Result<bool, bool> {
        let mut st = lock(&self.st);
        Self::external_check(&st, id)?;
        let had = st.ledger.release(id);
        st.meta.remove(&id);
        st.lease_tasks.remove(&id);
        st.self_waits.remove(&id);
        st.update_leases.remove(&id);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
        Ok(had)
    }

    pub fn lease_close(&self, id: u64) -> bool {
        let mut st = lock(&self.st);
        let had = st.ledger.release(id);
        st.meta.remove(&id);
        st.lease_tasks.remove(&id);
        st.self_waits.remove(&id);
        st.update_leases.remove(&id);
        st = self.pass(st);
        drop(st);
        self.cv.notify_all();
        had
    }

    /// The agent step of `task` has ended (it submitted, or its process exited): close what its
    /// `mason run` commands asked for (s688). A waiting request is closed at once, so the next
    /// waiter moves up. A granted one is only reported (`held`): its command is still running,
    /// and the caller stops it and then calls [`Broker::lease_close`]. Only leases linked to
    /// `task` are looked at, so a person's `mason run` (no task) and another pipeline's request
    /// are never touched, and neither is another task's.
    pub fn close_task_leases(&self, task: TaskId) -> Vec<TaskLease> {
        let mut st = lock(&self.st);
        let ids: Vec<u64> = st
            .lease_tasks
            .iter()
            .filter(|(_, t)| **t == task)
            .map(|(id, _)| *id)
            .collect();
        let snap = st.ledger.snapshot();
        let mut out = vec![];
        for id in ids {
            let Some(Meta::External {
                pipeline: None,
                opened,
                granted_at,
                pid,
                ..
            }) = st.meta.get(&id)
            else {
                continue;
            };
            let held = st.ledger.holds(id);
            let label = snap
                .waiting
                .iter()
                .map(|r| (r.id, &r.label))
                .chain(snap.holders.iter().map(|h| (h.id, &h.label)))
                .find(|(i, _)| *i == id)
                .map(|(_, l)| l.clone())
                .unwrap_or_default();
            let since = if held {
                granted_at.unwrap_or(*opened)
            } else {
                *opened
            };
            out.push(TaskLease {
                id,
                label,
                pid: *pid,
                held,
                ms: since.elapsed().as_millis() as u64,
            });
        }
        let mut closed = false;
        for l in out.iter().filter(|l| !l.held) {
            st.ledger.release(l.id);
            st.meta.remove(&l.id);
            st.lease_tasks.remove(&l.id);
            closed = true;
        }
        if closed {
            st = self.pass(st);
        }
        drop(st);
        if closed {
            self.cv.notify_all();
        }
        out
    }

    /// Task `mason run` leases that have held `compile` or `test-suite` units for longer than
    /// `[order] task_run_hold_max_s` while a test step, a check or a landing has waited for
    /// those units for [`TASK_RUN_WAITER_MIN_MS`] (#1955). `now_ms` is the caller's clock.
    /// A person's run (no task) is looked at only when `[order] person_run_hold_max_s` is set,
    /// with that bound, and only when its client gave a pid to stop. Another pipeline's request
    /// and the self-update build never are. Each is marked stopped, with the text its client
    /// prints.
    pub fn overlong_task_runs(&self, now_ms: u64) -> Vec<RunStop> {
        let mut st = lock(&self.st);
        let task_max_ms = st.base.task_run_hold_max_s.saturating_mul(1000);
        let person_max_ms = st.base.person_run_hold_max_s.saturating_mul(1000);
        if task_max_ms == 0 && person_max_ms == 0 {
            return vec![];
        }
        let snap = st.ledger.snapshot();
        let is_run = |id: u64| is_person(&st, id);
        let pid_of = |id: u64| match st.meta.get(&id) {
            Some(Meta::External { pid, .. }) => *pid,
            _ => 0,
        };
        let (task_runs, person_runs): (Vec<RunView>, Vec<RunView>) = snap
            .holders
            .iter()
            .filter(|h| {
                is_run(h.id)
                    && !st.update_leases.contains_key(&h.id)
                    && !st.stopped_runs.contains_key(&h.id)
                    && (st.lease_tasks.contains_key(&h.id) || pid_of(h.id) > 0)
            })
            .map(|h| RunView {
                id: h.id,
                label: h.label.clone(),
                since: h.since,
                units: stoppable_units(&h.needs).into_keys().collect(),
            })
            .partition(|r| st.lease_tasks.contains_key(&r.id));
        let waiters: Vec<WaiterView> = snap
            .waiting
            .iter()
            .filter(|w| !is_run(w.id) && !st.update_leases.contains_key(&w.id))
            .map(|w| WaiterView {
                label: w.label.clone(),
                since: w.since,
                resources: w.needs.amounts.keys().cloned().collect(),
            })
            .collect();
        let mut out = vec![];
        for (runs, max_ms) in [(task_runs, task_max_ms), (person_runs, person_max_ms)] {
            for (id, waiting) in
                overlong_runs(&runs, &waiters, now_ms, max_ms, TASK_RUN_WAITER_MIN_MS)
            {
                let Some(r) = runs.iter().find(|r| r.id == id) else {
                    continue;
                };
                let task = st.lease_tasks.get(&id).copied();
                let pid = match st.meta.get(&id) {
                    Some(Meta::External { pid, .. }) => *pid,
                    _ => 0,
                };
                let mins = now_ms.saturating_sub(r.since) / 60_000;
                let message = if task.is_some() {
                    format!(
                        "stopped after {mins} min: test steps were waiting for this machine. \
                         Run a smaller sample, or put the long run in a check."
                    )
                } else {
                    format!(
                        "stopped after {mins} min: other work was waiting for this machine and \
                         this run passed [order] person_run_hold_max_s."
                    )
                };
                st.stopped_runs.insert(id, message.clone());
                out.push(RunStop {
                    id,
                    task,
                    label: r.label.clone(),
                    pid,
                    held_min: mins,
                    waiting,
                    message,
                });
            }
        }
        out
    }

    /// Requests that are not a task's and hold `compile` or `test-suite` units now, longest
    /// held first, for the `overloaded:slots` finding. `now_ms` is the caller's clock.
    pub fn non_task_holds(&self, now_ms: u64) -> Vec<NonTaskHold> {
        let st = lock(&self.st);
        let mut out: Vec<NonTaskHold> = st
            .ledger
            .snapshot()
            .holders
            .iter()
            .filter(|h| !st.lease_tasks.contains_key(&h.id))
            .filter_map(|h| {
                let Some(Meta::External { pid, .. }) = st.meta.get(&h.id) else {
                    return None;
                };
                let units = stoppable_units(&h.needs);
                (!units.is_empty()).then(|| NonTaskHold {
                    label: h.label.clone(),
                    pid: *pid,
                    units,
                    held_ms: now_ms.saturating_sub(h.since),
                })
            })
            .collect();
        out.sort_by(|a, b| b.held_ms.cmp(&a.held_ms).then(a.label.cmp(&b.label)));
        out
    }

    /// Every holder, longest held first, and every waiting request in the scheduler's order.
    /// `now_ms` is the caller's clock.
    pub fn slot_view(&self, now_ms: u64) -> (Vec<SlotHolding>, Vec<SlotWaiting>) {
        let st = lock(&self.st);
        let snap = st.ledger.snapshot_at(now_ms);
        let stepping: HashMap<u64, TaskId> = st.by_task.iter().map(|(t, id)| (*id, *t)).collect();
        let task_of = |id: u64| {
            st.lease_tasks
                .get(&id)
                .or_else(|| st.asked.get(&id))
                .or_else(|| stepping.get(&id))
                .map(|t| t.0)
        };
        let mut holders: Vec<SlotHolding> = snap
            .holders
            .iter()
            .map(|h| {
                let (pid, daemon_held) = match st.meta.get(&h.id) {
                    Some(Meta::External { pid, .. }) => (*pid, false),
                    Some(Meta::Task | Meta::Host { .. } | Meta::Remote { .. }) => (0, true),
                    _ => (0, false),
                };
                let task = task_of(h.id);
                let run = matches!(
                    st.meta.get(&h.id),
                    Some(Meta::External { pipeline: None, .. })
                );
                SlotHolding {
                    id: h.id,
                    label: h.label.clone(),
                    task,
                    pid,
                    units: h.needs.amounts.clone(),
                    held_ms: now_ms.saturating_sub(h.since),
                    expected_ms: h.expected_ms,
                    interactive: h.interactive || (run && task.is_none()),
                    origin: st.origins.get(&h.id).cloned(),
                    daemon_held,
                }
            })
            .collect();
        holders.sort_by(|a, b| b.held_ms.cmp(&a.held_ms).then(a.label.cmp(&b.label)));
        let waiting = snap
            .waiting
            .iter()
            .map(|w| SlotWaiting {
                label: w.label.clone(),
                task: task_of(w.id),
                units: w.needs.amounts.clone(),
                waited_ms: now_ms.saturating_sub(w.since),
            })
            .collect();
        (holders, waiting)
    }

    /// What a stopped run's client says, once; taken when it releases its lease.
    pub fn take_stopped(&self, id: u64) -> Option<String> {
        lock(&self.st).stopped_runs.remove(&id)
    }

    /// Task runs holding units, for `mason hosts` and `mason task show`: lease, task, label and
    /// how long it has held them, and who waits on `compile` or `test-suite` meanwhile.
    pub fn held_task_runs(&self, now_ms: u64) -> Vec<HeldRun> {
        let st = lock(&self.st);
        let snap = st.ledger.snapshot();
        let is_run = |id: u64| {
            matches!(
                st.meta.get(&id),
                Some(Meta::External { pipeline: None, .. })
            )
        };
        snap.holders
            .iter()
            .filter(|h| is_run(h.id))
            .filter_map(|h| {
                let task = st.lease_tasks.get(&h.id).copied()?;
                let units = stoppable_units(&h.needs);
                if units.is_empty() {
                    return None;
                }
                let waiting: Vec<String> = snap
                    .waiting
                    .iter()
                    .filter(|w| {
                        !is_run(w.id) && w.needs.amounts.keys().any(|r| units.contains_key(r))
                    })
                    .map(|w| w.label.clone())
                    .collect();
                Some(HeldRun {
                    task,
                    label: h.label.clone(),
                    units,
                    held_ms: now_ms.saturating_sub(h.since),
                    waiting,
                })
            })
            .collect()
    }

    /// Does lease `id` still hold what it was granted?
    pub fn lease_holds(&self, id: u64) -> bool {
        lock(&self.st).ledger.holds(id)
    }

    /// The runner units (`gha`, `gha-macos`) lease `id` holds now.
    pub fn lease_units(&self, id: u64) -> BTreeMap<String, u32> {
        lock(&self.st)
            .ledger
            .holder(id)
            .map(|h| {
                h.needs
                    .amounts
                    .iter()
                    .filter(|(k, n)| **n > 0 && mason_scheduler::is_gha_pool(k))
                    .map(|(k, n)| (k.clone(), *n))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The node units (`node:<nid>`) lease `id` holds now (#2523).
    pub fn lease_node_units(&self, id: u64) -> BTreeMap<String, u32> {
        lock(&self.st)
            .ledger
            .holder(id)
            .map(|h| {
                h.needs
                    .amounts
                    .iter()
                    .filter(|(k, n)| **n > 0 && crate::nodes::nid_of_resource(k).is_some())
                    .map(|(k, n)| (k.clone(), *n))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether lease `id` holds a slot of this machine now.
    pub fn lease_holds_local_slot(&self, id: u64) -> bool {
        lock(&self.st).ledger.holder(id).is_some_and(|h| {
            h.needs.exclusive
                || h.needs
                    .amounts
                    .iter()
                    .any(|(k, n)| *n > 0 && is_local_slot(k))
        })
    }

    /// Every lease holding units of `resource` (a node's), oldest first: lease, task, label,
    /// units and when it was granted (#2523).
    pub fn resource_holders(&self, resource: &str) -> Vec<ResourceHolder> {
        let st = lock(&self.st);
        // A task's own lease is kept by task, any other in `lease_tasks`.
        let own: HashMap<u64, TaskId> = st.by_task.iter().map(|(t, id)| (*id, *t)).collect();
        let mut v: Vec<ResourceHolder> = st
            .ledger
            .snapshot()
            .holders
            .iter()
            .filter_map(|h| {
                let units = h.needs.amounts.get(resource).copied().filter(|n| *n > 0)?;
                Some(ResourceHolder {
                    id: h.id,
                    task: st
                        .lease_tasks
                        .get(&h.id)
                        .or_else(|| own.get(&h.id))
                        .copied(),
                    label: h.label.clone(),
                    units,
                    since_ms: h.since,
                })
            })
            .collect();
        v.sort_by_key(|h| (h.since_ms, h.id));
        v
    }

    /// Everything holding `compile` now, for the idle check: the lease, the task it
    /// is for, whether it is a person's command, and the process that took the slot.
    pub fn compile_holders(&self) -> Vec<CompileHolderInfo> {
        // Copied under the lock; the lock files are probed after it is released.
        let (snap, task_of, interactive, cap) = {
            let st = lock(&self.st);
            let snap = st.ledger.snapshot();
            let task_of: HashMap<u64, u64> = st.by_task.iter().map(|(t, id)| (*id, t.0)).collect();
            let interactive: std::collections::HashSet<u64> = snap
                .holders
                .iter()
                .filter(|h| is_person(&st, h.id))
                .map(|h| h.id)
                .collect();
            let cap = snap.capacity.get(COMPILE).map_or(0, |c| c.units);
            (snap, task_of, interactive, cap)
        };
        #[cfg(test)]
        {
            let hook = self
                .probe_hook
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(h) = hook {
                h();
            }
        }
        let pid_of: HashMap<u64, u32> = self
            .locks
            .slots(COMPILE, cap)
            .into_iter()
            .flatten()
            .filter(|h| h.lease > 0)
            .map(|h| (h.lease, h.pid))
            .collect();
        snap.holders
            .iter()
            .filter(|h| h.needs.exclusive || h.needs.amounts.contains_key(COMPILE))
            .map(|h| CompileHolderInfo {
                lease: h.id,
                label: h.label.clone(),
                task: task_of.get(&h.id).copied(),
                interactive: interactive.contains(&h.id),
                pid: pid_of.get(&h.id).copied().unwrap_or(0),
            })
            .collect()
    }

    /// The pipeline tasks holding something now: how many, and how long the oldest has held
    /// it, in ms. The self-update's window (s473) looks at this; a person's `mason run`
    /// and another pipeline's work do not count.
    pub fn task_work(&self, now_ms: u64) -> (usize, u64) {
        let st = lock(&self.st);
        let snap = st.ledger.snapshot();
        let mut n = 0;
        let mut oldest = 0;
        for h in snap.holders.iter() {
            if matches!(st.meta.get(&h.id), Some(Meta::Task)) {
                n += 1;
                oldest = oldest.max(now_ms.saturating_sub(h.since));
            }
        }
        (n, oldest)
    }

    /// An exclusive request holds the machine now.
    pub fn exclusive_running(&self) -> bool {
        let st = lock(&self.st);
        let snap = st.ledger.snapshot();
        let r = snap.holders.iter().any(|h| h.needs.exclusive);
        r
    }

    /// The `compile` count in force now.
    pub fn compile_capacity(&self) -> Option<u64> {
        let st = lock(&self.st);
        st.ledger
            .snapshot()
            .capacity
            .get(COMPILE)
            .map(|c| u64::from(c.units))
    }

    /// The idle check's latest reading, by lease.
    pub fn set_idle(&self, idle: HashMap<u64, u64>) {
        lock(&self.st).idle = idle;
    }

    pub fn compile_idle_kill_s(&self) -> u32 {
        lock(&self.st).compile_idle_kill_s
    }

    /// Something done about the queue, for the home page: the last five of the
    /// last day are kept.
    pub fn note(&self, now: u64, text: String) {
        let mut st = lock(&self.st);
        st.notes.push((now, text));
        st.notes
            .retain(|(at, _)| now.saturating_sub(*at) < 24 * 3600 * 1000);
        let n = st.notes.len();
        if n > 5 {
            st.notes.drain(..n - 5);
        }
    }

    /// The `compile` resource for the monitor's home page: who holds it, who
    /// waits and why (in line order), the limit, and the gates on it.
    pub fn compilation(&self) -> mason_protocol::Compilation {
        use mason_protocol::{Compilation, CompileHolder, CompileWaiter};
        let mut st = lock(&self.st);
        st = self.pass(st);
        let (floor, free) = self.memory_gate(&mut st);
        let now = crate::daemon::now_ms();
        let gate = self.cpu_gate(&mut st);
        let waits = st.ledger.waits_gated(now, free, floor, gate);
        let snap = st.ledger.snapshot_at(now);
        let task_of: HashMap<u64, u64> = st.by_task.iter().map(|(t, id)| (*id, t.0)).collect();
        let compiles = |n: &Needs| n.exclusive || n.amounts.contains_key(COMPILE);
        let limit = snap.capacity.get(COMPILE).map_or(0, |c| c.units);
        let running = snap
            .holders
            .iter()
            .filter(|h| compiles(&h.needs))
            .map(|h| CompileHolder {
                label: mason_scheduler::label_parts(&h.label).0,
                command: mason_scheduler::label_parts(&h.label).1,
                task: task_of.get(&h.id).copied().unwrap_or(0),
                since_ms: h.since,
                interactive: is_person(&st, h.id),
                idle_ms: st.idle.get(&h.id).copied().unwrap_or(0),
                project: String::new(),
                title: String::new(),
            })
            .collect();
        let pending = snap
            .waiting
            .iter()
            .filter(|r| compiles(&r.needs))
            .enumerate()
            .map(|(i, r)| {
                let (cause, reason) = match waits.waits.get(&r.id) {
                    Some(w) => compile_reason(w, now, limit),
                    None => ("", "starting".to_string()),
                };
                CompileWaiter {
                    label: mason_scheduler::label_parts(&r.label).0,
                    command: mason_scheduler::label_parts(&r.label).1,
                    task: task_of.get(&r.id).copied().unwrap_or(0),
                    since_ms: r.since,
                    position: i as u32 + 1,
                    reason,
                    cause: cause.into(),
                    interactive: r.rank.interactive(),
                    steps_remaining: if r.rank.interactive() {
                        0
                    } else {
                        r.rank.steps()
                    },
                    landing: r.rank.is_landing(),
                }
            })
            .collect();
        let leases = Self::wait_view_of(&mut st, &waits.waits, now).leases;
        let settle = st.compile_settle_s;
        let mut rules = format!(
            "At most {limit} at once. The first compile always starts; another starts only \
             while CPU use is below {}%",
            st.cpu_max
        );
        if settle > 0 {
            rules.push_str(&format!(", {settle} s after the last one started"));
        }
        if st.stall.is_some() && st.stall_ms > 0 {
            rules.push_str(", and not while the build disk is slow");
        }
        if st.policy.is_some() && st.policy_max > 0 {
            rules.push_str(&format!(
                ", and not while macOS's syspolicyd uses {}% CPU or more checking new programs",
                st.policy_max
            ));
        }
        if st.thermal.is_some() && st.thermal_min > 0 {
            rules.push_str(&format!(
                ", and no further compile or test while macOS holds the CPU below {}% of its speed",
                st.thermal_min
            ));
            if st.thermal_max > 0 {
                rules.push_str(&format!(
                    ", the CPU die reads {} °C or more, or the SMC has power-limited the package for 30 s",
                    st.thermal_max
                ));
            }
        }
        if st.compile_idle_kill_s > 0 {
            rules.push_str(&format!(
                ". A task's command that uses no CPU for {} while holding a slot is stopped",
                since(st.compile_idle_kill_s as u64 * 1000, 0)
            ));
        }
        rules.push_str(
            ". A landing starts whatever the CPU reads. Line order: a person's command \
             first, then a landing, then the most urgent task, then the task that started \
             first, then the lowest task number.",
        );
        Compilation {
            limit,
            used: snap.used.get(COMPILE).copied().unwrap_or(0),
            running,
            pending,
            cpu_busy_pct: st.cpu_busy.map_or(-1, |b| b as i32),
            cpu_max_pct: st.cpu_max,
            settle_s: settle,
            rules,
            cpu_source: st.cpu.source().to_string(),
            syspolicyd_pct: st.policy_read.map_or(-1, |(b, _)| b as i32),
            syspolicyd_max_pct: st.policy_read.map_or(0, |(_, m)| m),
            notes: st
                .notes
                .iter()
                .rev()
                .map(|(at, t)| format!("{} ago: {t}", since(now, *at)))
                .collect(),
            leases,
        }
    }

    /// Who holds a node's units and what waits for them, in line order, with each one's kind
    /// (`landing`, `check`, `test step`, `debt`): the node pool's order is the rank's, as the
    /// GitHub pool's is.
    fn node_pool_view(snap: &mason_scheduler::Snapshot, name: &str, now: u64) -> serde_json::Value {
        let uses = |n: &Needs| n.amounts.get(name).is_some_and(|u| *u > 0);
        serde_json::json!({
            "holders": snap.holders.iter().filter(|h| uses(&h.needs)).map(|h| {
                serde_json::json!({
                    "label": mason_scheduler::label_parts(&h.label).0,
                    "kind": gha_kind(&h.label),
                    "class": h.class.name(),
                    "held_ms": now.saturating_sub(h.since),
                })
            }).collect::<Vec<_>>(),
            "waiting": snap.waiting.iter().filter(|r| uses(&r.needs)).enumerate().map(|(i, r)| {
                serde_json::json!({
                    "position": i + 1,
                    "label": mason_scheduler::label_parts(&r.label).0,
                    "kind": if r.rank.is_landing() { "landing" } else { gha_kind(&r.label) },
                    "class": r.rank.class().name(),
                    "waited_ms": now.saturating_sub(r.since),
                })
            }).collect::<Vec<_>>(),
        })
    }

    /// Everything, for `mason resources` and the monitors.
    pub fn snapshot(&self) -> serde_json::Value {
        use serde_json::json;
        let mut st = lock(&self.st);
        st = self.pass(st);
        // `ps` runs with the lock released: collect the pids under it, ask after.
        let (mut abandoned, pids) = abandoned_collect(&st, &st.ledger.snapshot());
        drop(st);
        abandoned_resolve(&mut abandoned, pids);
        let mut st = lock(&self.st);
        let (floor, free) = self.memory_gate(&mut st);
        let now = crate::daemon::now_ms();
        let gate = self.cpu_gate(&mut st);
        let waits = st.ledger.waits_gated(now, free, floor, gate);
        let snap = st.ledger.snapshot_at(now);
        // `asked` first: the monitor names the task of every waiting request.
        let task_of: HashMap<u64, u64> = st
            .asked
            .iter()
            .map(|(id, t)| (*id, t.0))
            .chain(st.by_task.iter().map(|(t, id)| (*id, t.0)))
            .chain(st.lease_tasks.iter().map(|(id, t)| (*id, t.0)))
            .collect();
        let kind = |k: Kind| match k {
            Kind::Llm => "llm",
            Kind::Machine => "machine",
            Kind::Pool => "pool",
        };
        let resources: Vec<_> = snap
            .capacity
            .iter()
            .map(|(name, c)| {
                let slots = if c.kind == Kind::Machine {
                    let idle = crate::nodewait::idle_tasks();
                    self.locks
                        .slots(name, c.units)
                        .into_iter()
                        .map(|s| match s {
                            Some(h) => json!({
                                "held_by": crate::nodewait::annotate_holder(&h.label, &idle),
                                "since_ms": h.since_ms
                            }),
                            None => json!(null),
                        })
                        .collect::<Vec<_>>()
                } else {
                    vec![]
                };
                let node = name
                    .starts_with("node:")
                    .then(|| Self::node_pool_view(&snap, name, now));
                json!({
                    "name": name,
                    "kind": kind(c.kind),
                    "limit": c.units,
                    "used": snap.used.get(name).copied().unwrap_or(0),
                    "slots": slots,
                    "node": node,
                })
            })
            .collect();
        let holders: Vec<_> = snap
            .holders
            .iter()
            .map(|h| {
                let (label, command) = mason_scheduler::label_parts(&h.label);
                // What other requests of the holder's task wait for (#4145).
                let waiting_for: BTreeSet<&String> = task_of
                    .get(&h.id)
                    .into_iter()
                    .flat_map(|task| {
                        snap.waiting
                            .iter()
                            .filter(|r| task_of.get(&r.id) == Some(task))
                            .flat_map(|r| r.needs.amounts.keys())
                    })
                    .collect();
                json!({
                    "label": label,
                    "command": command,
                    "pipeline": pipeline_of(&st, h.id),
                    "waiting_for": waiting_for,
                    "class": h.class.name(),
                    "since_ms": h.since,
                    "uses": h.needs.amounts,
                    "exclusive": h.needs.exclusive,
                })
            })
            .collect();
        let waiting: Vec<_> = snap
            .waiting
            .iter()
            .map(|r| {
                let pipeline = pipeline_of(&st, r.id);
                let explain = match (&pipeline, waits.waits.get(&r.id)) {
                    (Some(_), Some(w)) => Some(match r.needs.amounts.keys().next() {
                        Some(res) => crate::outside::outside_explain(res, w.position - 1),
                        None => explain(w, now),
                    }),
                    (_, w) => w.map(|w| explain(w, now)),
                };
                let (label, command) = mason_scheduler::label_parts(&r.label);
                let explain = own_slot_wait(&st, &snap, r, task_of.get(&r.id)).or(explain);
                json!({
                    "label": label,
                    "command": command,
                    "pipeline": pipeline,
                    "since_ms": r.since,
                    "interactive": r.rank.interactive(),
                    "class": r.rank.class().name(),
                    "steps_remaining": r.rank.steps(),
                    "task": task_of.get(&r.id),
                    "priority": (!r.rank.interactive()).then(|| r.rank.priority()),
                    "uses": r.needs.amounts,
                    "exclusive": r.needs.exclusive,
                    "explain": explain,
                    "abandoned": abandoned.get(&r.id),
                })
            })
            .collect();
        let gates = self.gates_locked(&st);
        json!({
            "resources": resources,
            "gha": Self::gha_view(&st),
            "holders": holders,
            "waiting": waiting,
            "memory": { "floor_mb": st.floor_mb, "free_mb": free },
            "gates": gates,
            "cpu": {
                "busy_pct": st.cpu_busy,
                "compile_max_pct": st.cpu_max,
                "source": st.cpu.source(),
                "failed_reads": st.cpu.failed_reads(),
                "syspolicyd_pct": st.policy_read.map(|(b, _)| b),
                "syspolicyd_max_pct": st.policy_read.map(|(_, m)| m),
                "thermal_speed_pct": st.thermal_read.map(|(s, _)| s),
                "thermal_min_pct": st.thermal_read.map(|(_, m)| m),
                "thermal_die_c": st.thermal_die,
                "thermal_max_c": st.thermal.as_ref().map(|_| st.thermal_max),
                "thermal_power_limited_ms": st.thermal_limited_ms,
                "thermal_why": st.thermal_why,
            },
            "now_ms": now,
        })
    }
}

/// A runner-pool lease taken for an agent's `#N check` (not `interactive \`cargo check\``).
pub fn is_check_lease(label: &str) -> bool {
    label.starts_with('#') && label.ends_with(" check")
}

/// What kind of work a request for runner units is, from its label (#818): a landing batch, an
/// agent's check, a debt payment, else a test step.
pub fn gha_kind(label: &str) -> &'static str {
    if label.starts_with("batch") {
        "landing"
    } else if label.starts_with("debt") || label.contains("scheduled full test") {
        "debt"
    } else if label.contains(" check") {
        "check"
    } else {
        "test step"
    }
}

/// A waiting request for GitHub runner units that is task work: not a debt payment and not the
/// scheduled full test.
fn is_gha_task_request(r: &mason_scheduler::Request) -> bool {
    let (label, _) = mason_scheduler::label_parts(&r.label);
    r.needs
        .amounts
        .keys()
        .any(|k| mason_scheduler::is_gha_pool(k))
        && !label.starts_with("debt")
        && !label.contains("scheduled full test")
}

/// The waiting requests nobody is reading any more (s688), with why: the process that asked has
/// lost its parent (it is now a child of pid 1), or the task's agent step has ended.
fn abandoned_collect(
    st: &State,
    snap: &mason_scheduler::Snapshot,
) -> (HashMap<u64, &'static str>, Vec<(u64, u32)>) {
    let mut out = HashMap::new();
    let mut pids = vec![];
    for r in &snap.waiting {
        let Some(Meta::External {
            pipeline: None,
            pid,
            ..
        }) = st.meta.get(&r.id)
        else {
            continue;
        };
        if st
            .lease_tasks
            .get(&r.id)
            .is_some_and(|t| !st.wait_credit.contains_key(t))
        {
            out.insert(r.id, "its task's step has ended");
        } else if *pid > 0 {
            pids.push((r.id, *pid));
        }
    }
    (out, pids)
}

/// The second half of [`abandoned_collect`]: one `ps`, which must not run under the broker lock.
fn abandoned_resolve(out: &mut HashMap<u64, &'static str>, pids: Vec<(u64, u32)>) {
    if !pids.is_empty() {
        let list: Vec<String> = pids.iter().map(|(_, p)| p.to_string()).collect();
        let text = mason_landing::proc::output(
            std::process::Command::new("ps").args(["-o", "pid=,ppid=", "-p", &list.join(",")]),
            Duration::from_secs(10),
        )
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
        let parents: HashMap<u32, u32> = text
            .lines()
            .filter_map(|l| {
                let mut f = l.split_whitespace();
                Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?))
            })
            .collect();
        for (id, pid) in pids {
            if parents.get(&pid) == Some(&1) {
                out.insert(id, "its caller has gone");
            }
        }
    }
}

/// Why a compile waits, as a code and a short phrase for the home page.
fn compile_reason(w: &mason_scheduler::Wait, now: u64, limit: u32) -> (&'static str, String) {
    match &w.cause {
        WaitCause::Full { .. } => ("full", format!("every slot is held ({limit} of {limit})")),
        WaitCause::Behind { .. } => (
            "behind",
            match w.behind.first() {
                Some(a) => {
                    // "behind " + " in line" take 15 of the 50 characters a reason may use.
                    let d = mason_scheduler::label_parts(&a.label).0;
                    let d = if d.chars().count() > 35 {
                        let cut: String = d.chars().take(34).collect();
                        format!("{}…", cut.trim_end())
                    } else {
                        d
                    };
                    format!("behind {d} in line")
                }
                None => "behind an earlier request".into(),
            },
        ),
        WaitCause::Exclusive => ("exclusive", "something needs the whole machine".into()),
        WaitCause::Cpu { busy_pct, max_pct } => (
            "cpu",
            format!("CPU {busy_pct}% busy; another compile starts below {max_pct}%"),
        ),
        WaitCause::Settling { until } => (
            "settling",
            format!(
                "the last compile started moments ago; the next may start in {} s",
                until.saturating_sub(now).div_ceil(1000)
            ),
        ),
        WaitCause::DiskStall { slow_ms, max_ms } => (
            "disk-stall",
            format!(
                "the build disk is slow ({:.1} s to answer, limit {:.1} s)",
                *slow_ms as f64 / 1000.0,
                *max_ms as f64 / 1000.0
            ),
        ),
        WaitCause::Thermal {
            speed_pct,
            min_pct,
            hold,
        } => (
            "thermal",
            format!("thermal: {}", thermal_short(*speed_pct, *min_pct, *hold)),
        ),
        WaitCause::Policy { busy_pct, max_pct } => (
            "syspolicyd",
            format!(
                "macOS's syspolicyd is at {busy_pct}% CPU checking new programs (limit {max_pct}%)"
            ),
        ),
        WaitCause::Disk { free_mb, floor_mb } => (
            "disk",
            format!(
                "only {} GB of disk free (floor {} GB)",
                free_mb / 1024,
                floor_mb / 1024
            ),
        ),
        WaitCause::Memory { free_mb, floor_mb } => (
            "memory",
            format!("{free_mb} MB memory free, {floor_mb} MB needed"),
        ),
        WaitCause::InteractiveShare { .. } => ("interactive-share", explain(w, now)),
        WaitCause::DebtShare { .. } => ("debt-share", explain(w, now)),
        WaitCause::KeptForLanding { .. } => ("kept-for-landing", explain(w, now)),
        WaitCause::TooBig { .. } => ("too-big", explain(w, now)),
        WaitCause::Unknown { .. } => ("unknown", explain(w, now)),
    }
}

/// The machine's ordering rule applied to a pipeline rank.
fn pipeline_of(st: &State, id: u64) -> Option<String> {
    match st.meta.get(&id) {
        Some(Meta::External { pipeline, .. }) => pipeline.clone(),
        _ => None,
    }
}

/// A person's `mason run` lease: external, and not another pipeline's.
/// What `mason resources` says of a self-update build that is ahead of task work (s868).
pub const OWNER_UPDATE_NOTE: &str =
    "owner's update: next for compile, the heat hold does not apply to it";

fn is_person(st: &State, id: u64) -> bool {
    matches!(
        st.meta.get(&id),
        Some(Meta::External { pipeline: None, .. })
    )
}

fn kind_for(st: &State, name: &str) -> Kind {
    if name.starts_with("llm:") {
        Kind::Llm
    } else if st.pools.contains(name) {
        Kind::Pool
    } else {
        Kind::Machine
    }
}

/// Free memory in MB, or `None` if it cannot be read. Never load average.
pub fn measure_free_memory_mb() -> Option<u64> {
    free_memory_mb_here()
}

#[cfg(windows)]
fn free_memory_mb_here() -> Option<u64> {
    windows_free_memory_mb()
}

#[cfg(not(windows))]
fn free_memory_mb_here() -> Option<u64> {
    unix_free_memory_mb()
}

/// `GlobalMemoryStatusEx`: available physical memory.
#[cfg(windows)]
#[allow(unsafe_code)]
fn windows_free_memory_mb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: an all-zero MEMORYSTATUSEX is valid; dwLength is set as the API requires.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: `m` is live and sized as dwLength says.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return None;
    }
    Some(crate::cpu::windows_free_mb(m.ullAvailPhys))
}

#[cfg(not(windows))]
fn unix_free_memory_mb() -> Option<u64> {
    if let Ok(t) = std::fs::read_to_string("/proc/meminfo") {
        let kb: u64 = t
            .lines()
            .find(|l| l.starts_with("MemAvailable:"))?
            .split_whitespace()
            .nth(1)?
            .parse()
            .ok()?;
        return Some(kb / 1024);
    }
    let out = std::process::Command::new("vm_stat").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let page: u64 = text
        .lines()
        .next()?
        .split("page size of ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let pages = |key: &str| -> u64 {
        text.lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split(':').nth(1))
            .and_then(|v| v.trim().trim_end_matches('.').parse().ok())
            .unwrap_or(0)
    };
    let free = pages("Pages free") + pages("Pages inactive") + pages("Pages speculative");
    Some(free * page / (1024 * 1024))
}

/// Test helper: a broker with capacity 1 and `n` tasks (ids 1..=n) queued for it.
#[cfg(test)]
pub(crate) fn broker_with_waiting(dir: &Path, n: u64) -> Arc<Broker> {
    let cfg = ResourceCfg {
        machine: BTreeMap::from([("compile".to_string(), 1)]),
        ..Default::default()
    };
    let b = Broker::new(
        dir.join("locks"),
        dir.join("limits.kv"),
        &cfg,
        2,
        crate::cpu::FakeCpu::new(0),
        &[],
    )
    .unwrap();
    let one = BTreeMap::from([("compile".to_string(), 1)]);
    {
        let mut st = lock(&b.st);
        for t in 1..=n {
            st.rank_seq += 1;
            let rank = Rank::new(false, 3, 0, t, st.rank_seq, false);
            let id = st.ledger.submit(rank, needs_of(&one, None), "t", t);
            st.meta.insert(id, Meta::Task);
            st.by_task.insert(TaskId(t), id);
        }
        drop(b.pass(st));
    }
    b
}

/// `used` gha units less those held by debt work (`owed` holders).
fn gha_used_without_debt(holders: &[mason_scheduler::Holder], used: u32) -> u32 {
    let debt: u32 = holders
        .iter()
        .filter(|h| h.owed)
        .map(|h| h.needs.amounts.get(GHA).copied().unwrap_or(0))
        .sum();
    used.saturating_sub(debt)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn is_check_lease_matches_only_agent_check_labels() {
        assert!(is_check_lease("#1111 check"));
        assert!(!is_check_lease("#1111"));
        assert!(!is_check_lease("interactive `cargo check`"));
    }

    #[test]
    fn a_waiters_pass_is_due_only_when_none_ran_lately() {
        assert!(pass_due(None));
        assert!(!pass_due(Some(Instant::now() + Duration::from_secs(60))));
        if let Some(old) = Instant::now().checked_sub(PASS_EVERY * 2) {
            assert!(pass_due(Some(old)));
        }
    }

    /// #4812: the wait is told again when its explanation changes, and a later request of the
    /// task does not make the broker forget the one still waiting.
    #[test]
    fn a_waiting_request_is_told_again_and_stays_its_tasks() {
        let dir = tempfile::tempdir().unwrap();
        let b = host_broker(dir.path());
        b.set_say_every_for_test(Duration::from_millis(1));
        let rank = |t: u64| Rank::new(false, 1, 2, t, t, false);
        let suite = || Needs::of(&[("test-suite", 1)]);
        let holder = b
            .acquire(TaskId(1), "#1", rank(1), suite(), &|| true, &mut |_| {})
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let waiter = |task: u64, rank: Rank, tx: std::sync::mpsc::Sender<String>| {
            let b = b.clone();
            std::thread::spawn(move || {
                let needs = Needs::of(&[("test-suite", 1)]);
                drop(
                    b.acquire(TaskId(task), "w", rank, needs, &|| true, &mut |why| {
                        let _ = tx.send(why.to_string());
                    }),
                );
            })
        };
        let late = waiter(5, rank(5), tx);
        let first = rx.recv().unwrap();
        assert_eq!(b.task_standing(TaskId(5)).queued.map(|q| q.place), Some(1));
        let early = waiter(2, rank(2), std::sync::mpsc::channel().0);
        let second = loop {
            let text = rx.recv().unwrap();
            if text != first {
                break text;
            }
        };
        assert_ne!(first, second);
        // The agent's own slot takes the task's place in `by_task`, and goes back.
        let agent = b
            .acquire(
                TaskId(5),
                "#5",
                rank(5),
                Needs::of(&[("compile", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(b.task_standing(TaskId(5)).held.len(), 1);
        drop(agent);
        let standing = b.task_standing(TaskId(5));
        assert!(standing.held.is_empty());
        assert_eq!(standing.queued.map(|q| q.place), Some(2));
        drop(holder);
        early.join().unwrap();
        late.join().unwrap();
        assert!(b.task_standing(TaskId(5)).queued.is_none());
    }

    #[test]
    fn waiting_jobs_share_one_pass_and_all_get_their_turn() {
        // On 2026-11-13 forty waiters each ran the whole pass ten times a second, so
        // the broker lock was almost never free and the home view waited 20 s for it.
        // Measured against the waiters' own liveness checks (each makes one per four
        // or more wake-ups), not against the clock: the old shape ran at least four
        // passes per check, the shared pass far fewer than one.
        use std::sync::atomic::{AtomicU64, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), 1)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        let rank = |t: u64| Rank::new(false, 1, 2, t, t, false);
        let first = b
            .acquire(
                TaskId(1),
                "#1",
                rank(1),
                Needs::of(&[("compile", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let checks = Arc::new(AtomicU64::new(0));
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let waiters: Vec<_> = (2..=31u64)
            .map(|t| {
                let (b, checks, tx) = (b.clone(), checks.clone(), tx.clone());
                std::thread::spawn(move || {
                    let alive = || {
                        checks.fetch_add(1, Ordering::SeqCst);
                        true
                    };
                    let lease = b.acquire(
                        TaskId(t),
                        &format!("#{t}"),
                        rank(t),
                        Needs::of(&[("compile", 1)]),
                        &alive,
                        &mut |_| {
                            let _ = tx.send(());
                        },
                    );
                    lease.is_ok()
                })
            })
            .collect();
        for _ in 0..30 {
            rx.recv_timeout(Duration::from_secs(60))
                .expect("every waiter says it waits");
        }
        let (p0, c0) = (lock(&b.st).passes, checks.load(Ordering::SeqCst));
        // Bounded by attempts, not asserted on time.
        for _ in 0..12_000 {
            if checks.load(Ordering::SeqCst) - c0 >= 120 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let (p1, c1) = (lock(&b.st).passes, checks.load(Ordering::SeqCst));
        assert!(c1 - c0 >= 120, "the waiters kept checking ({})", c1 - c0);
        assert!(
            p1 - p0 < c1 - c0,
            "{} passes for {} liveness checks: each waiter is running its own pass",
            p1 - p0,
            c1 - c0
        );
        // Every waiter still gets the slot in turn once it is released.
        drop(first);
        for w in waiters {
            assert!(w.join().unwrap(), "a waiter was never granted");
        }
    }

    #[test]
    fn explain_task_reads_the_snapshot_without_the_broker_lock() {
        let dir = tempfile::tempdir().unwrap();
        let b = broker_with_waiting(dir.path(), 20);
        let snap = b.waits_snapshot();
        // One holder, nineteen waiting.
        assert_eq!(snap.len(), 19);
        let st = lock(&b.st);
        let (tx, rx) = std::sync::mpsc::channel();
        let b2 = b.clone();
        let h = std::thread::spawn(move || {
            let all: Vec<_> = (1..=20).map(|t| b2.explain_task(TaskId(t))).collect();
            tx.send(all).unwrap();
        });
        let got = rx.recv_timeout(Duration::from_secs(30));
        drop(st);
        h.join().unwrap();
        let got = got.expect("explain_task blocked on the broker lock");
        assert_eq!(got.iter().flatten().count(), 19);
        for (t, g) in (1..=20u64).zip(&got) {
            assert_eq!(g.as_ref(), snap.get(&TaskId(t)));
        }
        // The text is what the ledger says.
        let mut st = lock(&b.st);
        let now = crate::daemon::now_ms();
        let w = st.ledger.waits_gated(now, None, None, None);
        let (id, wait) = w.waits.iter().next().unwrap();
        let task = *st.by_task.iter().find(|(_, i)| *i == id).unwrap().0;
        assert_eq!(snap.get(&task).unwrap(), &explain(wait, now));
        let _ = &mut st;
    }

    /// A capacity-1 broker with one holder and `n` waiters in `acquire`, waiter `i`
    /// (task i+2) with `i + 1` steps remaining. Returns the broker, the holder's
    /// lease and a channel that gets each waiter's task as it is granted.
    fn full_broker_with_waiters(
        dir: &Path,
        n: u64,
    ) -> (
        Arc<Broker>,
        Lease,
        std::sync::mpsc::Receiver<u64>,
        Vec<std::thread::JoinHandle<()>>,
    ) {
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), 1)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.join("locks"),
            dir.join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        b.set_tick_for_test(Duration::from_secs(3600));
        let held = b
            .acquire(
                TaskId(1),
                "#1",
                Rank::new(false, 1, 2, 1, 1, false),
                Needs::of(&[("compile", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut hs = vec![];
        for i in 0..n {
            let (b2, tx) = (b.clone(), tx.clone());
            hs.push(std::thread::spawn(move || {
                let t = i + 2;
                let l = b2.acquire(
                    TaskId(t),
                    "w",
                    Rank::new(false, i as u32 + 1, 2, t, t, false),
                    Needs::of(&[("compile", 1)]),
                    &|| true,
                    &mut |_| {},
                );
                let _l = l.unwrap();
                let _ = tx.send(t);
            }));
        }
        // Everyone is queued once the ledger shows them.
        for _ in 0..6000 {
            if b.waits_snapshot().len() as u64 == n {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(b.waits_snapshot().len() as u64, n);
        settle_first_pass(&b);
        (b, held, rx, hs)
    }

    /// Wait (bounded) until the first full pass has finished, so a test that
    /// counts passes does not count it.
    fn settle_first_pass(b: &Broker) {
        for _ in 0..6000 {
            {
                let st = lock(&b.st);
                if st.last_pass.is_some() && !st.pass_running {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no scheduling pass settled");
    }

    #[test]
    fn one_pass_serves_every_waiter_per_tick() {
        let dir = tempfile::tempdir().unwrap();
        let (b, held, rx, hs) = full_broker_with_waiters(dir.path(), 30);
        let base = b.pass_count.load(std::sync::atomic::Ordering::SeqCst);
        let base_passes = lock(&b.st).passes as usize;
        let ticks = 5;
        for k in 1..=ticks {
            b.expire_pass_for_test();
            // Wait (bounded; only to report failure) until this tick's pass
            // has run and finished.
            let mut ran = false;
            for _ in 0..6000 {
                {
                    let st = lock(&b.st);
                    if st.passes as usize > base_passes + k - 1 && !st.pass_running {
                        ran = true;
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(ran, "tick {k} ran no pass");
        }
        let n = b.pass_count.load(std::sync::atomic::Ordering::SeqCst) - base;
        assert!(n <= ticks, "{n} passes for {ticks} ticks with 30 waiters");
        // The first waiter in rank order is granted on release.
        drop(held);
        assert_eq!(rx.recv_timeout(Duration::from_secs(60)).unwrap(), 2);
        for want in 3..=31 {
            assert_eq!(rx.recv_timeout(Duration::from_secs(60)).unwrap(), want);
        }
        for h in hs {
            h.join().unwrap();
        }
    }

    #[test]
    fn a_blocked_compile_holders_probe_does_not_block_the_broker() {
        let dir = tempfile::tempdir().unwrap();
        let b = broker_with_waiting(dir.path(), 0);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let entered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (g, e) = (gate.clone(), entered.clone());
            *b.probe_hook.lock().unwrap() = Some(Arc::new(move || {
                e.store(true, std::sync::atomic::Ordering::SeqCst);
                let (m, cv) = &*g;
                let mut open = m.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
            }));
        }
        let b1 = b.clone();
        let prober = std::thread::spawn(move || b1.compile_holders());
        for _ in 0..6000 {
            if entered.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(entered.load(std::sync::atomic::Ordering::SeqCst));
        let (tx, done) = std::sync::mpsc::channel();
        let b2 = b.clone();
        let reader = std::thread::spawn(move || {
            let _ = b2.used("compile");
            let _ = b2.compile_capacity();
            let _ = tx.send(());
        });
        let ok = done.recv_timeout(Duration::from_secs(60)).is_ok();
        {
            let (m, cv) = &*gate;
            *m.lock().unwrap() = true;
            cv.notify_all();
        }
        assert!(ok, "the broker was blocked behind a compile_holders probe");
        reader.join().unwrap();
        prober.join().unwrap();
    }

    #[test]
    fn readers_and_release_do_not_wait_for_a_blocked_lock_file_probe() {
        let dir = tempfile::tempdir().unwrap();
        let (b, held, rx, hs) = full_broker_with_waiters(dir.path(), 30);
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let entered = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (g, e) = (gate.clone(), entered.clone());
            *b.probe_hook.lock().unwrap() = Some(Arc::new(move || {
                e.store(true, std::sync::atomic::Ordering::SeqCst);
                let (m, cv) = &*g;
                let mut open = m.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
            }));
        }
        b.expire_pass_for_test();
        for _ in 0..6000 {
            if entered.load(std::sync::atomic::Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(entered.load(std::sync::atomic::Ordering::SeqCst));
        // A probe is blocked now. Readers and the release must still complete.
        let (tx, done) = std::sync::mpsc::channel();
        let b2 = b.clone();
        let reader = std::thread::spawn(move || {
            let _ = b2.explain_task(TaskId(5));
            let _ = b2.used("compile");
            let _ = tx.send(());
        });
        let ok = done.recv_timeout(Duration::from_secs(60)).is_ok();
        // Release on this thread with the probe still blocked, in a helper so a
        // failure to return cannot hang the test forever.
        let (tx2, rel) = std::sync::mpsc::channel();
        let releaser = std::thread::spawn(move || {
            drop(held);
            let _ = tx2.send(());
        });
        let rel_ok = rel.recv_timeout(Duration::from_secs(60)).is_ok();
        // Let the probes go (the hook stays open for every later pass).
        {
            let (m, cv) = &*gate;
            *m.lock().unwrap() = true;
            cv.notify_all();
        }
        assert!(ok, "explain_task/used blocked behind a lock-file probe");
        assert!(rel_ok, "release blocked behind a lock-file probe");
        reader.join().unwrap();
        releaser.join().unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(60)).unwrap(), 2);
        for want in 3..=31 {
            assert_eq!(rx.recv_timeout(Duration::from_secs(60)).unwrap(), want);
        }
        for h in hs {
            h.join().unwrap();
        }
    }

    #[test]
    fn resource_config_parses_and_refuses_nonsense() {
        let c = parse_resource_cfg(
            "[llm]\nclaude = 2\n[machine]\ncompile = 4\n[pools]\nsimulator = 1\n[memory]\nfloor_mb = 512\nstep_limit_mb = 9000\n",
        )
        .unwrap();
        assert_eq!(c.llm["claude"], 2);
        assert_eq!(c.machine["compile"], 4);
        assert_eq!(c.pools["simulator"], 1);
        assert_eq!(c.memory_floor_mb, Some(512));
        assert_eq!(c.step_limit_mb, Some(9000));
        assert_eq!(ResourceCfg::default().step_limit_mb, None);
        assert_eq!(c.compile_cpu_max, 50);
        assert_eq!(
            parse_resource_cfg("[cpu]\ncompile_cpu_max = 80\n")
                .unwrap()
                .compile_cpu_max,
            80
        );
        assert!(parse_resource_cfg("[cpu]\ncompile_cpu_max = 0\n").is_err());
        assert!(parse_resource_cfg("[cpu]\ncompile_cpu_max = 101\n").is_err());
        assert!(parse_resource_cfg("[machine]\ncompile = -1\n").is_err());
        assert!(parse_resource_cfg("[machine]\ncompile = \"x\"\n").is_err());
        assert!(parse_resource_cfg("[wat]\nx = 1\n").is_err());
        assert_eq!(parse_resource_cfg("").unwrap(), ResourceCfg::default());
        let idle = |text: &str| parse_resource_cfg(text).map(|c| c.landing_keep_idle_s);
        assert_eq!(idle(""), Ok(600));
        assert_eq!(idle("[order]\nlanding_keep_idle_s = 0\n"), Ok(0));
        assert!(idle("[order]\nlanding_keep_idle_s = -1\n").is_err());
    }

    fn waiting_broker(dir: &std::path::Path) -> (Arc<Broker>, u64, u64) {
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), 1)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.join("locks"),
            dir.join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let first = b.lease_open("first", &one);
        assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
        let second = b.lease_open("second", &one);
        assert!(matches!(b.lease_poll(second), LeaseState::Waiting { .. }));
        (b, first, second)
    }

    #[test]
    fn the_memory_guards_hold_stops_new_work_until_it_is_lifted() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), 2)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let first = b.lease_open("first", &one);
        assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
        // No `[memory] floor_mb` is set: the hold needs none.
        b.set_memory_hold(Some((900, 16_000)));
        let second = b.lease_open("second", &one);
        assert!(matches!(b.lease_poll(second), LeaseState::Waiting { .. }));
        assert!(
            matches!(b.lease_poll(first), LeaseState::Granted { .. }),
            "what runs goes on"
        );
        b.set_memory_hold(None);
        assert!(matches!(b.lease_poll(second), LeaseState::Granted { .. }));
    }

    fn age_poll(b: &Broker, id: u64, by: Duration) {
        if let Some(Meta::External { last_poll, .. }) = lock(&b.st).meta.get_mut(&id) {
            *last_poll = Instant::now().checked_sub(by).expect("uptime");
        }
    }

    #[test]
    fn a_restarted_session_keeps_the_place_of_the_command_it_had_queued() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), 1)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let open = |label: &str, task: u64| {
            let id = b.lease_open(label, &one);
            b.lease_set_task(id, TaskId(task));
            id
        };
        // The holder takes its kernel lock, so a slow run never reaps it.
        let holder = b.lease_open("holder", &one);
        let LeaseState::Granted {
            classes,
            exclusive,
            capacity,
            locks_dir,
        } = b.lease_poll(holder)
        else {
            panic!("the holder was not granted");
        };
        let take = mason_resources::Take { classes, exclusive };
        let _held = Locks::new(locks_dir)
            .unwrap()
            .take(holder, "holder", 0, &take, &capacity)
            .unwrap();
        let mine = open("task 5 `cargo build`", 5);
        let later = open("task 6 `cargo build`", 6);
        let runs = b.task_runs(TaskId(5));
        assert_eq!(runs.len(), 1);
        assert_eq!(
            (runs[0].command.as_str(), runs[0].held, runs[0].position),
            ("`cargo build`", false, 1)
        );
        assert_eq!(b.task_runs(TaskId(6))[0].position, 2);
        assert_eq!(b.keep_places(TaskId(5)).len(), 1);
        assert!(matches!(b.lease_poll(mine), LeaseState::Gone));
        // Another command of the task gets no kept place; the same one does, once.
        let other = open("task 5 `cargo test`", 5);
        assert_eq!(b.task_runs(TaskId(5))[0].position, 2);
        b.lease_close(other);
        open("task 5 `cargo build`", 5);
        assert_eq!(b.task_runs(TaskId(5))[0].position, 1);
        assert_eq!(b.task_runs(TaskId(6))[0].position, 2);
        open("task 5 `cargo build`", 5);
        assert_eq!(b.task_runs(TaskId(5))[1].position, 3);
        // The step's end forgets what was kept.
        b.keep_places(TaskId(6));
        assert!(matches!(b.lease_poll(later), LeaseState::Gone));
        b.stop_crediting_waits(TaskId(6));
        open("task 6 `cargo build`", 6);
        assert_eq!(b.task_runs(TaskId(6))[0].position, 3);
        b.lease_close(holder);
    }

    #[test]
    fn a_step_that_ends_closes_its_waiting_run_and_the_next_waiter_moves_up() {
        // 2026-11-19: star #669's abandoned `mason run` kept first place for an hour after
        // its step was over (s688).
        let dir = tempfile::tempdir().unwrap();
        let (b, first, second) = waiting_broker(dir.path());
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let third = b.lease_open("a person's", &one);
        b.lease_set_task(second, TaskId(669));
        let closed = b.close_task_leases(TaskId(669));
        assert_eq!(closed.len(), 1);
        assert_eq!((closed[0].id, closed[0].held), (second, false));
        assert!(matches!(b.lease_poll(second), LeaseState::Gone));
        // The person's request (no task) is still queued; the holder is untouched.
        assert!(matches!(b.lease_poll(third), LeaseState::Waiting { .. }));
        assert!(b.lease_holds(first));
        // Another task's lease is not closed by this task's end.
        b.lease_set_task(third, TaskId(7));
        assert!(b.close_task_leases(TaskId(669)).is_empty());
        assert!(matches!(b.lease_poll(third), LeaseState::Waiting { .. }));
        // The holder ends and the person's request is granted.
        b.lease_close(first);
        assert!(matches!(b.lease_poll(third), LeaseState::Granted { .. }));
    }

    #[test]
    fn a_granted_run_of_an_ended_step_is_reported_not_released() {
        let dir = tempfile::tempdir().unwrap();
        let (b, first, second) = waiting_broker(dir.path());
        b.lease_set_task(first, TaskId(669));
        // A live client: an unlocked grant is judged by its pid, not a clock.
        let pid = std::process::id();
        b.lease_set_pid(first, pid);
        let closed = b.close_task_leases(TaskId(669));
        assert_eq!(closed.len(), 1);
        assert!(closed[0].held && closed[0].pid == pid && closed[0].id == first);
        assert!(b.lease_holds(first));
        assert!(matches!(b.lease_poll(second), LeaseState::Waiting { .. }));
        // Once the command has been stopped the caller closes it, and the waiter is granted.
        b.lease_close(first);
        assert!(matches!(b.lease_poll(second), LeaseState::Granted { .. }));
    }

    #[test]
    fn an_agents_mason_run_wait_is_added_to_its_deadline_when_granted() {
        // 2026-11-14: star #242's develop agent ran out of its 4 h budget while its own
        // `mason run` jobs (a release build, a 19-frame run needing the whole machine) waited
        // in the queue; only a `run_check`'s wait was added to the deadline (s363).
        let dir = tempfile::tempdir().unwrap();
        let (b, first, second) = waiting_broker(dir.path());
        b.lease_set_task(second, TaskId(242));
        let extra = mason_adapter_api::DeadlineExtra::default();
        let other = mason_adapter_api::DeadlineExtra::default();
        b.credit_waits_to(TaskId(242), extra.clone());
        b.credit_waits_to(TaskId(7), other.clone());
        if let Some(Meta::External {
            opened, credited, ..
        }) = lock(&b.st).meta.get_mut(&second)
        {
            *opened = Instant::now()
                .checked_sub(Duration::from_secs(600))
                .expect("uptime");
            *credited = *opened;
        }
        b.lease_close(first);
        assert!(matches!(b.lease_poll(second), LeaseState::Granted { .. }));
        assert!(extra.get() >= Duration::from_secs(600), "{:?}", extra.get());
        assert_eq!(
            other.get(),
            Duration::ZERO,
            "another task's deadline is untouched"
        );
        // Once the agent step ends, nothing more is added.
        b.stop_crediting_waits(TaskId(242));
        let before = extra.get();
        b.lease_close(second);
        let third = b.lease_open("third", &BTreeMap::from([("compile".to_string(), 1)]));
        b.lease_set_task(third, TaskId(242));
        assert!(matches!(b.lease_poll(third), LeaseState::Granted { .. }));
        assert_eq!(extra.get(), before);
    }

    #[test]
    fn an_open_mason_run_wait_is_added_to_the_deadline_before_it_is_granted() {
        // 2026-11-15: a daemon takeover dropped every open wait's credit, and 29 develop
        // agents that had waited up to 2 h for the machine timed out on re-attach (s417).
        let dir = tempfile::tempdir().unwrap();
        let (b, _first, second) = waiting_broker(dir.path());
        b.lease_set_task(second, TaskId(345));
        let extra = mason_adapter_api::DeadlineExtra::default();
        b.credit_waits_to(TaskId(345), extra.clone());
        if let Some(Meta::External { credited, .. }) = lock(&b.st).meta.get_mut(&second) {
            *credited = Instant::now()
                .checked_sub(Duration::from_secs(300))
                .expect("uptime");
        }
        assert!(!matches!(b.lease_poll(second), LeaseState::Granted { .. }));
        let after = extra.get();
        assert!(after >= Duration::from_secs(300), "{after:?}");
        // Credited once: another pass right away adds nothing more of it.
        assert!(!matches!(b.lease_poll(second), LeaseState::Granted { .. }));
        assert!(extra.get() < after + CREDIT_EVERY, "{:?}", extra.get());
    }

    #[test]
    fn a_waiter_with_a_live_pid_survives_a_long_gap_between_polls() {
        let dir = tempfile::tempdir().unwrap();
        let (b, _first, second) = waiting_broker(dir.path());
        b.lease_set_pid(second, std::process::id());
        age_poll(&b, second, Duration::from_secs(600));
        assert!(matches!(b.lease_poll(second), LeaseState::Waiting { .. }));
    }

    #[test]
    fn a_waiter_whose_pid_has_exited_is_reaped_at_the_next_pass() {
        let dir = tempfile::tempdir().unwrap();
        let (b, _first, second) = waiting_broker(dir.path());
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        b.lease_set_pid(second, pid);
        assert!(matches!(b.lease_poll(second), LeaseState::Gone));
    }

    #[test]
    fn a_waiter_without_a_pid_is_reaped_only_after_the_long_silence() {
        let dir = tempfile::tempdir().unwrap();
        let (b, _first, second) = waiting_broker(dir.path());
        age_poll(&b, second, Duration::from_secs(60));
        {
            drop(b.pass(lock(&b.st)));
        }
        assert!(lock(&b.st).meta.contains_key(&second), "60 s is not enough");
        age_poll(&b, second, UNPOLLED_WAITER_REAP + Duration::from_secs(1));
        {
            drop(b.pass(lock(&b.st)));
        }
        assert!(!lock(&b.st).meta.contains_key(&second));
        assert!(matches!(b.lease_poll(second), LeaseState::Gone));
    }

    #[test]
    fn a_slot_held_outside_the_broker_is_not_granted_again() {
        // A `mason run` that outlived a daemon restart still holds its slot, and
        // the new daemon has no lease for it. It used to grant that slot: the
        // grantee could not take the lock ("a slot is held by another process")
        // and tried again, and again, for as long as the old run lasted.
        let dir = tempfile::tempdir().unwrap();
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), 2)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let old = Locks::new(dir.path().join("locks")).unwrap();
        let held = old
            .take(
                999_999,
                "tests 37",
                0,
                &Take {
                    classes: one.clone(),
                    exclusive: false,
                },
                &BTreeMap::from([("compile".to_string(), 2)]),
            )
            .unwrap();
        let first = b.lease_open("first", &one);
        assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
        // The pass that grants `first` changes the holder set while the lock files
        // are read, so it leaves the adoption of the outside holder to the next
        // pass. Poll (each poll runs a pass) until the ledger counts it: wait on
        // the state, bounded by attempts, not by time.
        for _ in 0..2000 {
            if b.used("compile") == 2 {
                break;
            }
            assert!(matches!(b.lease_poll(first), LeaseState::Granted { .. }));
            std::thread::yield_now();
        }
        assert_eq!(b.used("compile"), 2, "the outside holder counts");
        let second = b.lease_open("second", &one);
        assert!(
            matches!(b.lease_poll(second), LeaseState::Waiting { .. }),
            "both slots are held: one by the first lease, one outside the broker"
        );
        let shown = b.snapshot().to_string();
        assert!(
            shown.contains("tests 37 (held outside the queue)"),
            "{shown}"
        );
        // The outside holder ends: the slot is free for the next waiter.
        // The kernel frees a flock only when every fd copy is closed, and a child
        // forked by a parallel test can hold one briefly. So the release is not
        // synchronous with the drop: retry, bounded by attempts, not by time.
        drop(held);
        let mut granted = false;
        for _ in 0..2000 {
            if matches!(b.lease_poll(second), LeaseState::Granted { .. }) {
                granted = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(granted, "{}", b.snapshot());
    }

    /// A step host dir whose "host process" is this test process, so it reads as running.
    fn fake_host(root: &Path, id: &str, label: &str, uses: &str) -> PathBuf {
        use mason_step_host::registry::write_kv;
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).unwrap();
        write_kv(
            &dir.join("host.kv"),
            &[
                ("id", id.to_string()),
                ("host_pid", std::process::id().to_string()),
                ("child_pid", std::process::id().to_string()),
                ("sock", dir.join("sock").display().to_string()),
                ("started_ms", "1".to_string()),
                ("heartbeat_ms", "1".to_string()),
            ],
        )
        .unwrap();
        write_kv(
            &dir.join("holds.kv"),
            &[("label", label.to_string()), ("uses", uses.to_string())],
        )
        .unwrap();
        dir
    }

    #[test]
    fn a_command_still_running_under_its_host_keeps_its_slot_across_a_restart() {
        // s589: the old daemon took the kernel locks, so they went with it. The new daemon
        // counts the host's recorded slots until the host's command ends.
        let dir = tempfile::tempdir().unwrap();
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("test-suite".to_string(), 1)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        let hosts = dir.path().join("h");
        let hd = fake_host(&hosts, "t567r1-check0", "#567 check", "test-suite=1");
        let found = crate::hostedcheck::running_holds(&hosts);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].label, "#567 check");
        b.adopt_hosts(&found);
        assert_eq!(b.used("test-suite"), 1);
        assert!(
            b.snapshot()
                .to_string()
                .contains("#567 check (from before the restart)"),
            "{}",
            b.snapshot()
        );
        let one = BTreeMap::from([("test-suite".to_string(), 1)]);
        let second = b.lease_open("second", &one);
        for _ in 0..50 {
            assert!(
                matches!(b.lease_poll(second), LeaseState::Waiting { .. }),
                "the limit is 1 and the first command still runs: {}",
                b.snapshot()
            );
            assert_eq!(b.used("test-suite"), 1);
        }
        // The command ends: its slot is given back and the second request is granted.
        mason_step_host::registry::ExitRecord {
            code: 0,
            signal: 0,
            output_len: 0,
            ended_ms: 2,
        }
        .write(&hd)
        .unwrap();
        let mut granted = false;
        for _ in 0..2000 {
            if matches!(b.lease_poll(second), LeaseState::Granted { .. }) {
                granted = true;
                break;
            }
            std::thread::yield_now();
        }
        assert!(granted, "{}", b.snapshot());
        assert_eq!(b.used("test-suite"), 1, "only the second holds it now");
    }

    fn host_broker(dir: &Path) -> Arc<Broker> {
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("test-suite".to_string(), 1), ("compile".to_string(), 2)]),
            ..Default::default()
        };
        Broker::new(
            dir.join("locks"),
            dir.join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap()
    }

    #[test]
    fn an_adopted_host_keeps_its_device_from_every_other_task() {
        let dir = tempfile::tempdir().unwrap();
        let b = host_broker(dir.path());
        let leases = mason_devices::lease::Leases::new(dir.path().join("dev")).unwrap();
        let hd = fake_host(dir.path(), "t9r4-test", "#9 test", "test-suite=1");
        let hold = crate::hostholds::HostHold {
            dir: hd,
            label: "#9 test".into(),
            uses: BTreeMap::from([("test-suite".to_string(), 1)]),
            devices: vec!["emu-1".into()],
            task: Some(9),
            run: Some(4),
            ..Default::default()
        };
        let conflicts = b.adopt_hosts_with(&[hold], Some(&leases));
        assert!(conflicts.is_empty(), "{conflicts:?}");
        assert!(leases.is_held("emu-1"), "the device is locked again");
        assert!(leases.try_take("emu-1", "#10").is_none());
        assert!(
            leases.try_take("emu-2", "#10").is_some(),
            "only that device"
        );
    }

    #[test]
    fn a_device_someone_else_holds_is_a_host_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let b = host_broker(dir.path());
        let leases = mason_devices::lease::Leases::new(dir.path().join("dev")).unwrap();
        let _other = leases.try_take("emu-1", "someone").unwrap();
        let hd = fake_host(dir.path(), "t9r4-test", "#9 test", "test-suite=1");
        let hold = crate::hostholds::HostHold {
            dir: hd,
            label: "#9 test".into(),
            uses: BTreeMap::from([("test-suite".to_string(), 1)]),
            devices: vec!["emu-1".into()],
            ..Default::default()
        };
        let conflicts = b.adopt_hosts_with(&[hold], Some(&leases));
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert!(conflicts[0].contains("emu-1"));
    }

    #[test]
    fn a_recovered_step_takes_over_its_hosts_units_and_releasing_frees_both() {
        let dir = tempfile::tempdir().unwrap();
        let b = host_broker(dir.path());
        let leases = mason_devices::lease::Leases::new(dir.path().join("dev")).unwrap();
        let hd = fake_host(dir.path(), "t9r4-test", "#9 test", "test-suite=1");
        let hold = crate::hostholds::HostHold {
            dir: hd.clone(),
            label: "#9 test".into(),
            uses: BTreeMap::from([("test-suite".to_string(), 1)]),
            devices: vec!["emu-1".into()],
            task: Some(9),
            run: Some(4),
            ..Default::default()
        };
        b.adopt_hosts_with(&[hold], Some(&leases));
        assert_eq!(b.used("test-suite"), 1);
        let rank = Rank::new(false, 5, 2, 10, 1, false);
        let one = |k: &str| Needs {
            exclusive: false,
            amounts: BTreeMap::from([(k.to_string(), 1)]),
            ..Default::default()
        };
        // Another run's host, a class the host does not hold, and the whole machine: no.
        assert!(b
            .take_over_host(TaskId(9), 5, &one("test-suite"), rank)
            .is_none());
        assert!(b
            .take_over_host(TaskId(9), 4, &one("compile"), rank)
            .is_none());
        let whole = Needs {
            exclusive: true,
            ..one("test-suite")
        };
        assert!(b.take_over_host(TaskId(9), 4, &whole, rank).is_none());
        let lease = b
            .take_over_host(TaskId(9), 4, &one("test-suite"), rank)
            .expect("the host's entry becomes the step's lease");
        assert_eq!(b.used("test-suite"), 1, "the units are counted once");
        assert!(lease.holds("test-suite"));
        assert!(
            b.take_over_host(TaskId(9), 4, &one("test-suite"), rank)
                .is_none(),
            "taken over once"
        );
        // The host ends while the lease is held: nothing is given back behind its back.
        mason_step_host::registry::ExitRecord {
            code: 0,
            signal: 0,
            output_len: 0,
            ended_ms: 2,
        }
        .write(&hd)
        .unwrap();
        let second = b.lease_open("second", &BTreeMap::from([("test-suite".to_string(), 1)]));
        for _ in 0..20 {
            assert!(matches!(b.lease_poll(second), LeaseState::Waiting { .. }));
            assert_eq!(b.used("test-suite"), 1);
        }
        assert!(leases.is_held("emu-1"), "the lease still owns the device");
        drop(lease);
        assert!(!leases.is_held("emu-1"), "releasing frees the device");
        let mut granted = false;
        for _ in 0..2000 {
            if matches!(b.lease_poll(second), LeaseState::Granted { .. }) {
                granted = true;
                break;
            }
            std::thread::yield_now();
        }
        assert!(granted, "{}", b.snapshot());
        assert_eq!(b.used("test-suite"), 1, "only the second holds it now");
    }

    #[test]
    fn an_ended_host_or_an_unknown_class_is_not_adopted() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("test-suite".to_string(), 1)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        let hosts = dir.path().join("h");
        let done = fake_host(&hosts, "a-check0", "#1 check", "test-suite=1");
        mason_step_host::registry::ExitRecord {
            code: 0,
            signal: 0,
            output_len: 0,
            ended_ms: 2,
        }
        .write(&done)
        .unwrap();
        fake_host(&hosts, "b-check0", "#2 check", "nonsense=1");
        let found = crate::hostedcheck::running_holds(&hosts);
        assert_eq!(found.len(), 1, "the ended host holds nothing");
        b.adopt_hosts(&found);
        assert_eq!(b.used("test-suite"), 0);
        assert_eq!(b.used("nonsense"), 0);
    }

    #[test]
    fn exclusive_in_uses_means_the_whole_machine() {
        let uses: BTreeMap<String, u32> =
            [("exclusive".to_string(), 1), ("compile".to_string(), 2)].into();
        let n = needs_of(&uses, Some("claude"));
        assert!(n.exclusive);
        assert_eq!(n.amounts["compile"], 2);
        assert_eq!(n.amounts["llm:claude"], 1);
    }

    #[test]
    fn free_memory_reads_something_on_this_machine() {
        assert!(measure_free_memory_mb().is_some_and(|m| m > 0));
    }

    #[test]
    fn a_device_reading_sizes_a_pool_without_becoming_the_owners_limit() {
        let dir = tempfile::tempdir().unwrap();
        let limits = dir.path().join("limits.kv");
        let b = Broker::new(
            dir.path().join("locks"),
            limits.clone(),
            &ResourceCfg::default(),
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        assert!(b.set_pool_units("device:ios-device", 0));
        assert_eq!(b.limit("device:ios-device"), Some(0));
        assert!(
            !b.set_pool_units("device:ios-device", 0),
            "no change, no news"
        );
        assert!(b.set_pool_units("device:ios-device", 2));
        assert!(
            b.set_pool_units("device:ios-device", 1),
            "lowering is allowed"
        );
        assert!(
            !limits.exists(),
            "a reading is not written as the owner's limit"
        );
        // The owner's word wins over a reading.
        b.set_limit("device:ios-device", 5).unwrap();
        assert!(!b.set_pool_units("device:ios-device", 1));
        assert_eq!(b.limit("device:ios-device"), Some(5));
    }

    #[test]
    fn a_kernel_lock_held_from_outside_makes_the_wait_say_so_and_count_as_long() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), 2)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        // The threshold is injected; the real one is a minute.
        b.set_kernel_says_after(Duration::ZERO);
        // Something outside the broker holds the whole machine, which the ledger cannot see.
        let outside = Locks::new(dir.path().join("locks")).unwrap();
        let held = outside
            .take(
                999_999,
                "someone's exclusive run",
                0,
                &Take {
                    classes: BTreeMap::new(),
                    exclusive: true,
                },
                &BTreeMap::from([("compile".to_string(), 2)]),
            )
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let b2 = b.clone();
        let t = std::thread::spawn(move || {
            let rank = Rank::new(false, 1, 2, 1, 1, false);
            let cancelled = std::sync::atomic::AtomicBool::new(false);
            let still_wanted = || !cancelled.load(std::sync::atomic::Ordering::SeqCst);
            let lease = b2.acquire(
                TaskId(7),
                "#7",
                rank,
                Needs::of(&[("compile", 1)]),
                &still_wanted,
                &mut |why| {
                    let _ = tx.send(why.to_string());
                },
            );
            lease.is_ok()
        });
        // The queue's own wait (if any) comes first; the kernel one is the one that says so.
        let said = loop {
            let m = rx.recv_timeout(Duration::from_secs(30)).expect("it said");
            if m.contains("kernel lock") {
                break m;
            }
        };
        assert!(said.contains("compile"), "{said}");
        // It counts as a long wait once it has gone on for the limit.
        let mut alerts = vec![];
        for _ in 0..400 {
            alerts = b.wait_alerts(1);
            if !alerts.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        assert!(alerts[0].resource.starts_with("kernel-lock:"));
        assert!(alerts[0].text.contains("kernel lock"), "{:?}", alerts[0]);
        assert!(b.wait_alerts(0).is_empty(), "0 turns it off");
        drop(held);
        assert!(
            t.join().unwrap(),
            "it gets the lock once the outside holder ends"
        );
        assert!(b.wait_alerts(1).is_empty());
    }

    #[test]
    fn a_limit_of_zero_alerts_at_once_with_the_fix() {
        let dir = tempfile::tempdir().unwrap();
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &ResourceCfg::default(),
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        b.set_limit("widget", 0).unwrap();
        let id = b.lease_open("run", &BTreeMap::from([("widget".to_string(), 1)]));
        assert!(matches!(b.lease_poll(id), LeaseState::Waiting { .. }));
        let a = b.wait_alerts(0);
        assert_eq!(a.len(), 1, "{a:?}");
        assert!(a[0].never && a[0].resource == "widget");
        assert!(
            a[0].text.contains("mason resources limit widget 1"),
            "{}",
            a[0].text
        );
    }

    /// A task's step asking for `uses`, queued directly (as the pipeline does).
    fn queue_task(b: &Broker, t: u64, uses: &BTreeMap<String, u32>) -> u64 {
        let mut st = lock(&b.st);
        st.rank_seq += 1;
        let rank = Rank::new(false, 3, 0, t, st.rank_seq, false);
        let id = st
            .ledger
            .submit(rank, needs_of(uses, None), &format!("#{t}"), t);
        st.meta.insert(id, Meta::Task);
        st.by_task.insert(TaskId(t), id);
        drop(b.pass(st));
        id
    }

    fn compile_broker(dir: &Path, units: u32) -> Arc<Broker> {
        compile_broker_at(dir, units, 0)
    }

    fn compile_broker_at(dir: &Path, units: u32, cpu_pct: u32) -> Arc<Broker> {
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), units)]),
            ..Default::default()
        };
        Broker::new(
            dir.join("locks"),
            dir.join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(cpu_pct),
            &[],
        )
        .unwrap()
    }

    /// A person's whole-machine run, granted and holding its kernel lock, with the bound on
    /// keeping landing work back already over.
    fn whole_machine_run(b: &Arc<Broker>) -> (u64, Held) {
        lock(&b.st).ledger.set_exclusive_landing_wait(Some(0));
        let uses = BTreeMap::from([("exclusive".to_string(), 1)]);
        let id = b.lease_open("interactive `starpipe heavy`", &uses);
        let LeaseState::Granted {
            classes,
            exclusive,
            capacity,
            locks_dir,
        } = b.lease_poll(id)
        else {
            panic!("the run was not granted");
        };
        let take = Take { classes, exclusive };
        let held = Locks::new(locks_dir)
            .unwrap()
            .take(id, "starpipe heavy", 0, &take, &capacity)
            .unwrap();
        (id, held)
    }

    fn landing_build(b: &Arc<Broker>) -> Result<Lease, Cancelled> {
        b.try_acquire_beside(
            NO_TASK,
            "b7-r1-fold-floor build",
            Rank::new(false, 0, 0, 1, 1, false).landing(),
            Needs::of(&[("compile", 1)]),
        )
    }

    #[test]
    fn a_shared_whole_machine_run_names_itself_in_the_wait_reason() {
        let dir = tempfile::tempdir().unwrap();
        let b = compile_broker(dir.path(), 6);
        let (run, _held) = whole_machine_run(&b);
        let build = landing_build(&b).expect("the landing build runs beside the run");
        queue_task(&b, 1, &BTreeMap::from([("compile".to_string(), 1)]));
        let v = b.wait_view();
        let sentence = &v.tasks[&1].sentence;
        assert!(sentence.contains("starpipe heavy"), "{sentence}");
        assert!(sentence.contains("b7-r1-fold-floor build"), "{sentence}");
        let said = b.take_shared(run);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("b7-r1-fold-floor build"), "{said:?}");
        drop(build);
    }

    #[test]
    fn a_quiet_whole_machine_run_is_never_shared_with_a_landing_build() {
        let dir = tempfile::tempdir().unwrap();
        let b = compile_broker(dir.path(), 6);
        let (run, _held) = whole_machine_run(&b);
        b.lease_set_quiet(run);
        assert!(landing_build(&b).is_err());
        assert!(b.take_shared(run).is_empty());
    }

    #[test]
    fn the_bound_on_keeping_landing_work_back_is_a_setting() {
        let wait = |text: &str| parse_resource_cfg(text).map(|c| c.exclusive_landing_wait_s);
        assert_eq!(wait(""), Ok(DEFAULT_EXCLUSIVE_LANDING_WAIT_S));
        assert_eq!(DEFAULT_EXCLUSIVE_LANDING_WAIT_S, 300);
        assert_eq!(wait("[order]\nexclusive_landing_wait_s = 0\n"), Ok(0));
        assert!(wait("[order]\nexclusive_landing_wait_s = -1\n").is_err());
    }

    #[test]
    fn ten_compiles_behind_a_waiting_exclusive_lease_all_name_it() {
        // 2026-11-16: an exclusive `mason run` with no task waited for #510's compile slot, and
        // every task behind it read "waiting for compile slot" with slots free.
        let dir = tempfile::tempdir().unwrap();
        let b = compile_broker(dir.path(), 6);
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let holder = queue_task(&b, 510, &one);
        let excl = b.lease_open(
            "interactive `starpipe heavy`",
            &BTreeMap::from([("exclusive".to_string(), 1)]),
        );
        b.lease_set_origin(excl, "starpipe in /work/star");
        assert!(matches!(b.lease_poll(excl), LeaseState::Waiting { .. }));
        for t in 1..=10 {
            queue_task(&b, t, &one);
        }
        let v = b.wait_view();
        assert_eq!(v.tasks.len(), 10, "{:?}", v.tasks.keys());
        for (t, w) in &v.tasks {
            assert_eq!(w.cause, "behind-exclusive", "#{t}: {}", w.sentence);
            let blocker = w.blocker.as_ref().expect("names the lease");
            assert!(blocker.lease && blocker.exclusive && !blocker.holding);
            assert_eq!(blocker.label, "starpipe heavy");
            assert_eq!(blocker.origin, "starpipe in /work/star");
            assert!(w.sentence.contains("exclusive request"), "{}", w.sentence);
            assert!(w.sentence.contains("starpipe heavy"), "{}", w.sentence);
            assert_eq!(w.holders.len(), 1);
            assert_eq!(w.holders[0].task, 510);
            assert_eq!(w.chain[0].party.as_ref().unwrap().label, "starpipe heavy");
            // The chain goes on: the lease waits for #510, which is running.
            assert_eq!(w.chain[1].party.as_ref().unwrap().task, 510);
            assert!(w.chain[1].sentence.is_empty());
        }
        let hold = v.hold.clone().expect("one queue-blocked summary");
        assert_eq!(hold.kind, "exclusive-request");
        assert_eq!(hold.waiting, 10);
        assert_eq!(hold.party.as_ref().unwrap().label, "starpipe heavy");
        assert_eq!(hold.holders[0].task, 510);
        assert!(hold.summary.contains("starpipe heavy"), "{}", hold.summary);
        assert!(
            hold.summary.contains("#510's compile slot"),
            "{}",
            hold.summary
        );
        assert!(
            hold.summary.contains("10 tasks wait behind it"),
            "{}",
            hold.summary
        );
        // The lease belongs to no task, and is listed with where it came from.
        assert_eq!(v.leases.len(), 1);
        assert_eq!(v.leases[0].needs, "exclusive");
        assert!(v.leases[0].lease && v.leases[0].origin.starts_with("starpipe"));

        // The holder goes: no row, chain or summary names it on the next snapshot.
        b.release(holder, Some(TaskId(510)));
        let v = b.wait_view();
        // Compare task ids, not a Debug string: that carries epoch-ms values, which can
        // contain "510" by chance.
        for (t, w) in &v.tasks {
            assert!(
                w.holders.iter().all(|p| p.task != 510),
                "#{t}: {:?}",
                w.holders
            );
            assert!(w.blocker.as_ref().is_none_or(|p| p.task != 510), "#{t}");
            assert!(
                w.chain
                    .iter()
                    .all(|l| l.party.as_ref().is_none_or(|p| p.task != 510)),
                "#{t}: {:?}",
                w.chain
            );
        }
        if let Some(h) = &v.hold {
            assert!(!h.tasks.contains(&510), "{:?}", h.tasks);
            assert!(h.holders.iter().all(|p| p.task != 510), "{:?}", h.holders);
            assert!(h.party.as_ref().is_none_or(|p| p.task != 510));
        }
        assert!(!v.hold.as_ref().is_some_and(|h| h.summary.contains("#510")));
    }

    #[test]
    fn a_gate_holding_most_waiting_work_is_the_queue_summary() {
        let dir = tempfile::tempdir().unwrap();
        let b = compile_broker_at(dir.path(), 6, 90);
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        // The first compile always starts; the CPU gate holds the ones after it.
        queue_task(&b, 500, &one);
        for t in 1..=5 {
            queue_task(&b, t, &one);
        }
        let v = b.wait_view();
        let hold = v.hold.clone().expect("the CPU gate holds the queue");
        assert_eq!(hold.kind, "gate");
        assert_eq!(hold.cause, "cpu");
        assert!(hold.summary.contains("CPU at 90%"), "{}", hold.summary);
        for w in v.tasks.values() {
            assert_eq!(w.cause, "cpu");
        }
    }

    pub(crate) fn runner_broker(dir: &Path, gha: u32, macos: u32, cpu_pct: u32) -> Arc<Broker> {
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), 3)]),
            pools: BTreeMap::from([("gha".to_string(), gha), ("gha-macos".to_string(), macos)]),
            ..Default::default()
        };
        Broker::new(
            dir.join("locks"),
            dir.join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(cpu_pct),
            &[],
        )
        .unwrap()
    }

    pub(crate) fn is_held(b: &Broker, id: u64) -> bool {
        held(b, id)
    }

    /// A request for one `gha` unit, queued as task `t`.
    pub(crate) fn queue_gha(b: &Broker, t: u64) -> u64 {
        queue_ranked(b, t, false, &BTreeMap::from([("gha".to_string(), 1)]))
    }

    fn held(b: &Broker, id: u64) -> bool {
        lock(&b.st).ledger.holds(id)
    }

    fn macos_run() -> BTreeMap<String, u32> {
        BTreeMap::from([("gha".to_string(), 1), ("gha-macos".to_string(), 1)])
    }

    #[test]
    fn the_scheduled_full_test_is_shown_at_debt_rank() {
        assert_eq!(gha_kind("scheduled full test"), "debt");
        assert_eq!(gha_kind("debt #1"), "debt");
    }

    #[test]
    fn gha_task_waiting_leaves_out_debts_and_the_scheduled_full_test() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 1, 1, 0);
        let uses = BTreeMap::from([("gha".to_string(), 1)]);
        let rank = |t: u64| Rank::new(false, 3, 2, t, t, false);
        let _hold = b
            .acquire(
                TaskId(9),
                "#9 holder",
                rank(9),
                Needs::of(&[("gha", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        {
            let mut st = lock(&b.st);
            for (t, label) in [(1u64, "debt #1"), (2, "scheduled full test")] {
                let id = st.ledger.submit(rank(t), needs_of(&uses, None), label, t);
                st.meta.insert(id, Meta::Task);
            }
        }
        assert_eq!(b.gha_waiting(), 2);
        assert_eq!(b.gha_task_waiting(), 0);
        queue_gha(&b, 3);
        assert_eq!(b.gha_task_waiting(), 1);
    }

    #[test]
    fn the_full_share_is_a_percent_kept_across_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 16, 4, 0);
        assert_eq!(b.gha_use().2, 50);
        assert!(b.set_limit(GHA_FULL_SHARE, 101).is_err());
        b.set_limit(GHA_FULL_SHARE, 30).unwrap();
        assert_eq!(b.gha_use().2, 30);
        assert_eq!(b.limit(GHA_FULL_SHARE), None);
        let b2 = runner_broker(dir.path(), 16, 4, 0);
        assert_eq!(b2.gha_use().2, 30);
    }

    #[test]
    fn the_runner_pools_exist_by_default_and_resources_toml_changes_them() {
        let dir = tempfile::tempdir().unwrap();
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &ResourceCfg::default(),
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        assert_eq!((b.limit("gha"), b.limit("gha-macos")), (Some(16), Some(4)));
        b.set_limit("gha-macos", 2).unwrap();
        assert_eq!(b.limit("gha-macos"), Some(2));
        let other = tempfile::tempdir().unwrap();
        let b = runner_broker(other.path(), 8, 1, 0);
        assert_eq!((b.limit("gha"), b.limit("gha-macos")), (Some(8), Some(1)));
    }

    #[test]
    fn the_third_macos_run_waits_and_says_why_then_starts_when_one_ends() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 16, 2, 0);
        let a = queue_task(&b, 701, &macos_run());
        let c = queue_task(&b, 705, &macos_run());
        let third = queue_task(&b, 690, &macos_run());
        assert!(held(&b, a) && held(&b, c) && !held(&b, third));
        let text = lock(&b.st)
            .ledger
            .waits_gated(0, None, None, None)
            .waits
            .get(&third)
            .map(|w| explain(w, 0))
            .expect("the third run waits");
        assert!(
            text.starts_with("waiting for a GitHub macOS runner: 2 of 2 in use (#701, #705)"),
            "{text}"
        );
        // The fake GitHub completes one of the first two.
        lock(&b.st).ledger.release(a);
        drop(b.pass(lock(&b.st)));
        assert!(held(&b, third));
    }

    #[test]
    fn a_remote_run_starts_while_the_cpu_and_the_heat_hold_a_local_compile() {
        let dir = tempfile::tempdir().unwrap();
        // CPU at 95% (limit 50) and a CPU held to 40% for heat.
        let b = runner_broker(dir.path(), 16, 4, 95);
        b.set_thermal(crate::thermal::FakeThermal::new(40), 80);
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let first = queue_task(&b, 1, &one);
        let second = queue_task(&b, 2, &one);
        let remote = queue_task(&b, 3, &macos_run());
        assert!(held(&b, first));
        assert!(
            !held(&b, second),
            "the local compile waits for the CPU and the heat"
        );
        assert!(held(&b, remote), "the remote run uses none of this machine");
    }

    #[test]
    fn an_owners_update_build_is_granted_before_a_waiting_task() {
        let dir = tempfile::tempdir().unwrap();
        let b = compile_broker(dir.path(), 1);
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let holder = queue_task(&b, 1, &one);
        let waiter = queue_task(&b, 2, &one);
        let update = b.lease_open_update("self-update build", true);
        assert!(held(&b, holder) && !held(&b, waiter) && !held(&b, update));
        lock(&b.st).ledger.release(holder);
        drop(b.pass(lock(&b.st)));
        assert!(held(&b, update), "the owner's update takes the freed slot");
        assert!(!held(&b, waiter));
    }

    #[test]
    fn an_automatic_update_build_waits_behind_task_work_until_it_is_promoted() {
        let dir = tempfile::tempdir().unwrap();
        let b = compile_broker(dir.path(), 1);
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let holder = queue_task(&b, 1, &one);
        let waiter = queue_task(&b, 2, &one);
        let low = b.lease_open_update("self-update build", false);
        lock(&b.st).ledger.release(holder);
        drop(b.pass(lock(&b.st)));
        assert!(held(&b, waiter) && !held(&b, low), "ranked last");
        // Past `update_wait_max` the build is reopened ahead of task work.
        lock(&b.st).ledger.release(waiter);
        let next = queue_task(&b, 3, &one);
        assert!(
            held(&b, next),
            "a task still goes before the low-ranked build"
        );
        b.lease_close(low);
        let _late = queue_task(&b, 4, &one);
        let high = b.lease_open_update("self-update build", true);
        lock(&b.st).ledger.release(next);
        drop(b.pass(lock(&b.st)));
        assert!(held(&b, high), "ahead of the task that was waiting");
        assert!(!held(&b, _late));
    }

    #[test]
    fn an_owners_update_build_passes_the_heat_hold_but_not_the_hard_ceiling() {
        let dir = tempfile::tempdir().unwrap();
        let b = compile_broker(dir.path(), 3);
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let thermal = crate::thermal::FakeThermal::new(100);
        b.set_thermal(thermal.clone(), 0);
        lock(&b.st).thermal_max = 97;
        let running = queue_task(&b, 1, &one);
        assert!(held(&b, running));
        // Die 98 °C, max 97: a task waits, the owner's update goes.
        thermal.set_die(98.0);
        let task = queue_task(&b, 2, &one);
        assert!(!held(&b, task), "the heat holds task work");
        let update = b.lease_open_update("self-update build", true);
        assert!(held(&b, update), "the owner's update passes the hold");
        b.lease_close(update);
        // Die 100 °C is over the 99 °C ceiling: it waits and says why.
        thermal.set_die(100.0);
        let update = b.lease_open_update("self-update build", true);
        assert!(!held(&b, update));
        match b.lease_poll(update) {
            LeaseState::Waiting { explain, .. } => {
                assert_eq!(explain, "update waits: die 100 °C over the 99 °C ceiling")
            }
            _ => panic!("it should be waiting"),
        }
        // Cooler again: it goes.
        thermal.set_die(98.0);
        drop(b.pass(lock(&b.st)));
        assert!(held(&b, update));
    }

    #[test]
    fn shrink_remote_to_shrinks_a_lease_hold_and_grants_the_freed_units_to_the_next_waiter() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 8, 2, 0);
        let eight = BTreeMap::from([("gha".to_string(), 8)]);
        let lease = queue_task(&b, 1, &eight);
        assert!(held(&b, lease));
        let waiter = queue_gha(&b, 2);
        assert!(!held(&b, waiter), "the pool is full");
        // GitHub still has 3 of the 8 jobs: the other 5 units go back, the waiter is granted.
        let cut = b.shrink_remote_to(lease, &BTreeMap::from([("gha".to_string(), 3)]));
        assert_eq!(cut, vec![("gha".to_string(), 8, 3)]);
        assert!(held(&b, waiter));
        assert_eq!(b.used("gha"), 4);
        // It never grows, and a pool it does not hold is not touched.
        let again = b.shrink_remote_to(
            lease,
            &BTreeMap::from([("gha".to_string(), 7), ("gha-macos".to_string(), 1)]),
        );
        assert!(again.is_empty());
        assert_eq!(b.used("gha"), 4);
        assert_eq!(b.used("gha-macos"), 0);
    }

    #[test]
    fn a_run_sharded_three_ways_holds_three_units_and_gives_them_all_back() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 16, 4, 0);
        let three = BTreeMap::from([("gha".to_string(), 3)]);
        let id = queue_task(&b, 9, &three);
        assert!(held(&b, id));
        let used = |b: &Broker| -> u32 {
            let snap = lock(&b.st).ledger.snapshot();
            snap.holders
                .iter()
                .filter_map(|h| h.needs.amounts.get("gha"))
                .sum()
        };
        assert_eq!(used(&b), 3);
        lock(&b.st).ledger.release(id);
        assert_eq!(used(&b), 0);
    }

    #[test]
    fn an_adopted_out_run_shows_under_the_checks_label_and_holds_the_pool() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 2, 1, 0);
        let record = dir.path().join("t1688r1-check-x0.remote");
        mason_step_host::registry::write_kv(
            &record,
            &[("sha", "abc".to_string()), ("collected", "0".to_string())],
        )
        .unwrap();
        let hold = crate::remote::RemoteHold {
            key: "t1688r1-check-x0".into(),
            label: "#1688 check (adopted: dispatched with no units held)".into(),
            units: BTreeMap::from([("gha".to_string(), 2)]),
            record: record.clone(),
            ..Default::default()
        };
        assert!(b.adopt_out_remote(&hold));
        assert!(!b.adopt_out_remote(&hold), "counted once");
        assert_eq!(
            b.holder_labels(),
            vec!["#1688 check (adopted: dispatched with no units held)".to_string()]
        );
        // With the pool full, a test step waits; it is granted only after the run ends.
        let waiting = queue_gha(&b, 9);
        assert!(!held(&b, waiting));
        mason_step_host::registry::write_kv(
            &record,
            &[("sha", "abc".to_string()), ("collected", "1".to_string())],
        )
        .unwrap();
        b.probe_remote_for_test();
        drop(b.pass(lock(&b.st)));
        assert!(held(&b, waiting));
    }

    /// A debt run still out after a restart counts against the `gha-debt` cap as its lease did,
    /// so a payment asking now waits for it instead of adding to it; a check's run does not.
    /// Only requests of task work are looked at for debt runs to stop: a waiting debt payment
    /// is not, and the free units are the pool's less what any holder keeps.
    #[test]
    fn runner_waiters_are_task_work_only_with_the_free_units() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 2, 1, 0);
        let first = queue_gha(&b, 1);
        let second = queue_gha(&b, 2);
        assert!(held(&b, first) && held(&b, second));
        let _debt = {
            let mut st = lock(&b.st);
            st.rank_seq += 1;
            let rank = Rank::new(false, 0, 0, 9, st.rank_seq, false).debt();
            let id = st.ledger.submit(
                rank,
                needs_of(&gha(1), None),
                "debt #9 (behind task work)",
                9,
            );
            st.meta.insert(id, Meta::Task);
            drop(b.pass(st));
            id
        };
        let waiting = queue_gha(&b, 3);
        assert!(!held(&b, waiting));
        let (waiters, free) = b.runner_waiters();
        assert_eq!(waiters.len(), 1, "{waiters:?}");
        assert_eq!(waiters[0].needs, gha(1));
        assert_eq!(free["gha"], 0);
    }

    #[test]
    fn an_adopted_debt_run_counts_against_the_debt_cap_and_a_check_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 16, 1, 0);
        let live = |name: &str| {
            let record = dir.path().join(format!("{name}.remote"));
            mason_step_host::registry::write_kv(
                &record,
                &[("sha", "abc".to_string()), ("collected", "0".to_string())],
            )
            .unwrap();
            record
        };
        let hold = |name: &str, kind: &str, n: u32| crate::remote::RemoteHold {
            key: name.into(),
            label: name.into(),
            units: BTreeMap::from([("gha".to_string(), n)]),
            record: live(name),
            kind: kind.into(),
            ..Default::default()
        };
        let debt = hold("debt7-u-x", "debt", 4);
        let check = hold("t5r1-check-x0", "check", 2);
        b.adopt_remote(&[debt.clone(), check.clone()]);
        assert_eq!(
            b.lease_units_of_adopted(&debt.record),
            BTreeMap::from([("gha".to_string(), 4), ("gha-debt".to_string(), 4)])
        );
        assert_eq!(b.lease_units_of_adopted(&check.record), gha(2));
        // The cap is full: a payment waits though the pool has room, a test step does not.
        b.set_pool_units(mason_scheduler::GHA_DEBT, 4);
        let pay = {
            let mut st = lock(&b.st);
            st.rank_seq += 1;
            let rank = Rank::new(false, 0, 0, 9, st.rank_seq, false).debt();
            let both = Needs::of(&[("gha", 4), (mason_scheduler::GHA_DEBT, 4)]);
            let id = st.ledger.submit(rank, both, "debt #9", 9);
            st.meta.insert(id, Meta::Task);
            drop(b.pass(st));
            id
        };
        let step = queue_gha(&b, 10);
        assert!(held(&b, step));
        assert!(!held(&b, pay), "the adopted debt run holds the whole cap");
        // A run the reconcile finds that is a debt's is counted against the cap too.
        let found = hold("ledger3-u-y~ledger", "debt", 1);
        assert!(b.adopt_out_remote(&found));
        assert_eq!(
            b.lease_units_of_adopted(&found.record)
                .get("gha-debt")
                .copied(),
            Some(1)
        );
    }

    #[test]
    fn after_a_restart_the_units_of_a_run_still_out_count_as_held() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 16, 1, 0);
        let record = dir.path().join("t1.remote");
        mason_step_host::registry::write_kv(
            &record,
            &[("sha", "abc".to_string()), ("collected", "0".to_string())],
        )
        .unwrap();
        b.adopt_remote(&[crate::remote::RemoteHold {
            key: "task 5".into(),
            label: "#5".into(),
            units: BTreeMap::from([("gha".to_string(), 1), ("gha-macos".to_string(), 1)]),
            record: record.clone(),
            ..Default::default()
        }]);
        // The only macOS unit is held, so the next macOS run waits.
        let next = queue_task(&b, 6, &macos_run());
        assert!(!held(&b, next));
        // Its own step asking again takes the adopted units over, so it is not counted twice.
        let other = queue_task(&b, 7, &macos_run());
        assert!(!held(&b, other));
        assert!(b.take_over_remote("task 5"));
        drop(b.pass(lock(&b.st)));
        assert!(held(&b, next));
        // A run whose record says it ended gives its units back at the next probe.
        let b2 = runner_broker(dir.path(), 16, 1, 0);
        b2.adopt_remote(&[crate::remote::RemoteHold {
            key: "task 8".into(),
            label: "#8".into(),
            units: macos_run(),
            record: record.clone(),
            ..Default::default()
        }]);
        assert!(!held(&b2, queue_task(&b2, 9, &macos_run())));
        mason_step_host::registry::write_kv(
            &record,
            &[("sha", "abc".to_string()), ("collected", "1".to_string())],
        )
        .unwrap();
        assert!(crate::remote::record_ended(&record));
    }

    fn gha(n: u32) -> BTreeMap<String, u32> {
        BTreeMap::from([("gha".to_string(), n)])
    }

    /// A request with a given rank, queued like a task's.
    fn queue_ranked(b: &Broker, t: u64, landing: bool, uses: &BTreeMap<String, u32>) -> u64 {
        let mut st = lock(&b.st);
        st.rank_seq += 1;
        let mut rank = Rank::new(false, 3, 0, t, st.rank_seq, false);
        if landing {
            rank = rank.landing();
        }
        let id = st
            .ledger
            .submit(rank, needs_of(uses, None), &format!("#{t}"), t);
        st.meta.insert(id, Meta::Task);
        st.by_task.insert(TaskId(t), id);
        drop(b.pass(st));
        id
    }

    /// Ask for runner units on a thread; the lease is sent back once granted.
    fn ask_on_thread(
        b: &Arc<Broker>,
        name: &'static str,
        task: u64,
        rank: Rank,
        tx: std::sync::mpsc::Sender<(&'static str, Lease)>,
    ) {
        let b = b.clone();
        std::thread::spawn(move || {
            let lease = b
                .acquire(
                    TaskId(task),
                    name,
                    rank,
                    Needs::of(&[("gha", 1)]),
                    &|| true,
                    &mut |_| {},
                )
                .unwrap();
            let _ = tx.send((name, lease));
        });
    }

    fn wait_for_waiting(b: &Broker, n: usize) {
        let began = Instant::now();
        while b.gha_waiting() < n {
            assert!(began.elapsed().as_secs() < 60, "{n} never queued");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn hop_target(task: u64) -> HopTarget {
        HopTarget {
            project: "p".into(),
            task: Some(TaskId(task)),
            suite: Arc::new(mason_testing::Suite::new(
                "cargo-workspace",
                "cargo test",
                mason_testing::ParserKind::Regex,
            )),
        }
    }

    /// Ask for a runner unit as a suite step would (#1956); the lease comes back once granted.
    fn ask_hopping(
        b: &Arc<Broker>,
        name: &'static str,
        task: u64,
        tx: std::sync::mpsc::Sender<(&'static str, Lease)>,
    ) {
        let b = b.clone();
        std::thread::spawn(move || {
            let lease = b
                .acquire_hopping(
                    TaskId(task),
                    name,
                    Rank::new(false, 3, 2, task, task, false),
                    Needs::of(&[("gha", 1)]).flexible(),
                    &|| true,
                    &mut |_| {},
                    false,
                    None,
                    hop_target(task),
                )
                .unwrap();
            let _ = tx.send((name, lease));
        });
    }

    fn node_unit() -> BTreeMap<String, u32> {
        BTreeMap::from([("node:n".to_string(), 1)])
    }

    /// #1956: with 3 steps waiting for a full runner pool and 2 free units on a node, the first
    /// two in rank order are re-opened for the node's unit, keep their place, and are granted it;
    /// the third goes on waiting for GitHub. A request already granted cannot be moved.
    #[test]
    fn waiting_runner_requests_move_to_a_node_in_rank_order() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 1, 1, 0);
        b.set_pool_units("node:n", 2);
        let held = queue_gha(&b, 100);
        let (tx, rx) = std::sync::mpsc::channel();
        for (name, t) in [("a", 1), ("b", 2), ("c", 3)] {
            ask_hopping(&b, name, t, tx.clone());
            wait_for_waiting(&b, t as usize);
        }
        let order: Vec<u64> = b
            .hop_candidates()
            .iter()
            .map(|c| c.target.task.unwrap().0)
            .collect();
        assert_eq!(order, vec![1, 2, 3], "rank order");
        // The node frees: two units, so two move.
        let mut moved = vec![];
        for c in b.hop_candidates() {
            if moved.len() < 2 {
                assert!(b.retarget_to_node(c.id, node_unit()).is_some());
                moved.push(c.target.task.unwrap().0);
            }
        }
        assert_eq!(moved, vec![1, 2]);
        let mut got = vec![];
        for _ in 0..2 {
            let (name, lease) = rx.recv_timeout(Duration::from_secs(30)).unwrap();
            assert_eq!(
                lease.node().as_deref(),
                Some("n"),
                "{name} holds the node's unit"
            );
            assert!(lease.units().is_empty(), "{name} holds no runner unit");
            got.push((name, lease));
        }
        assert_eq!(b.hop_candidates().len(), 1, "c still waits for GitHub");
        // Granted requests are no longer candidates and cannot be retargeted.
        assert!(b.retarget_to_node(1, node_unit()).is_none());
        b.release_for_test(held, TaskId(100));
        let (name, lease) = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        assert_eq!(name, "c");
        assert!(lease.node().is_none() && !lease.units().is_empty());
    }

    #[test]
    fn a_giver_says_whether_its_lease_holds_a_slot_of_this_machine() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 1, 1, 0);
        let take = |id: u64, needs: Needs| {
            b.acquire(
                TaskId(id),
                "step",
                Rank::new(false, 3, 2, id, id, false),
                needs,
                &|| true,
                &mut |_| {},
            )
            .unwrap()
        };
        let here = take(1, Needs::of(&[("compile", 1)]));
        let runner = take(2, Needs::of(&[("gha", 1)]));
        assert!(here.giver().holds_local_slot());
        assert!(!runner.giver().holds_local_slot());
        let giver = here.giver();
        drop(here);
        assert!(!giver.holds_local_slot(), "given back");
    }

    /// A check that gave its unit back and asks again keeps its rank (#1273): it goes behind a
    /// more urgent request and before a task that started after it, whenever it asks.
    #[test]
    fn a_runner_request_made_again_keeps_its_rank() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 1, 1, 0);
        let check_rank = |id: u64| Rank::new(false, 3, 2, id, id, false).check();
        let first = b
            .acquire(
                TaskId(1),
                "#1 check",
                check_rank(1),
                Needs::of(&[("gha", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let giver = first.giver();
        giver.shrink(&gha(1));
        assert!(!giver.is_held());
        // The freed unit is taken, so everything after this queues.
        let blocker = b
            .acquire(
                TaskId(9),
                "#9 blocker",
                Rank::new(false, 3, 2, 9, 9, false),
                Needs::of(&[("gha", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        std::thread::sleep(Duration::from_millis(3));
        let (tx, rx) = std::sync::mpsc::channel();
        // An urgent test step.
        ask_on_thread(
            &b,
            "test step",
            2,
            Rank::new(false, 1, 0, 0, 2, false),
            tx.clone(),
        );
        wait_for_waiting(&b, 1);
        ask_on_thread(&b, "later check", 3, check_rank(3), tx.clone());
        wait_for_waiting(&b, 2);
        let g = giver.clone();
        let again_tx = tx.clone();
        std::thread::spawn(move || {
            let lease = g.ask_again(gha(1), &|| true, &mut |_| {}).unwrap();
            let _ = again_tx.send(("again", lease));
        });
        wait_for_waiting(&b, 3);
        let mut order = vec![];
        drop(blocker);
        for _ in 0..3 {
            let (name, lease) = rx.recv_timeout(Duration::from_secs(60)).unwrap();
            order.push(name);
            // One unit: the next in line is granted when this one is dropped.
            drop(lease);
        }
        assert_eq!(order, ["test step", "again", "later check"]);
        drop(first);
    }

    /// A debt payment holds its `gha` units against the `gha-debt` cap: units it gives back
    /// free the cap, and asking again takes the cap's share again, so a second debt that took
    /// the freed share makes it wait.
    #[test]
    fn a_debt_asking_again_asks_the_debt_cap_again_and_gives_it_back_with_its_units() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 8, 1, 0);
        b.set_pool_units(mason_scheduler::GHA_DEBT, 4);
        let debt_rank = |id: u64| Rank::new(false, 0, 0, id, id, false).debt();
        let both = |n: u32| Needs::of(&[("gha", n), (mason_scheduler::GHA_DEBT, n)]);
        let a = b
            .acquire(
                TaskId(1),
                "debt a",
                debt_rank(1),
                both(4),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let giver = a.giver();
        giver.shrink(&gha(4));
        assert!(!giver.is_held(), "the cap's share goes back with the units");
        let second = b
            .acquire(
                TaskId(2),
                "debt b",
                debt_rank(2),
                both(4),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let g = giver.clone();
        std::thread::spawn(move || {
            let lease = g.ask_again(gha(1), &|| true, &mut |_| {}).unwrap();
            let _ = tx.send(lease);
        });
        wait_for_waiting(&b, 1);
        assert!(rx.try_recv().is_err(), "the cap is full: the rerun waits");
        drop(second);
        let again = rx.recv_timeout(Duration::from_secs(60)).unwrap();
        assert_eq!(again.units(), gha(1));
    }

    /// A repay task's run is task work: it asks for `gha` units only, so a full `gha-debt` pool
    /// (other debt runs at the cap) does not keep it waiting (#3233).
    #[test]
    fn a_repay_lease_is_not_counted_against_the_debt_cap() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 8, 1, 0);
        b.set_pool_units(mason_scheduler::GHA_DEBT, 4);
        let debt_rank = Rank::new(false, 0, 0, 1, 1, false).debt();
        let maintenance = b
            .acquire(
                TaskId(1),
                "debt run",
                debt_rank,
                Needs::of(&[("gha", 1), (mason_scheduler::GHA_DEBT, 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        // A maintenance debt asking for the whole cap waits behind the one unit held.
        let (tx, rx) = std::sync::mpsc::channel();
        {
            let b = b.clone();
            std::thread::spawn(move || {
                let lease = b
                    .acquire(
                        TaskId(2),
                        "debt run 2",
                        Rank::new(false, 0, 0, 2, 2, false).debt(),
                        Needs::of(&[("gha", 4), (mason_scheduler::GHA_DEBT, 4)]),
                        &|| true,
                        &mut |_| {},
                    )
                    .unwrap();
                let _ = tx.send(lease);
            });
        }
        wait_for_waiting(&b, 1);
        assert!(
            rx.try_recv().is_err(),
            "the maintenance run waits on the cap"
        );
        // The repay task's 4-unit request, at a task's rank, is granted at once.
        let repay = b
            .acquire(
                TaskId(3),
                "repay #9",
                Rank::new(false, 0, 0, 3, 3, false),
                Needs::of(&[("gha", 4)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(repay.units(), gha(4));
        drop(repay);
        drop(maintenance);
    }

    #[test]
    fn a_landing_lint_gets_the_next_runner_unit_before_a_debt_payment_that_came_first() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 2, 1, 0);
        let debt_run = queue_ranked(&b, 1, false, &gha(1));
        let check = queue_ranked(&b, 2, false, &gha(1));
        assert!(held(&b, debt_run) && held(&b, check));
        // A new debt payment queues first, then the landing lint.
        let debt = queue_ranked(&b, 3, false, &gha(1));
        let lint = queue_ranked(&b, 4, true, &gha(1));
        assert!(!held(&b, debt) && !held(&b, lint));
        lock(&b.st).ledger.release(debt_run);
        drop(b.pass(lock(&b.st)));
        assert!(held(&b, lint), "the landing lint takes the unit that freed");
        assert!(!held(&b, debt), "the debt payment waits");
    }

    /// A task's (not a landing's) request for `n` gha units, granted at once or `Err`.
    fn try_work(b: &Arc<Broker>, t: u64, n: u32) -> Result<Lease, Cancelled> {
        let rank = Rank::new(false, 3, 0, t, t, false);
        b.try_acquire_beside(
            TaskId(t),
            &format!("#{t} check"),
            rank,
            Needs::of(&[("gha", n)]),
        )
    }

    fn try_landing(b: &Arc<Broker>, t: u64, n: u32) -> Result<Lease, Cancelled> {
        let rank = Rank::new(false, 3, 0, t, t, false).landing();
        b.try_acquire_beside(
            TaskId(t),
            &format!("batch #{t}"),
            rank,
            Needs::of(&[("gha", n)]),
        )
    }

    #[test]
    fn work_never_holds_the_units_kept_for_landing_and_a_landing_run_takes_them() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 4, 1, 0);
        b.set_landing_units(1);
        let w1 = try_work(&b, 1, 1).unwrap();
        let w2 = try_work(&b, 2, 1).unwrap();
        let w3 = try_work(&b, 3, 1).unwrap();
        assert!(
            try_work(&b, 4, 1).is_err(),
            "the last unit is kept for landing"
        );
        assert_eq!(w1.units(), gha(1));
        let landing = try_landing(&b, 5, 1).unwrap();
        assert_eq!(landing.units(), gha(1), "a landing run asks for gha alone");
        assert_eq!(lock(&b.st).ledger.snapshot().used.get("gha"), Some(&4));
        drop((w2, w3));
        // With work back to one unit, it may take up to its cap again.
        let _again = try_work(&b, 6, 1).unwrap();
        drop((w1, landing));
    }

    #[test]
    fn with_no_units_kept_for_landing_work_takes_the_whole_pool() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 4, 1, 0);
        b.set_landing_units(0);
        let held: Vec<Lease> = (1..=4).map(|t| try_work(&b, t, 1).unwrap()).collect();
        assert!(try_work(&b, 5, 1).is_err(), "the pool is full");
        assert!(
            !lock(&b.st)
                .ledger
                .snapshot()
                .holders
                .iter()
                .any(|h| h.needs.amounts.contains_key(GHA_WORK)),
            "no request asks for the work pool"
        );
        drop(held);
    }

    #[test]
    fn a_debt_counts_against_the_debt_cap_and_the_work_pool() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 8, 1, 0);
        b.set_landing_units(2);
        b.set_pool_units(mason_scheduler::GHA_DEBT, 4);
        let rank = Rank::new(false, 0, 0, 1, 1, false).debt();
        let both = Needs::of(&[("gha", 3), (mason_scheduler::GHA_DEBT, 3)]);
        let debt = b
            .try_acquire_beside(TaskId(1), "debt #1", rank, both)
            .unwrap();
        let used = lock(&b.st).ledger.snapshot().used;
        assert_eq!(used.get("gha"), Some(&3));
        assert_eq!(used.get(mason_scheduler::GHA_DEBT), Some(&3));
        assert_eq!(used.get(GHA_WORK), Some(&3));
        // The work pool is 8 - 2 = 6: three more fit, a fourth does not.
        let _w = try_work(&b, 2, 3).unwrap();
        assert!(try_work(&b, 3, 1).is_err());
        drop(debt);
        assert!(try_work(&b, 3, 1).is_ok(), "the debt gave its share back");
    }

    #[test]
    fn a_task_run_holds_no_debt_share_and_an_ad_hoc_run_still_ranks_after_test_steps() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 8, 1, 0);
        b.set_landing_units(0);
        b.set_pool_units(mason_scheduler::GHA_DEBT, 2);
        let step = Rank::new(false, 0, 0, 1, 1, false);
        let ad_hoc = Rank::new(false, 0, 0, 1, 2, false).after_tests().check();
        assert!(!ad_hoc.is_debt(), "task work is no debt payment");
        assert!(step < ad_hoc, "it still goes after test steps");
        let lease = b
            .try_acquire_beside(TaskId(1), "t1 test", step, Needs::of(&[("gha", 8)]))
            .unwrap();
        let used = lock(&b.st).ledger.snapshot().used;
        assert_eq!(used.get("gha"), Some(&8));
        assert_eq!(used.get(mason_scheduler::GHA_DEBT), None);
        let giver = lease.giver();
        assert_eq!(
            giver
                .with_debt_cap(&BTreeMap::from([("gha".to_string(), 8)]))
                .get("gha-debt"),
            None
        );
        drop(lease);
        let lease = b
            .try_acquire_beside(TaskId(2), "t2 ad hoc", ad_hoc, Needs::of(&[("gha", 8)]))
            .unwrap();
        let used = lock(&b.st).ledger.snapshot().used;
        assert_eq!(used.get(mason_scheduler::GHA_DEBT), None);
        drop(lease);
    }

    #[test]
    fn units_held_only_for_the_debt_share_do_not_defer_the_full_test() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 20, 1, 0);
        b.set_pool_units(mason_scheduler::GHA_DEBT, 20);
        let debt = Rank::new(false, 0, 0, 1, 1, false).debt();
        let lease = b
            .try_acquire_beside(TaskId(1), "debt", debt, Needs::of(&[("gha", 14)]))
            .unwrap();
        assert_eq!(b.gha_use().0, 14);
        let (used, limit, share) = b.gha_use_for_full();
        assert_eq!(used, 0);
        assert!(crate::ci_schedule::full_start_deferred(used, limit, share, 0).is_none());
        drop(lease);
    }

    #[test]
    fn a_debt_share_is_clamped_to_the_pool() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 16, 1, 0);
        b.set_pool_units(mason_scheduler::GHA_DEBT, 2);
        let debt = Rank::new(false, 0, 0, 1, 1, false).debt();
        let lease = b
            .try_acquire_beside(TaskId(1), "debt", debt, Needs::of(&[("gha", 2)]))
            .unwrap();
        let giver = lease.giver();
        let capped = giver.with_debt_cap(&BTreeMap::from([("gha".to_string(), 8)]));
        assert_eq!(capped.get("gha-debt"), Some(&2));
    }

    #[test]
    fn a_debt_request_before_any_payment_finds_the_pool() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 16, 1, 0);
        let debt = Rank::new(false, 0, 0, 1, 1, false).debt();
        let two = BTreeMap::from([("gha".to_string(), 2)]);
        let lease = b
            .try_acquire_beside(TaskId(1), "debt", debt, Needs::of(&[("gha", 4)]))
            .unwrap();
        let giver = lease.giver();
        giver.shrink(&two);
        // Not alive: a request that has to wait is withdrawn rather than waited out.
        let again = giver.ask_again(two, &|| false, &mut |_| {});
        assert!(again.is_ok(), "it is granted at once");
        assert_eq!(
            b.limit(mason_scheduler::GHA_DEBT),
            Some(DEFAULT_DEBT_CAP_UNITS)
        );
        assert_eq!(b.wait_alerts(0), vec![]);
        // A request that names the pool itself declares it too.
        let other = tempfile::tempdir().unwrap();
        let fresh = runner_broker(other.path(), 16, 1, 0);
        let both = Needs::of(&[("gha", 1), (mason_scheduler::GHA_DEBT, 1)]);
        assert!(fresh
            .try_acquire_beside(TaskId(2), "debt", debt, both)
            .is_ok());
        // A resource that is no built-in pool is still never granted, and says so.
        // (`lease_open` would declare the name itself.)
        let id = queue_ranked(&b, 3, false, &BTreeMap::from([("widget".to_string(), 1)]));
        assert!(!held(&b, id));
        let alerts = b.wait_alerts(0);
        assert_eq!(alerts.len(), 1, "{alerts:?}");
        assert!(alerts[0].never && alerts[0].resource == "widget");
    }

    #[test]
    fn an_adopted_debt_run_larger_than_the_pool_is_clamped() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 16, 1, 0);
        b.set_pool_units(mason_scheduler::GHA_DEBT, 2);
        let record = dir.path().join("debt9.remote");
        mason_step_host::registry::write_kv(
            &record,
            &[("sha", "abc".to_string()), ("collected", "0".to_string())],
        )
        .unwrap();
        let h = crate::remote::RemoteHold {
            key: "debt9-u-x".into(),
            label: "debt9-u-x".into(),
            units: BTreeMap::from([("gha".to_string(), 8)]),
            record,
            kind: "debt".into(),
            ..Default::default()
        };
        b.adopt_remote(std::slice::from_ref(&h));
        assert_eq!(
            b.lease_units_of_adopted(&h.record).get("gha-debt"),
            Some(&2)
        );
    }

    #[test]
    fn a_release_built_here_is_next_ahead_of_a_landing() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 1, 1, 0);
        let all = BTreeMap::from([("compile".to_string(), 3)]);
        let holder = b.lease_open("holder", &all);
        assert!(held(&b, holder));
        let landing = queue_ranked(&b, 1, true, &all);
        let release = b.lease_open_release("release djukebox v1-1 macOS App", &all);
        assert!(!held(&b, landing) && !held(&b, release));
        b.lease_close(holder);
        let _ = b.lease_poll(release);
        assert!(held(&b, release) && !held(&b, landing));
    }

    #[test]
    fn a_promoted_lease_goes_ahead_of_task_work() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 1, 1, 0);
        b.set_landing_units(0);
        let one = BTreeMap::from([("gha".to_string(), 1)]);
        let holder = queue_gha(&b, 1);
        assert!(held(&b, holder));
        // A map lease, then a task of the highest priority and the oldest start, then a landing.
        let map = b.lease_open_as(
            "coverage map",
            &one,
            Some(Standing {
                steps_remaining: 100,
                priority: 3,
                started_at: 1,
                ..Default::default()
            }),
        );
        let task = {
            let mut st = lock(&b.st);
            st.rank_seq += 1;
            let rank = Rank::new(false, 0, 9, 0, st.rank_seq, false);
            let id = st.ledger.submit(rank, needs_of(&one, None), "#9", 0);
            st.meta.insert(id, Meta::Task);
            st.by_task.insert(TaskId(9), id);
            drop(b.pass(st));
            id
        };
        let landing = queue_ranked(&b, 3, true, &one);
        assert!(b.lease_promote(map), "a waiting lease is promoted");
        assert!(!b.lease_promote(holder), "a held lease is not");
        assert!(!b.lease_promote(u64::MAX), "nor an unknown one");
        b.lease_close(holder);
        assert!(held(&b, landing), "a landing keeps its place ahead");
        b.lease_close(landing);
        assert!(held(&b, map), "the promoted map goes ahead of task work");
        assert!(!held(&b, task));
    }

    #[test]
    fn changing_the_gha_limit_resizes_the_work_pool() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 4, 1, 0);
        b.set_landing_units(1);
        let cap = |b: &Broker| lock(&b.st).ledger.capacity(GHA_WORK).map(|c| c.units);
        assert_eq!(cap(&b), Some(3));
        b.set_limit("gha", 8).unwrap();
        assert_eq!(cap(&b), Some(7));
        b.set_limit("gha", 1).unwrap();
        assert_eq!(cap(&b), Some(1), "never below one");
        b.set_landing_units(0);
        assert_eq!(cap(&b), Some(1), "none kept: the whole pool");
        b.set_limit("gha", 6).unwrap();
        b.set_landing_units(2);
        assert_eq!(cap(&b), Some(4));
    }

    #[test]
    fn adopted_work_above_the_work_pool_blocks_new_work_without_panicking() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 4, 1, 0);
        b.set_landing_units(2);
        let live = |name: &str| {
            let record = dir.path().join(format!("{name}.remote"));
            mason_step_host::registry::write_kv(
                &record,
                &[("sha", "abc".to_string()), ("collected", "0".to_string())],
            )
            .unwrap();
            record
        };
        let hold = |name: &str, kind: &str, n: u32| crate::remote::RemoteHold {
            key: name.into(),
            label: name.into(),
            units: gha(n),
            record: live(name),
            kind: kind.into(),
            ..Default::default()
        };
        // The work pool is 2; adopted work of 3 is already out.
        let check = hold("t5r1-check-x0", "check", 3);
        b.adopt_remote(std::slice::from_ref(&check));
        let held = b.lease_units_of_adopted(&check.record);
        assert_eq!(held.get(GHA_WORK), Some(&2), "clamped to the pool");
        assert!(try_work(&b, 1, 1).is_err(), "the work pool is full");
        let landing = try_landing(&b, 2, 1).unwrap();
        drop(landing);
        let id = lock(&b.st)
            .meta
            .iter()
            .find_map(|(id, m)| {
                matches!(m, Meta::Remote { record, .. } if *record == check.record).then_some(*id)
            })
            .unwrap();
        lock(&b.st).ledger.release(id);
        drop(b.pass(lock(&b.st)));
        assert!(
            try_work(&b, 3, 1).is_ok(),
            "granted once the adopted work ends"
        );
    }

    #[test]
    fn a_work_request_giving_units_back_and_asking_again_keeps_the_work_pool_straight() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 4, 1, 0);
        b.set_landing_units(1);
        let a = try_work(&b, 1, 3).unwrap();
        let giver = a.giver();
        giver.shrink(&gha(3));
        assert!(!giver.is_held(), "the work share goes back with the units");
        let _other = try_work(&b, 2, 3).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let g = giver.clone();
        std::thread::spawn(move || {
            let lease = g.ask_again(gha(1), &|| true, &mut |_| {}).unwrap();
            let _ = tx.send(lease);
        });
        wait_for_waiting(&b, 1);
        assert!(
            rx.try_recv().is_err(),
            "the work pool is full: the rerun waits"
        );
        drop(_other);
        let again = rx.recv_timeout(Duration::from_secs(60)).unwrap();
        assert_eq!(again.units(), gha(1));
    }

    /// A hold of `n` gha units whose record says GitHub has (or has not) picked the run up.
    fn restart_hold(
        dir: &std::path::Path,
        name: &str,
        n: u32,
        queued: bool,
    ) -> crate::remote::RemoteHold {
        let record = dir.join(format!("{name}.remote"));
        let mut kv = vec![("sha", "abc".to_string()), ("collected", "0".to_string())];
        if !queued {
            kv.push(("picked_ms", "5".to_string()));
        }
        mason_step_host::registry::write_kv(&record, &kv).unwrap();
        crate::remote::RemoteHold {
            key: name.into(),
            label: name.into(),
            units: gha(n),
            record,
            queued,
            ..Default::default()
        }
    }

    #[test]
    fn adopted_queued_runs_beyond_the_cap_wait_and_running_ones_are_counted_first() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 4, 1, 0);
        let holds = [
            restart_hold(dir.path(), "q1", 3, true),
            restart_hold(dir.path(), "r1", 3, false),
            restart_hold(dir.path(), "q2", 2, true),
        ];
        assert!(crate::remote::record_queued(&holds[0].record));
        assert!(!crate::remote::record_queued(&holds[1].record));
        b.adopt_remote(&holds);
        // The running run is counted; q1 (3) does not fit with it; q2 (2) does not either.
        assert_eq!(b.used(GHA), 3);
        let waiting: Vec<String> = b.adopt_waiting().into_iter().map(|h| h.key).collect();
        assert_eq!(waiting, vec!["q1", "q2"]);
        // The reaper still sees the waiting ones.
        assert_eq!(b.adopted_remote().len(), 3);
        // The reconcile does not count them behind the cap's back.
        assert!(!b.adopt_out_remote(&holds[0]));
        // The running one ends: the first waiting run now fits, the second still does not.
        mason_step_host::registry::write_kv(
            &holds[1].record,
            &[("sha", "abc".to_string()), ("collected", "1".to_string())],
        )
        .unwrap();
        b.probe_remote_for_test();
        assert_eq!(b.used(GHA), 3);
        assert_eq!(b.adopt_waiting().len(), 1);
    }

    #[test]
    fn running_adopted_runs_over_the_cap_are_all_counted() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 4, 1, 0);
        b.adopt_remote(&[
            restart_hold(dir.path(), "a", 3, false),
            restart_hold(dir.path(), "b", 3, false),
        ]);
        assert_eq!(b.used(GHA), 6);
        assert!(b.adopt_waiting().is_empty());
    }

    #[test]
    fn a_landing_request_is_not_held_behind_adopted_queued_runs() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 4, 1, 0);
        let big = restart_hold(dir.path(), "q1", 4, true);
        let small = restart_hold(dir.path(), "q2", 1, true);
        b.adopt_remote(std::slice::from_ref(&big));
        assert_eq!(b.used(GHA), 4, "fits the cap, so counted");
        lock(&b.st).adopt_waiting.push(small);
        let landing = queue_ranked(&b, 9, true, &gha(1));
        assert!(!held(&b, landing), "the cap is full of the queued run");
        // The waiting one is not promoted while a landing waits for the pool.
        {
            let mut st = lock(&b.st);
            let id = st
                .meta
                .iter()
                .find_map(|(id, m)| matches!(m, Meta::Remote { .. }).then_some(*id))
                .unwrap();
            st.ledger.release(id);
        }
        lock(&b.st).meta.clear();
        b.probe_remote_for_test();
        drop(b.pass(lock(&b.st)));
        assert!(held(&b, landing));
        assert_eq!(
            b.adopt_waiting().len(),
            1,
            "still waiting behind the landing"
        );
    }

    #[test]
    fn a_landing_request_gets_the_next_runner_unit_before_task_steps_that_queued_first() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 2, 1, 0);
        // Other workflows' jobs and a running task step fill the pool.
        b.set_other_jobs(OtherJobs {
            gha_running: 1,
            label: "other workflow: 1 job".into(),
            ..Default::default()
        });
        let running = queue_ranked(&b, 1, false, &gha(1));
        assert!(held(&b, running));
        // Test steps of older tasks queue first; the landing round queues last.
        let waiting: Vec<u64> = (2..=4)
            .map(|t| queue_ranked(&b, t, false, &gha(1)))
            .collect();
        let landing = queue_ranked(&b, 9, true, &gha(1));
        assert!(waiting.iter().all(|id| !held(&b, *id)) && !held(&b, landing));
        // The next unit to come free goes to the landing round.
        lock(&b.st).ledger.release(running);
        drop(b.pass(lock(&b.st)));
        assert!(held(&b, landing), "the landing round takes the freed unit");
        assert!(waiting.iter().all(|id| !held(&b, *id)));
        // When the other workflows' job ends, the next unit goes to the oldest task step.
        b.set_other_jobs(OtherJobs::default());
        assert!(held(&b, waiting[0]));
        assert!(!held(&b, waiting[1]));
    }

    #[test]
    fn other_workflows_jobs_and_the_ceiling_limit_what_mason_can_take() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 16, 4, 0);
        b.set_limit("gha_ceiling", 4).unwrap();
        b.set_other_jobs(OtherJobs {
            gha_running: 3,
            label: "develop CI: 3 jobs".into(),
            ..Default::default()
        });
        let first = queue_ranked(&b, 1, false, &gha(1));
        let second = queue_ranked(&b, 2, false, &gha(1));
        assert!(held(&b, first), "one unit is left under the ceiling");
        assert!(!held(&b, second));
        let view = Broker::gha_view(&lock(&b.st));
        assert_eq!(
            (
                view["mason"].as_u64(),
                view["other"].as_u64(),
                view["ceiling"].as_u64()
            ),
            (Some(1), Some(3), Some(4))
        );
        // The other workflow's jobs finish.
        b.set_other_jobs(OtherJobs::default());
        assert!(held(&b, second));
        // The ceiling caps MASON at 4 units with no other jobs: first and
        // second are two, so 3 and 4 fill it and a fifth must wait.
        let rest: Vec<u64> = (3..=4)
            .map(|t| queue_ranked(&b, t, false, &gha(1)))
            .collect();
        assert!(rest.iter().all(|id| held(&b, *id)), "MASON can take all 4");
        assert!(
            !held(&b, queue_ranked(&b, 5, false, &gha(1))),
            "a fifth job waits at the ceiling"
        );
        assert!(!held(&b, queue_ranked(&b, 6, false, &gha(1))));
    }

    /// #1025: a hold that cleared a moment ago still counts as held until the settle time has
    /// passed; the test drives the clock by hand.
    #[test]
    fn a_hold_counts_until_it_has_been_clear_for_the_settle_time() {
        let seen = (100_000u64, "held for heat (die 99 °C)".to_string());
        let settle = 30_000;
        let held =
            settled_hold(Some(&seen), 101_000, settle).expect("one reading clear is not enough");
        assert!(held.contains("held for heat"), "{held}");
        assert!(settled_hold(Some(&seen), 129_999, settle).is_some());
        assert_eq!(settled_hold(Some(&seen), 130_000, settle), None);
        assert_eq!(settled_hold(None, 1, settle), None);
        assert_eq!(settled_hold(Some(&seen), 100_001, 0), None);
    }

    /// #1025: `try_acquire_beside` never queues: with one unit, the first caller is granted and
    /// the second gets `Cancelled` and leaves no request behind. A request withdrawn from the
    /// ledger while it waits ends `acquire` with `Cancelled`, not an endless wait.
    #[test]
    fn a_try_never_queues_and_a_withdrawn_request_ends_its_wait() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), 1)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        let rank = |t: u64| Rank::new(false, 1, 2, t, t, false);
        let first = b
            .try_acquire_beside(TaskId(1), "a", rank(1), Needs::of(&[("compile", 1)]))
            .expect("the free unit is granted");
        assert!(b
            .try_acquire_beside(TaskId(2), "b", rank(2), Needs::of(&[("compile", 1)]))
            .is_err());
        assert_eq!(lock(&b.st).ledger.snapshot().waiting.len(), 0);
        // A queued request, withdrawn from outside.
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let b2 = b.clone();
        let waiter = std::thread::spawn(move || {
            b2.acquire_beside(
                TaskId(3),
                "c",
                rank(3),
                Needs::of(&[("compile", 1)]),
                &|| true,
                &mut |_| {
                    let _ = tx.send(());
                },
            )
            .is_err()
        });
        rx.recv_timeout(Duration::from_secs(60)).expect("it waits");
        let id = lock(&b.st).ledger.snapshot().waiting[0].id;
        b.release(id, None);
        assert!(waiter.join().unwrap(), "the withdrawn wait ended Cancelled");
        drop(first);
    }

    /// While runner units are kept for landing, so is one test-suite slot, for a batch that
    /// has not landed.
    #[test]
    fn a_test_suite_slot_is_kept_for_landing_while_runners_are_kept_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let b = broker_with_waiting(dir.path(), 0);
        b.declare("test-suite", 3);
        b.set_limit("test-suite", 3).unwrap();
        b.set_landing_units(1);
        let needs = mason_scheduler::Needs::of(&[("test-suite", 1)]);
        let rank = Rank::new(false, 3, 0, 1, 1, false);
        let take = |task: u64, rank: Rank| {
            b.try_acquire_beside(TaskId(task), "run", rank, needs.clone())
                .ok()
        };
        let _first = take(1, rank).expect("the first of three");
        let _second = take(6, rank).expect("the second of three");
        assert!(take(2, rank).is_none(), "the third is kept");
        assert!(take(3, rank.landing()).is_none(), "a run after a landing");
        let batch = take(4, rank.landing().unlanded_batch()).expect("a batch before it lands");
        drop(batch);
        // With no runner units kept for landing, no slot is either.
        b.set_landing_units(0);
        assert!(take(5, rank).is_some());
    }

    #[test]
    fn a_reopened_batch_takes_over_the_slot_its_own_host_holds_once() {
        let dir = tempfile::tempdir().unwrap();
        let hosts = dir.path().join("h");
        let b = broker_with_waiting(dir.path(), 0);
        b.declare("test-suite", 2);
        b.set_limit("test-suite", 2).unwrap();
        b.set_landing_units(1);
        fake_host(&hosts, "b9-r2-1-u-cargo", "batch #9", "test-suite=1");
        fake_host(&hosts, "b8-post-u-cargo", "batch #8", "test-suite=1");
        b.adopt_hosts(&crate::hostedcheck::running_holds(&hosts));
        assert_eq!(b.used("test-suite"), 2);
        let needs = mason_scheduler::Needs::of(&[("test-suite", 1)]);
        let rank = Rank::new(false, 3, 0, 1, 1, false)
            .landing()
            .unlanded_batch();
        // The landing step's own run is recorded on the batch's host: the step, which asks for
        // nothing (or, with `uses`, for a slot of its own), does not take the batch's.
        let nothing = mason_scheduler::Needs::of(&[]);
        {
            let mut st = lock(&b.st);
            for m in st.meta.values_mut() {
                if let Meta::Host { dir, run } = m {
                    if batch_of_host(dir) == Some(9) {
                        *run = Some(1);
                    }
                }
            }
        }
        assert!(b.take_over_host(TaskId(1), 1, &nothing, rank).is_none());
        assert!(b.take_over_host(TaskId(1), 1, &needs, rank).is_none());
        let take = |batch: u64| b.take_over_batch_host(batch, TaskId(1), &needs, rank);
        assert!(take(7).is_none(), "no host of that batch");
        assert!(take(8).is_none(), "a run after the landing is not taken");
        let more = mason_scheduler::Needs::of(&[("compile", 1), ("test-suite", 1)]);
        assert!(b.take_over_batch_host(9, TaskId(1), &more, rank).is_none());
        let lease = take(9).expect("its own host's slot");
        assert!(take(9).is_none(), "handed out once");
        assert_eq!(b.used("test-suite"), 2, "counted once");
        // The batch's adopted slot is not one of those other work may hold: at a limit of 3
        // other work holds two, the post-land host's and one more.
        b.set_limit("test-suite", 3).unwrap();
        let other = Rank::new(false, 3, 0, 2, 2, false);
        let _other = b
            .try_acquire_beside(TaskId(2), "run", other, needs.clone())
            .expect("the batch's host does not count against other work");
        drop(lease);
        assert_eq!(
            b.used("test-suite"),
            2,
            "the batch's is released with its lease"
        );
    }

    #[test]
    fn the_load_reading_names_a_waiting_exclusive_request() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), 2)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        let rank = |t: u64| Rank::new(false, 1, 2, t, t, false);
        let held = b
            .try_acquire_beside(TaskId(1), "a", rank(1), Needs::of(&[("compile", 1)]))
            .expect("granted");
        assert_eq!(b.load_reading(1_000).exclusive_waiting, None);
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let b2 = b.clone();
        let waiter = std::thread::spawn(move || {
            b2.acquire_beside(
                TaskId(2),
                "trd test (exclusive)",
                rank(2),
                Needs {
                    exclusive: true,
                    amounts: BTreeMap::new(),
                    ..Default::default()
                },
                &|| true,
                &mut |_| {
                    let _ = tx.send(());
                },
            )
            .is_ok()
        });
        rx.recv_timeout(Duration::from_secs(60)).expect("it waits");
        assert_eq!(
            b.load_reading(2_000).exclusive_waiting.as_deref(),
            Some("trd test (exclusive)")
        );
        drop(held);
        assert!(waiter.join().unwrap());
    }

    #[test]
    fn a_check_bound_for_github_waits_in_the_broker_until_a_unit_is_free() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 2, 1, 0);
        // Two test-step runs hold both units.
        let one = queue_task(&b, 1, &gha(1));
        let two = queue_task(&b, 2, &gha(1));
        assert!(held(&b, one) && held(&b, two));
        let pushed = AtomicBool::new(false);
        std::thread::scope(|sc| {
            let check = sc.spawn(|| {
                let rank = Rank::new(false, 3, 0, 3, 3, false);
                let lease = b
                    .acquire(
                        TaskId(3),
                        "#3 check",
                        rank,
                        needs_of(&gha(1), None),
                        &|| true,
                        &mut |_| {},
                    )
                    .unwrap();
                // The fake GitHub records a push only here, after the grant.
                pushed.store(true, Ordering::SeqCst);
                crate::remote::Grant::of(lease).units()
            });
            while b.gha_waiting() == 0 {
                std::thread::yield_now();
            }
            assert!(
                !pushed.load(Ordering::SeqCst),
                "nothing is pushed while it waits"
            );
            let view = Broker::gha_view(&lock(&b.st));
            assert_eq!(view["waiters"][0]["kind"], "check");
            assert_eq!(view["waiters"][0]["position"], 1);
            // One of the runs ends: the check is granted, then pushed.
            b.release(one, Some(TaskId(1)));
            let units = check.join().unwrap();
            assert!(pushed.load(Ordering::SeqCst));
            assert_eq!(units, gha(1));
        });
    }

    #[test]
    fn a_sharded_run_is_granted_the_runner_units_that_are_free_and_splits_that_many_ways() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 8, 1, 0);
        // Five of the eight units are in use: a run sharded eight ways gets the other three.
        let other = queue_task(&b, 1, &gha(5));
        assert!(held(&b, other));
        let lease = b
            .acquire(
                TaskId(2),
                "#2 test",
                Rank::new(false, 3, 0, 2, 2, false),
                needs_of(&gha(8), None).flexible(),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(lease.units(), gha(3), "the lease reports what it was given");
        let granted = lease.granted_runners();
        assert_eq!(granted, Some(3));
        assert_eq!(crate::remote::shards_granted(8, granted), 3);
        // A run that holds no flexible lease keeps all its shards; one unit is a whole run.
        assert_eq!(crate::remote::shards_granted(8, None), 8);
        assert_eq!(crate::remote::shards_granted(8, Some(1)), 1);
        assert_eq!(crate::remote::shards_granted(2, Some(5)), 2);
        drop(lease);
    }

    #[test]
    fn two_flexible_leases_of_one_task_are_granted_and_released_on_their_own() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 8, 1, 0);
        let ask = |n: u32| {
            b.acquire_beside(
                TaskId(1),
                "#1 suite",
                Rank::new(false, 3, 0, 1, 1, false),
                needs_of(&gha(n), None).flexible(),
                &|| true,
                &mut |_| {},
            )
            .unwrap()
        };
        let first = ask(5);
        let second = ask(5);
        assert_eq!(first.granted_runners(), Some(5));
        assert_eq!(second.granted_runners(), Some(3), "what was left");
        let used = |b: &Broker| lock(&b.st).ledger.snapshot().used.get("gha").copied();
        assert_eq!(used(&b), Some(8));
        drop(first);
        assert_eq!(
            second.granted_runners(),
            Some(3),
            "unchanged by the other's end"
        );
        assert_eq!(used(&b), Some(3));
        let third = ask(5);
        assert_eq!(third.granted_runners(), Some(5));
        drop(second);
        assert_eq!(third.granted_runners(), Some(5));
        assert_eq!(used(&b), Some(5));
    }

    #[test]
    fn a_run_that_falls_back_gives_its_runner_units_back_before_taking_local_slots() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 1, 1, 0);
        let rank = Rank::new(false, 3, 0, 1, 1, false);
        let lease = b
            .acquire(
                TaskId(1),
                "#1 check",
                rank,
                needs_of(&gha(1), None),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let grant = crate::remote::Grant::of(lease);
        assert_eq!(grant.units(), gha(1));
        let next = queue_task(&b, 2, &gha(1));
        assert!(!held(&b, next), "the only unit is held");
        // fallback = "local": the units go back, so the next run gets them.
        assert!(grant.give_back());
        drop(b.pass(lock(&b.st)));
        assert!(held(&b, next));
        assert!(grant.units().is_empty());
        // Local slots are then asked of the broker like any local run's.
        let local = BTreeMap::from([("compile".to_string(), 1)]);
        assert!(held(&b, queue_task(&b, 3, &local)));
    }

    #[test]
    fn a_check_asking_again_after_a_restart_takes_over_its_adopted_hold_once() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 1, 1, 0);
        let record = dir.path().join("c.remote");
        mason_step_host::registry::write_kv(
            &record,
            &[("sha", "abc".to_string()), ("collected", "0".to_string())],
        )
        .unwrap();
        // A check's hold is keyed by its run id.
        b.adopt_remote(&[crate::remote::RemoteHold {
            key: "t5r7-check-cargo-workspace0".into(),
            label: "t5r7-check-cargo-workspace0".into(),
            units: gha(1),
            record,
            ..Default::default()
        }]);
        let next = queue_task(&b, 6, &gha(1));
        assert!(!held(&b, next), "the adopted units are counted");
        // Another task's check does not match; this check's prefix does.
        assert!(!b.take_over_remote_where(&|k| crate::jobs::run_of_prefix(
            k,
            "t5r8-check-cargo-workspace"
        )));
        assert!(!b.take_over_remote_where(&|k| crate::jobs::run_of_prefix(k, "t5r7-check-cargo")));
        assert!(b.take_over_remote_where(&|k| crate::jobs::run_of_prefix(
            k,
            "t5r7-check-cargo-workspace"
        )));
        drop(b.pass(lock(&b.st)));
        assert!(
            held(&b, next),
            "its lease replaces the adopted hold: counted once"
        );
        // The run is not orphaned: the reaper still owes it a verdict (#1253).
        let taken = b.taken_over_remote();
        assert_eq!(taken.len(), 1);
        assert_eq!(taken[0].0, "t5r7-check-cargo-workspace0");
        assert!(b.adopted_remote().is_empty());
        b.forget_taken_over(&|_| false);
        assert!(b.taken_over_remote().is_empty());
        assert!(!b.take_over_remote_where(&|k| crate::jobs::run_of_prefix(
            k,
            "t5r7-check-cargo-workspace"
        )));
    }

    /// Other workflows' queued jobs occupy no runner (GitHub's limit is on running jobs), so
    /// they are shown but never booked (#818).
    #[test]
    fn only_other_workflows_running_jobs_hold_units_not_their_queued_ones() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 20, 5, 0);
        b.set_limit("gha_ceiling", 20).unwrap();
        let other = |running: u32, queued: u32| OtherJobs {
            gha_running: running,
            gha_queued: queued,
            label: format!("other {running} running, {queued} queued"),
            ..Default::default()
        };
        // 3 running, 28 queued: 8 units are granted at once.
        b.set_other_jobs(other(3, 28));
        let id = queue_ranked(&b, 1, false, &gha(8));
        assert!(held(&b, id), "queued jobs of others take no unit");
        let view = Broker::gha_view(&lock(&b.st));
        assert_eq!(view["other"].as_u64(), Some(3));
        assert_eq!(view["other_queued"].as_u64(), Some(28));
        lock(&b.st).ledger.release(id);
        // 20 running: nothing is left, a request waits.
        b.set_other_jobs(other(20, 0));
        let id = queue_ranked(&b, 2, false, &gha(8));
        assert!(
            !held(&b, id),
            "the account's 20 running jobs fill the limit"
        );
        lock(&b.st).ledger.release(id);
        // 12 running, 30 queued: 8 fit, 9 do not.
        b.set_other_jobs(other(12, 30));
        let nine = queue_ranked(&b, 3, false, &gha(9));
        assert!(!held(&b, nine));
        lock(&b.st).ledger.release(nine);
        let eight = queue_ranked(&b, 4, false, &gha(8));
        assert!(held(&b, eight));
    }

    #[test]
    fn macos_jobs_of_other_workflows_count_against_both_pools_and_the_macos_ceiling() {
        let dir = tempfile::tempdir().unwrap();
        let b = runner_broker(dir.path(), 16, 5, 0);
        b.set_limit("gha_macos_ceiling", 5).unwrap();
        b.set_other_jobs(OtherJobs {
            gha_running: 2,
            macos_running: 2,
            label: "star pr-gate 2 running".into(),
            ..Default::default()
        });
        let ids: Vec<u64> = (1..=4)
            .map(|t| queue_ranked(&b, t, false, &macos_run()))
            .collect();
        let got = ids.iter().filter(|id| held(&b, **id)).count();
        assert_eq!(got, 3, "MASON may take 3 gha-macos units");
        let view = Broker::gha_view(&lock(&b.st));
        assert_eq!(view["macos"]["other"].as_u64(), Some(2));
        assert_eq!(view["other"].as_u64(), Some(2));
    }

    #[test]
    fn close_external_leaves_a_job_lease_and_another_epoch_alone() {
        let dir = tempfile::tempdir().unwrap();
        let b = compile_broker(dir.path(), 2);
        b.set_epoch(5);
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let job = queue_task(&b, 1, &one);
        assert_eq!(Ledger::epoch_of(job), 5);
        assert_eq!(b.lease_close_external(job), Err(false));
        assert!(
            lock(&b.st).ledger.holds(job),
            "the job's lease is unchanged"
        );
        let ext = b.lease_open("run", &one);
        assert_eq!(Ledger::epoch_of(ext), 5);
        // The same counter value in an older boot names nothing here.
        assert_eq!(
            b.lease_close_external(ext & 0xffff_ffff | 4 << 32),
            Err(true)
        );
        assert!(lock(&b.st).ledger.holds(ext));
        assert_eq!(b.lease_close_external(ext), Ok(true));
        assert!(!lock(&b.st).ledger.holds(ext));
        assert_eq!(
            b.lease_close_external(ext),
            Ok(false),
            "a retry is harmless"
        );
        assert!(lock(&b.st).ledger.holds(job));
    }

    /// Whether lease `id` still holds after a full pass, with its grant `long_ago` and the
    /// marker never locked, when the client's pid is `pid`.
    fn held_after_pass(pid: u32) -> bool {
        let dir = tempfile::tempdir().unwrap();
        let b = compile_broker(dir.path(), 2);
        let one = BTreeMap::from([("compile".to_string(), 1)]);
        let id = b.lease_open("run", &one);
        b.lease_set_pid(id, pid);
        {
            let mut st = lock(&b.st);
            assert!(st.ledger.holds(id));
            let far = Instant::now()
                .checked_sub(Duration::from_secs(3600))
                .unwrap_or_else(Instant::now);
            if let Some(Meta::External { granted_at, .. }) = st.meta.get_mut(&id) {
                *granted_at = Some(far);
            }
        }
        drop(b.pass(lock(&b.st)));
        let held = lock(&b.st).ledger.holds(id);
        drop(b);
        held
    }

    #[test]
    fn an_unlocked_grant_is_judged_by_its_clients_pid() {
        assert!(
            held_after_pass(std::process::id()),
            "a live client keeps its grant however long it takes to lock"
        );
        assert!(!held_after_pass(0), "no pid: the grace period applies");
        let mut gone = std::process::Command::new("true").spawn().unwrap();
        let pid = gone.id();
        gone.wait().unwrap();
        assert!(!held_after_pass(pid), "a dead client loses its grant");
    }
}

#[cfg(test)]
mod panic_guard_tests {
    use super::*;

    #[test]
    fn a_panic_in_on_wait_frees_the_request() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = ResourceCfg {
            machine: BTreeMap::from([("compile".to_string(), 1)]),
            ..Default::default()
        };
        let b = Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        let rank = |t: u64| Rank::new(false, 1, 2, t, t, false);
        let first = b
            .acquire(
                TaskId(1),
                "#1",
                rank(1),
                Needs::of(&[("compile", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        // The second request waits; its announcement panics.
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            b.acquire(
                TaskId(2),
                "#2",
                rank(2),
                Needs::of(&[("compile", 1)]),
                &|| true,
                &mut |_| panic!("injected panic in on_wait"),
            )
        }));
        assert!(r.is_err());
        assert!(!b.has_lease(TaskId(2)), "the panicked request was freed");
        drop(first);
        // Nothing is left granted or queued ahead: a third request gets the unit at once.
        let third = b
            .acquire(
                TaskId(3),
                "#3",
                rank(3),
                Needs::of(&[("compile", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        drop(third);
    }
}
