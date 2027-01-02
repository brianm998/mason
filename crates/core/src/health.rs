// SPDX-License-Identifier: GPL-3.0-or-later

//! The pipeline's health, judged from facts (s432, decision 0425).
//!
//! The daemon gathers the facts (task ages, slot waits, load, failures...); this module turns
//! them into findings, each with a stable key, a severity and the evidence behind it. A pure
//! function: no clock, no I/O. Time arrives in the facts. A healthy pipeline gives no findings.

use std::collections::BTreeMap;

use crate::{Event, EventKind, TaskId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Worth seeing, never worth a session.
    Note,
    Warn,
    Severe,
}

impl Severity {
    pub fn name(self) -> &'static str {
        match self {
            Severity::Note => "note",
            Severity::Warn => "warn",
            Severity::Severe => "severe",
        }
    }
}

/// One thing that looks wrong. `key` is the same on every check while the thing stays wrong.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub key: String,
    /// `stuck`, `overloaded`, `failures` or `daemon`.
    pub category: &'static str,
    pub severity: Severity,
    pub summary: String,
    pub evidence: Vec<String>,
}

/// The thresholds (`[health]` in the daemon config). Times in milliseconds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// A step is stuck past this many times its usual longest time...
    pub stuck_factor: u64,
    /// ...and at least this long with no progress.
    pub stuck_min_ms: u64,
    /// A task waiting on a slot or a hold for longer than this.
    pub wait_ms: u64,
    /// A wait this old while the holders progress is noted (never a session).
    pub aged_wait_ms: u64,
    /// A queue with work and free slots that started nothing for this long.
    pub queue_idle_ms: u64,
    /// A step host alive but silent for this long.
    pub host_silent_ms: u64,
    /// A step host of a land batch running its suites, silent for this long.
    pub suites_silent_ms: u64,
    /// A slot wait that long is overload.
    pub slot_wait_ms: u64,
    pub load_pct: u32,
    pub stall_ms: u64,
    pub frozen_launch_ms: u64,
    pub mem_free_mb: u64,
    pub cpu_gate_ms: u64,
    /// A failed task without a diagnosis for this long.
    pub undiagnosed_ms: u64,
    /// A pending diagnosis older than this.
    pub pending_diagnosis_ms: u64,
    /// A task handed to the owner this long ago, with no word since, is run through the
    /// recovery ladder again and named in `failures:handed-off` (#2922). 0: never.
    pub handoff_ttl_ms: u64,
    /// The same failure on this many tasks.
    pub same_failure: usize,
    /// Landing or the base red for this long.
    pub red_ms: u64,
    pub update_failures: u32,
    pub restarts: u32,
    pub late_loops: u32,
    /// Landing counts as unable to land when it failed for this many tasks with none landed.
    pub cannot_land: u32,
    /// A finding handled within this long is not raised again.
    pub cooldown_ms: u64,
    /// This many compiles in uninterruptible wait with next to no CPU...
    pub blocked_compiles: u32,
    /// ...for at least this long.
    pub blocked_compile_ms: u64,
    /// A task in one state longer than this many times its usual longest time (`stuck:long`)...
    pub long_factor: u64,
    /// ...and at least this long in develop, review and test...
    pub long_min_ms: u64,
    /// ...or this long in landing.
    pub long_landing_min_ms: u64,
    /// A develop run with more than this many full `run_check` rounds and no submission.
    pub checks_max: u32,
}

const MIN: u64 = 60_000;
const H: u64 = 60 * MIN;

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            stuck_factor: 3,
            stuck_min_ms: 30 * MIN,
            wait_ms: 2 * H,
            aged_wait_ms: 6 * H,
            queue_idle_ms: 15 * MIN,
            host_silent_ms: 30 * MIN,
            suites_silent_ms: 240 * MIN,
            slot_wait_ms: 30 * MIN,
            load_pct: 95,
            stall_ms: 5_000,
            frozen_launch_ms: 2 * MIN,
            mem_free_mb: 512,
            cpu_gate_ms: 30 * MIN,
            undiagnosed_ms: 30 * MIN,
            pending_diagnosis_ms: 6 * H,
            handoff_ttl_ms: 2 * H,
            same_failure: 3,
            red_ms: 3 * H,
            update_failures: 3,
            restarts: 3,
            late_loops: 3,
            cannot_land: 3,
            cooldown_ms: 6 * H,
            blocked_compiles: 4,
            blocked_compile_ms: 10 * MIN,
            long_factor: 6,
            long_min_ms: 6 * H,
            long_landing_min_ms: 2 * H,
            checks_max: 6,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskFact {
    pub id: u64,
    pub state: String,
    /// The state is one an agent or a suite works in.
    pub is_step: bool,
    pub in_state_ms: u64,
    /// The longest time this step usually takes, when there is history for it.
    pub typical_hi_ms: Option<u64>,
    /// Since the last progress event, or since the state was entered.
    pub silent_ms: u64,
    /// What it waits for (a slot, a hold) and for how long.
    pub waiting: Option<(String, u64)>,
    /// The holders of the slot it waits for; `None` when the wait has none (a gate, a pause).
    pub holders: Option<HolderFact>,
    /// Waits for a GitHub runner pool unit: no progress is expected, overloaded:slots and
    /// stuck:wait judge it.
    pub pool_wait: bool,
    /// Every open remote request waits for a pool unit and none is granted: the step host has
    /// nothing running to be silent about, so stuck:host leaves it to stuck:wait.
    pub pool_only_wait: bool,
    /// A test step waiting for GitHub runner units through a grant it was given too few of (its
    /// progress says so): no progress is expected, stuck:host and stuck:task leave it to
    /// stuck:wait.
    pub grant_wait: bool,
    /// Of `in_state_ms`, the time spent waiting for rationed capacity ([`capacity_wait_ms`]):
    /// `stuck:long` does not count it.
    pub capacity_wait_ms: u64,
    /// The step is held for the owner's approval of a self-hosting change: a silent host
    /// is waiting for a decision, not stuck.
    pub held: bool,
    /// A land-step task that only waits its turn: queued behind another batch, or held by a
    /// takeover drain or the network. It posts no progress; the landing findings judge the queue.
    pub queued_to_land: bool,
    /// `queued_to_land` because a takeover drain, the network or a pause of landing holds the
    /// queue, not because no batch has formed: stuck:landing-queue leaves it alone.
    pub queue_held: bool,
    /// Since the last pause of landing for the task's project ended, lifted or expired:
    /// stuck:landing-queue does not count the time before that.
    pub pause_ended_ago_ms: Option<u64>,
    /// A land batch in `verifying` or `red` (running suites): its silent host is judged
    /// against `suites_silent_ms`.
    pub suites_running: bool,
    /// Of `in_state_ms`, a landing's CI time in which it completed jobs: `stuck:long` does not
    /// count it for a landing. Other states ignore it.
    pub ci_progress_ms: u64,
    /// The step is parked on a provider its owner paused: the full wait text
    /// (`waiting for <account>: paused by …`). Nothing is stuck; the owner lifts the pause.
    pub provider_pause: Option<String>,
    /// A step parked for the owner's approval of a gated diff: `<short sha>: <why>`, with
    /// `before its tests` after the sha for a test step. It cannot progress until the owner
    /// acts, so it is no stuck:task or stuck:landing-queue.
    pub hold_on: Option<String>,
    /// The step waits for a slot that can never be granted (`can never start here: ...`): an
    /// operator config change ends it, so it is no stuck:task.
    pub never_starts: Option<String>,
    /// The task waits on a base that is red with a fix task: the wait text
    /// (`` `<suite>` is red on <sha> too: ... (fix: task #N) ``). Nothing is silent or stuck.
    pub base_red: Option<String>,
    /// The step is parked until the owner approves a workflow edit: the wait text. Nothing is
    /// silent or stuck; the owner runs `mason task approve-protected`.
    pub workflow_approval: Option<String>,
}

/// What a run waits for when its task's workflow edit is not approved and no node can take it.
pub const WORKFLOW_APPROVAL_MARK: &str = "waits for the owner's approval of the workflow edit";

/// The wait text when `on` waits for the owner's approval of a workflow edit, else `None`.
pub fn workflow_approval_wait(on: &str) -> Option<String> {
    on.contains(WORKFLOW_APPROVAL_MARK).then(|| on.to_string())
}

/// The wait text when `on` is a base-red wait, else `None`.
pub fn base_red_wait(on: &str) -> Option<String> {
    (crate::wait_class(on, None) == "base-red").then(|| on.to_string())
}

/// The account of a wait text that names a provider pause (`waiting for <account>: paused by …`).
/// A project pause (`paused by X (pause for scope)`) has no account prefix and gives `None`.
pub fn provider_pause_of(on: &str) -> Option<&str> {
    let rest = on.strip_prefix("waiting for ")?;
    let (account, _) = rest.split_once(": paused by ")?;
    Some(account)
}

/// How the text of a wait for a node starts when no unit of a node is in the broker's line (that
/// wait is recorded under the `environment` class).
pub const NODE_WAIT_PREFIX: &str = "Waiting for a node";

/// Whether a recorded wait was for capacity the pipeline rations: a GitHub runner unit, a node,
/// or a compile, test-suite or exclusive slot. Every other wait (the owner, a pause, the
/// environment) is not.
pub fn is_capacity_wait(on: &str, recorded: Option<&str>) -> bool {
    let class = crate::wait_class(on, recorded);
    matches!(
        class.as_str(),
        "gha" | "gha-macos" | "gha-debt" | "compile" | "test-suite" | "exclusive"
    ) || class.starts_with("node:")
        || (class == "environment" && on.starts_with(NODE_WAIT_PREFIX))
}

/// The time `task` spent in capacity waits within `[from, now)`, from the log's wait events
/// (the ledger `wait_by_class` totals), oldest first. A wait ends at its `WaitEnded`, at the next
/// wait of the task, or when a new run of the step starts (`run_starts`: a retry drops the wait
/// without an event of its own); one still open counts up to `now`. `from` is when the task
/// entered its state: no wait outlives a change of state. `down(a, b)` is the part of `[a, b]`
/// masond did not run; it is not counted, as the step's own time already leaves it out.
pub fn capacity_wait_ms(
    events: &[Event],
    task: TaskId,
    run_starts: &[u64],
    from: u64,
    now: u64,
    down: &dyn Fn(u64, u64) -> u64,
) -> u64 {
    let mut total = 0u64;
    // The start of the open wait, when it is a capacity wait.
    let mut open: Option<u64> = None;
    let close = |since: u64, end: u64| {
        let end = run_starts
            .iter()
            .copied()
            .filter(|s| *s > since)
            .fold(end.min(now), u64::min);
        let since = since.max(from);
        end.saturating_sub(since).saturating_sub(down(since, end))
    };
    for e in events {
        let (t, next) = match &e.kind {
            EventKind::WaitStarted { task, on, class } => (
                *task,
                is_capacity_wait(on, class.as_deref()).then_some(e.at.0),
            ),
            EventKind::WaitEnded { task } => (*task, None),
            _ => continue,
        };
        if t != task || e.at.0 < from {
            continue;
        }
        if let Some(since) = open.take() {
            total += close(since, e.at.0);
        }
        open = next;
    }
    if let Some(since) = open {
        total += close(since, now);
    }
    total
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HolderFact {
    /// Age of the newest holder grant.
    pub last_grant_ms: u64,
    /// The longest current holder run.
    pub run_ms: u64,
    /// Waiting tasks in the same class.
    pub queue_depth: u32,
    /// The waiter's place in that queue (1 is next in line).
    pub position: u32,
    /// A holder is a runner-pool check lease: its run length is one job, not the check.
    pub check: bool,
    /// Every holder's process is alive and has held for less than its measured time: the wait
    /// is expected, whatever the age of the newest grant.
    pub live_in_time: bool,
}

/// Holder facts from the grant times (`since`) of a slot's holders; `None` without holders.
pub fn holder_fact(
    held_since: &[u64],
    now: u64,
    queue_depth: u32,
    position: u32,
    check: bool,
) -> Option<HolderFact> {
    let newest = held_since.iter().max()?;
    let oldest = held_since.iter().min()?;
    Some(HolderFact {
        last_grant_ms: now.saturating_sub(*newest),
        run_ms: now.saturating_sub(*oldest),
        queue_depth,
        position,
        check,
        live_in_time: false,
    })
}

/// What a task's current develop run has done: for `stuck:long`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoundFact {
    pub task: u64,
    /// Full `run_check` rounds recorded in the current run.
    pub rounds: u32,
    /// The step run's attempt number.
    pub attempt: u32,
    /// The last few rounds, newest last: `green` or `red (n failing)`.
    pub last_checks: Vec<String>,
    /// One line per open remote run of the task (kind, runs_on, waiting, poll age).
    pub remote: Vec<String>,
    /// Open GitHub runs polled long ago, as (run id, poll age in ms).
    pub stale_polls: Vec<(String, u64)>,
    /// Ids among `stale_polls` whose step has another run polled within the limit: a newer
    /// check replaced them, so they are no finding.
    pub replaced_polls: Vec<String>,
}

/// An unfinished landing batch and the landing tasks of its project that may stand behind it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenBatchFact {
    pub batch: u64,
    /// Since the batch last progressed or changed phase.
    pub quiet_ms: u64,
    pub tasks: Vec<u64>,
}

/// A project whose landing lane is frozen on a red base, with the landing tasks waiting on it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FreezeFact {
    pub project: String,
    pub tasks: Vec<u64>,
    pub reason: String,
    pub fix_task: Option<u64>,
    pub since_ms: u64,
}

fn under_freeze(x: &Facts, t: &TaskFact) -> bool {
    t.state == "landing" && x.freezes.iter().any(|f| f.tasks.contains(&t.id))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FailedFact {
    pub task: u64,
    /// A short signature of the failure; the same signature is the same failure.
    pub signature: String,
    pub failed_ms: u64,
    /// A diagnosis is expected for it (class `code`, the project asks for them) and none exists.
    pub undiagnosed: bool,
    /// How long ago recovery handed the task to the owner (0: it was not handed off).
    pub handed_off_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    pub tasks: Vec<TaskFact>,
    /// Check rounds of tasks in a step (for `stuck:long`).
    pub rounds: Vec<RoundFact>,
    /// Frozen landing lanes and the landing tasks waiting on each.
    pub freezes: Vec<FreezeFact>,
    /// Unfinished landing batches: while one progresses, none forms behind it.
    pub open_batches: Vec<OpenBatchFact>,
    pub queued: u32,
    pub queued_oldest_ms: u64,
    pub running: u32,
    pub free_slots: bool,
    pub paused: bool,
    /// Step hosts that are alive but silent: (task, silent ms).
    /// Tasks whose agent's own `mason run` is queued for a slot: not stuck.
    pub run_waits: Vec<u64>,
    pub silent_hosts: Vec<(u64, u64)>,
    /// Of those, the ones the sweep restarted as silent in the retry window: (task, restarts).
    pub silent_restarts: Vec<(u64, u64)>,
    /// Slot waits: (task, slot, ms).
    pub slot_waits: Vec<(u64, String, u64)>,
    /// Urgent tasks holding a GitHub runner pool unit: (task, ms since the run went out). A full
    /// pool behind them that still moves is saturation, not a fault (s2310).
    pub pool_urgent: Vec<(u64, u64)>,
    /// Holders of `compile` or `test-suite` units that are no task's, such as a person's
    /// `mason run`, named on `overloaded:slots`.
    pub slot_holders: Vec<SlotHolder>,
    pub load_pct: Option<u32>,
    /// `load_pct` is the sampler's assumed-busy fallback, not a measurement.
    pub load_assumed: bool,
    /// Where `load_pct` was read from (`mach`, `loadavg`, `assumed-busy`, ...).
    pub load_source: Option<&'static str>,
    pub stall_ms: u64,
    /// Launches that have not finished: (task, ms).
    pub frozen_launches: Vec<(Option<u64>, u64)>,
    pub syspolicyd_down: bool,
    pub mem_free_mb: Option<u64>,
    /// The most time one task has spent under a CPU cause (gate or settle) in its current wait.
    pub cpu_gate_held_ms: u64,
    pub failed: Vec<FailedFact>,
    /// Pending diagnoses: (diagnosis id, task, age ms).
    pub pending_diagnoses: Vec<(u64, u64, u64)>,
    /// What each pending diagnosis asks of the owner: (diagnosis id, ask and step).
    pub pending_diagnosis_asks: Vec<(u64, String)>,
    /// A red landing or base: (what, ms).
    pub red: Vec<(String, u64)>,
    pub update_failures: u32,
    pub restarts: u32,
    pub late_loops: u32,
    /// The worst stall in the late rows of the last day (ms, 0 = unknown) and the last work
    /// marked on the loop during that stall (`unknown` or `none`: no work was marked then).
    pub late_worst_ms: u64,
    pub late_work: String,
    /// At that stall: the 1-minute load average (percent of the CPUs, `None`: unknown) and the
    /// work marked on the loop during it. High load with no long work means starvation.
    pub late_load: Option<u32>,
    pub late_marks: Vec<String>,
    /// Tasks whose landing failed lately and tasks that landed lately (MASON's own project).
    pub landing_failed: u32,
    pub landed: u32,
    pub launch_blocked: bool,
    pub update_blocked: bool,
    /// The path `masond` runs from, when a coordinator bundle is configured and it is not that
    /// bundle's `masond` (a stale launchd loader, or a bundle that could not be installed).
    pub off_bundle: Option<String>,
    /// Processes in uninterruptible wait (see [`parse_ps`]), for the stalled-compile finding.
    pub procs: Vec<ProcFact>,
    /// View kinds whose page has been slow to reach a monitor for ten minutes: (kind, 95th
    /// percentile ms).
    pub slow_pages: Vec<(String, u64)>,
}

/// A holder of local slots that is no task's ([`Facts::slot_holders`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SlotHolder {
    pub label: String,
    /// 0 when it gave none.
    pub pid: u32,
    pub held_ms: u64,
    /// Resource and units held.
    pub units: Vec<(String, u32)>,
}

/// One process from `ps -axo pid=,stat=,etime=,time=,command=`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcFact {
    pub pid: u32,
    /// The state letters (`U`, `S`, `R+`...).
    pub state: String,
    pub elapsed_s: u64,
    pub cpu_s: u64,
    pub command: String,
}

/// `[[dd-]hh:]mm:ss` (ps's `etime` and `time`) in seconds.
fn clock_s(t: &str) -> Option<u64> {
    let (days, rest) = match t.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, t),
    };
    let mut s = 0u64;
    for part in rest.split(':') {
        // `time` can carry a fraction: `0:01.50`.
        let n: f64 = part.parse().ok()?;
        s = s * 60 + n as u64;
    }
    Some(days * 86_400 + s)
}

/// Parse the output of `ps -axo pid=,stat=,etime=,time=,command=`; lines that do not fit are skipped.
pub fn parse_ps(text: &str) -> Vec<ProcFact> {
    text.lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let state = it.next()?.to_string();
            let elapsed_s = clock_s(it.next()?)?;
            let cpu_s = clock_s(it.next()?)?;
            let command = it.collect::<Vec<_>>().join(" ");
            Some(ProcFact {
                pid,
                state,
                elapsed_s,
                cpu_s,
                command,
            })
        })
        .collect()
}

/// The directory a rustc command searches (`-L dependency=<dir>`). `ps` prints arguments without
/// quotes, so a directory may hold spaces: it ends at the next option, or at the end. A source
/// file (`.rs`) that follows it instead of an option is not part of it.
pub fn dependency_dir(command: &str) -> Option<&str> {
    let (at, flag) = ["-L dependency=", "-Ldependency="]
        .iter()
        .filter_map(|flag| Some((command.find(&format!(" {flag}"))? + 1, flag)))
        .min()?;
    let rest = &command[at + flag.len()..];
    let dir = &rest[..rest.find(" -").unwrap_or(rest.len())];
    if !dir.ends_with(".rs") {
        return Some(dir);
    }
    // An absolute source path may hold spaces too: it starts at the first " /".
    let end = dir.find(" /").or_else(|| dir.rfind(' '));
    Some(&dir[..end.unwrap_or(dir.len())])
}

/// Compiles stuck in uninterruptible wait with next to no CPU, grouped by the directory their
/// `-L dependency=` names: (directory, count, longest elapsed seconds). A rustc counts when its
/// state has `U`, it has run at least `min_s`, and it used under 5% of that in CPU.
pub fn blocked_compiles(procs: &[ProcFact], min_s: u64) -> Vec<(String, u32, u64)> {
    let mut by: std::collections::BTreeMap<String, (u32, u64)> = Default::default();
    for p in procs {
        if !p.state.contains('U') || p.elapsed_s < min_s || p.cpu_s * 20 > p.elapsed_s {
            continue;
        }
        let first = p.command.split_whitespace().next();
        if first.is_none_or(|c| c.rsplit('/').next() != Some("rustc")) {
            continue;
        }
        let dir = dependency_dir(&p.command).unwrap_or("(no -L dependency=)");
        let e = by.entry(dir.to_string()).or_default();
        e.0 += 1;
        e.1 = e.1.max(p.elapsed_s);
    }
    by.into_iter().map(|(d, (n, t))| (d, n, t)).collect()
}

fn f(
    key: String,
    category: &'static str,
    severity: Severity,
    summary: String,
    evidence: Vec<String>,
) -> Finding {
    Finding {
        key,
        category,
        severity,
        summary,
        evidence,
    }
}

/// A wait reason that names the CPU gate.
pub fn is_cpu_cause(reason: &str) -> bool {
    reason.to_lowercase().contains("cpu")
}

fn mins(ms: u64) -> u64 {
    ms / MIN
}

fn list(ids: &[u64]) -> String {
    ids.iter()
        .map(|i| format!("#{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Facts to findings, sorted by key. Healthy facts give none.
/// Starts that nobody asked for. `events` are the `start`, `planned`, `stopped` and `cancelled`
/// health rows in order; a `start` right after `planned` is the successor of a takeover, and one
/// right after `stopped` follows a daemon that was told to stop.
pub fn unplanned_starts(events: &[&str]) -> u32 {
    let mut planned = false;
    let mut n = 0;
    for e in events {
        match *e {
            "planned" | "stopped" => planned = true,
            "cancelled" => planned = false,
            "start" => {
                if planned {
                    planned = false;
                } else {
                    n += 1;
                }
            }
            _ => {}
        }
    }
    n
}

/// The family of a finding key: the key without a trailing `:<id>` instance segment
/// (`stuck:task:126` -> `stuck:task`). Keys without a numeric instance stay whole.
pub fn family(key: &str) -> &str {
    match key.rsplit_once(':') {
        Some((head, last)) if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => key,
    }
}

/// A slot wait of `task` (`slot` is its wait text) is a wait for a GitHub runner pool unit.
fn is_pool_wait(x: &Facts, task: u64, slot: &str) -> bool {
    slot.starts_with("a GitHub runner") || x.tasks.iter().any(|t| t.id == task && t.pool_wait)
}

/// The slow slot waits are a full GitHub pool that an urgent task holds and that still drains
/// (s2310, decision 2085): every slow wait is a pool wait, each within the holders' longest run
/// (the drain time), and the newest holder grant within `wait_ms`. Anything else is a fault.
fn saturated_pool(x: &Facts, l: &Limits, slow: &[&(u64, String, u64)]) -> bool {
    !x.pool_urgent.is_empty()
        && slow.iter().all(|(t, s, ms)| {
            if is_cpu_cause(s) || !is_pool_wait(x, *t, s) {
                return false;
            }
            x.tasks
                .iter()
                .find(|k| k.id == *t)
                .and_then(|k| k.holders.as_ref())
                .is_some_and(|h| *ms <= h.run_ms && h.last_grant_ms < l.wait_ms)
        })
}

pub fn judge(x: &Facts, l: &Limits) -> Vec<Finding> {
    let mut out = vec![];
    // stuck
    for t in &x.tasks {
        if let Some(text) = &t.provider_pause {
            out.push(f(
                format!("provider-paused:{}", t.id),
                "wait",
                Severity::Note,
                format!(
                    "#{} is {} and waits on a paused provider: {text}; no new session starts until the owner lifts it",
                    t.id, t.state
                ),
                vec![format!(
                    "no progress for {} min, not counted as silent or stuck",
                    mins(t.silent_ms)
                )],
            ));
            continue;
        }
        if let Some(text) = &t.base_red {
            out.push(f(
                format!("wait-base-red:{}", t.id),
                "wait",
                Severity::Note,
                format!("#{} is {} and waits on a red base: {text}", t.id, t.state),
                vec![format!(
                    "no progress for {} min, not counted as silent or stuck",
                    mins(t.silent_ms)
                )],
            ));
            continue;
        }
        if t.workflow_approval.is_some() {
            out.push(f(
                format!("wait-approval:{}", t.id),
                "wait",
                Severity::Note,
                format!(
                    "#{id} is {} and waits on your approval of its workflow edit: commit it, then run `mason task approve-protected {id}` (again if it was approved before the files changed)",
                    t.state,
                    id = t.id
                ),
                vec![format!(
                    "no progress for {} min, not counted as silent or stuck",
                    mins(t.silent_ms)
                )],
            ));
            continue;
        }
        if let Some(text) = &t.hold_on {
            out.push(f(
                format!("wait-owner:{}", t.id),
                "wait",
                Severity::Note,
                format!(
                    "#{} is {} and waits on your approval of {text}; nothing runs until it is approved",
                    t.id, t.state
                ),
                vec![format!(
                    "no progress for {} min, not counted as silent or stuck",
                    mins(t.silent_ms)
                )],
            ));
        }
        if let Some(text) = &t.never_starts {
            out.push(f(
                format!("wait-never:{}", t.id),
                "wait",
                Severity::Note,
                format!(
                    "#{} is {} and waits on a slot that {text}; a config change ends it",
                    t.id, t.state
                ),
                vec![format!(
                    "no progress for {} min, not counted as stuck",
                    mins(t.silent_ms)
                )],
            ));
        }
        if let Some((what, ms)) = &t.waiting {
            if *ms > l.wait_ms {
                // The work ahead of this task, and the whole queue (for the aged-wait note).
                // A check holder's run is one job of a full-CI check that runs for hours, so it
                // gives no bound: only a quiet queue or the aged-wait note applies.
                let bound = t
                    .holders
                    .as_ref()
                    .filter(|h| !h.check)
                    .map(|h| (h.position as u64).saturating_mul(h.run_ms).max(l.wait_ms));
                let queue_bound = t.holders.as_ref().filter(|h| !h.check).map(|h| {
                    (h.queue_depth as u64)
                        .saturating_mul(h.run_ms)
                        .max(l.wait_ms)
                });
                let quiet = t
                    .holders
                    .as_ref()
                    .is_none_or(|h| h.last_grant_ms >= l.wait_ms);
                let held_in_time = t.holders.as_ref().is_some_and(|h| h.live_in_time);
                // A fresh grant means the queue is moving: however long the cumulative wait,
                // it is an aged-wait note (decision 1620), not a warning. Neither is a wait
                // behind live holders inside their measured time (decision 4806).
                if quiet && held_in_time {
                    out.push(f(
                        format!("wait-held:{}", t.id),
                        "wait",
                        Severity::Note,
                        format!("#{} has waited {} min for {what}", t.id, mins(*ms)),
                        vec![format!(
                            "#{} is {}; every holder is alive and inside its measured time",
                            t.id, t.state
                        )],
                    ));
                } else if quiet {
                    let mut ev = vec![format!("#{} is {}; the wait is `{what}`", t.id, t.state)];
                    if let Some(h) = &t.holders {
                        let bound_text = match bound {
                            Some(b) => format!("{} min", mins(b)),
                            None => "none: a full-CI check holds the pool".to_string(),
                        };
                        ev.push(format!(
                            "newest holder grant {} min ago, longest holder run {} min, position {}, bound {bound_text}",
                            mins(h.last_grant_ms),
                            mins(h.run_ms),
                            h.position,
                        ));
                    }
                    out.push(f(
                        format!("stuck:wait:{}", t.id),
                        "stuck",
                        Severity::Warn,
                        format!("#{} has waited {} min for {what}", t.id, mins(*ms)),
                        ev,
                    ));
                } else if *ms > l.aged_wait_ms {
                    // Progressing holders do not hide a wait past a bound: the note names it
                    // (decision 3980). Position is at most depth, so the whole-queue bound is
                    // the larger one and is named first.
                    let passed: Vec<String> = [("whole-queue", queue_bound), ("position", bound)]
                        .into_iter()
                        .filter_map(|(name, b)| {
                            let b = b.filter(|b| *ms > *b)?;
                            Some(format!("the {name} bound {} min", mins(b)))
                        })
                        .collect();
                    let mut summary = format!(
                        "#{} has waited {} min for {what}; holders are progressing",
                        t.id,
                        mins(*ms)
                    );
                    if !passed.is_empty() {
                        summary += &format!(", and that is past {}", passed.join(" and "));
                    }
                    let mut ev = vec![format!("#{} is {}; the wait is `{what}`", t.id, t.state)];
                    if let Some(b) = queue_bound {
                        ev.push(format!("whole-queue bound {} min", mins(b)));
                    }
                    if let Some(h) = t.holders.as_ref().filter(|h| !h.check) {
                        ev.push(format!(
                            "position {} of {} in line, longest holder run {} min, newest grant {} min ago",
                            h.position,
                            h.queue_depth,
                            mins(h.run_ms),
                            mins(h.last_grant_ms),
                        ));
                    }
                    out.push(f(
                        format!("stuck:aged-wait:{}", t.id),
                        "stuck",
                        Severity::Note,
                        summary,
                        ev,
                    ));
                }
                continue;
            }
        }
        if t.is_step {
            // A landing under a base freeze waits by design; failures:red names the freeze.
            let frozen = under_freeze(x, t);
            let round = x.rounds.iter().find(|r| r.task == t.id);
            let rounds = round.map_or(0, |r| r.rounds);
            let hi = t.typical_hi_ms.unwrap_or(0);
            let floor = if t.state == "landing" {
                l.long_landing_min_ms
            } else {
                l.long_min_ms
            };
            let long = hi.saturating_mul(l.long_factor).max(floor);
            // Waits for rationed capacity are not the task's own time, and a wait for a runner
            // pool unit is judged by stuck:wait.
            let ci_progress = if t.state == "landing" {
                t.ci_progress_ms
            } else {
                0
            };
            let capacity_wait = if t.grant_wait {
                t.in_state_ms
            } else {
                t.capacity_wait_ms
            };
            let working = t
                .in_state_ms
                .saturating_sub(capacity_wait)
                .saturating_sub(ci_progress);
            let too_long = working > long && !t.pool_wait;
            let too_many = rounds > l.checks_max;
            // A landing queued to land waits for the next batch, which cannot form while the
            // GitHub pool is full (#2057); stuck:landing-queue judges that wait.
            if (too_long || too_many) && !frozen && !t.queued_to_land {
                let mut ev = vec![
                    format!(
                        "in {} {} min, of which {} min waiting for capacity (a GitHub runner, a node or a slot); working {} min, limit {} min",
                        t.state,
                        mins(t.in_state_ms),
                        mins(t.capacity_wait_ms),
                        mins(working),
                        mins(long)
                    ) + &if ci_progress > 0 {
                        format!(" (CI progress not counted: {} min)", mins(ci_progress))
                    } else {
                        String::new()
                    },
                    format!(
                        "{rounds} full check rounds in this run (limit {}), attempt {}",
                        l.checks_max,
                        round.map_or(0, |r| r.attempt)
                    ),
                ];
                if let Some(r) = round {
                    for c in &r.last_checks {
                        ev.push(format!("check: {c}"));
                    }
                    for c in &r.remote {
                        ev.push(format!("remote run: {c}"));
                    }
                }
                ev.push(format!("no progress for {} min", mins(t.silent_ms)));
                out.push(f(
                    format!("stuck:long:{}", t.id),
                    "stuck",
                    Severity::Warn,
                    format!(
                        "#{} has been {} for {} min over {rounds} check round(s), whatever its activity",
                        t.id,
                        t.state,
                        mins(t.in_state_ms)
                    ),
                    ev,
                ));
            }
            // A GitHub run polled long ago is no longer counted as working: name it.
            if let Some(r) = round {
                let stale: Vec<&(String, u64)> = r
                    .stale_polls
                    .iter()
                    .filter(|(id, _)| !r.replaced_polls.contains(id))
                    .collect();
                if let Some((run, age)) = stale.first() {
                    out.push(f(
                        format!("remote-run-poll-stale:{}", t.id),
                        "stuck",
                        Severity::Warn,
                        format!(
                            "#{}'s GitHub run {run} was last polled {} min ago and is no longer counted as working",
                            t.id,
                            mins(*age)
                        ),
                        stale
                            .iter()
                            .map(|(id, a)| format!("run {id}: last polled {} min ago", mins(*a)))
                            .collect(),
                    ));
                }
            }
            // Without history for the step, only the floor applies: a landing runs whole
            // suites, so its floor is the long-landing one.
            let limit = match t.typical_hi_ms {
                Some(hi) => hi.saturating_mul(l.stuck_factor).max(l.stuck_min_ms),
                None if t.state == "landing" => l.long_landing_min_ms.max(l.stuck_min_ms),
                None => l.stuck_min_ms,
            };
            // A queue behind a batch that progresses is waiting its turn. Behind a silent
            // batch, or with none, it is reported.
            let ahead = x
                .open_batches
                .iter()
                .filter(|b| b.tasks.contains(&t.id))
                .min_by_key(|b| b.quiet_ms);
            let waited = t
                .pause_ended_ago_ms
                .map_or(t.in_state_ms, |ago| ago.min(t.in_state_ms));
            if t.queued_to_land
                && ahead.is_none_or(|b| b.quiet_ms >= l.stuck_min_ms)
                && !t.queue_held
                && t.hold_on.is_none()
                && t.state == "landing"
                && waited > limit
                && t.silent_ms >= l.stuck_min_ms
                && !t.pool_wait
                && !frozen
            {
                let mut ev = vec![format!(
                    "queued to land, no progress for {} min",
                    mins(t.silent_ms)
                )];
                if let Some(b) = ahead {
                    ev.push(format!(
                        "batch #{} ahead has made no progress for {} min",
                        b.batch,
                        mins(b.quiet_ms)
                    ));
                }
                out.push(f(
                    format!("stuck:landing-queue:{}", t.id),
                    "stuck",
                    Severity::Warn,
                    format!(
                        "#{} has waited to land for {} min with no batch forming (limit {} min)",
                        t.id,
                        mins(waited),
                        mins(limit)
                    ),
                    ev,
                ));
            }
            if t.grant_wait && t.in_state_ms > l.wait_ms {
                out.push(f(
                    format!("stuck:wait:{}", t.id),
                    "stuck",
                    Severity::Warn,
                    format!(
                        "#{} has waited {} min for GitHub runner units",
                        t.id,
                        mins(t.in_state_ms)
                    ),
                    vec![format!(
                        "#{} is {}; it waits for GitHub runner units",
                        t.id, t.state
                    )],
                ));
            }
            // Slot and runner waits are not the step's own silence: those past do not count
            // toward the limit, and the one open now is stuck:wait's to judge.
            let waits_for_capacity = t
                .waiting
                .as_ref()
                .is_some_and(|(on, _)| is_capacity_wait(on, None));
            if t.in_state_ms.saturating_sub(t.capacity_wait_ms) > limit
                && t.silent_ms >= l.stuck_min_ms
                && !waits_for_capacity
                && !x.run_waits.contains(&t.id)
                && !t.pool_wait
                && !t.grant_wait
                && !frozen
                && !t.queued_to_land
                && t.hold_on.is_none()
                && t.never_starts.is_none()
            {
                let (usual, why) = match t.typical_hi_ms {
                    Some(hi) => (
                        format!("usually at most {} min", mins(hi)),
                        format!(
                            "limit {} x {} min = {} min",
                            l.stuck_factor,
                            mins(hi),
                            mins(limit)
                        ),
                    ),
                    None => (
                        "no history for this step".to_string(),
                        format!("limit {} min (no history for this step)", mins(limit)),
                    ),
                };
                out.push(f(
                    format!("stuck:task:{}", t.id),
                    "stuck",
                    Severity::Warn,
                    format!(
                        "#{} has been {} for {} min, {usual}, with no progress for {} min",
                        t.id,
                        t.state,
                        mins(t.in_state_ms),
                        mins(t.silent_ms)
                    ),
                    vec![why],
                ));
            }
        }
    }
    if x.queued > 0
        && x.free_slots
        && x.running == 0
        && !x.paused
        && x.queued_oldest_ms > l.queue_idle_ms
    {
        out.push(f(
            "stuck:queue".into(),
            "stuck",
            Severity::Severe,
            format!(
                "{} queued, slots free, nothing started for {} min",
                x.queued,
                mins(x.queued_oldest_ms)
            ),
            vec![],
        ));
    }
    for (t, ms) in &x.silent_hosts {
        // A host waiting on a resource is reported by stuck:wait, not as silent.
        // A host held for the owner's approval waits for a decision, not a resource.
        // A land step queued to land waits its turn (s1611).
        let task = x.tasks.iter().find(|k| k.id == *t);
        let waiting = task.is_some_and(|k| {
            k.waiting.is_some()
                || k.held
                || k.queued_to_land
                || k.pool_only_wait
                || k.grant_wait
                || k.provider_pause.is_some()
                || k.base_red.is_some()
                || k.workflow_approval.is_some()
        });
        let limit = if task.is_some_and(|k| k.suites_running) {
            l.suites_silent_ms
        } else {
            l.host_silent_ms
        };
        if *ms > limit && !waiting {
            let restarted = x
                .silent_restarts
                .iter()
                .find(|(id, _)| id == t)
                .map_or_else(String::new, |(_, n)| {
                    format!("; restarted {n} times as silent in the retry window")
                });
            out.push(f(
                format!("stuck:host:{t}"),
                "stuck",
                Severity::Warn,
                format!(
                    "the step host of #{t} is alive but silent for {} min{restarted}",
                    mins(*ms)
                ),
                vec![],
            ));
        }
    }
    // overloaded
    let slow: Vec<&(u64, String, u64)> = x
        .slot_waits
        .iter()
        .filter(|(_, _, ms)| *ms > l.slot_wait_ms)
        // A landed task waits for nothing, whatever still names it (s4967).
        .filter(|(id, _, _)| !x.tasks.iter().any(|t| t.id == *id && t.state == "landed"))
        .collect();
    let cpu_listed = slow.iter().any(|(_, s, _)| is_cpu_cause(s));
    if !slow.is_empty() {
        let mut evidence: Vec<String> = slow
            .iter()
            .map(|(t, s, ms)| {
                let held = if is_cpu_cause(s) {
                    "; held by the CPU gate"
                } else {
                    ""
                };
                format!("#{t} waits {} min for {s}{held}", mins(*ms))
            })
            .collect();
        let pool_waits = slow
            .iter()
            .any(|(t, s, _)| !is_cpu_cause(s) && is_pool_wait(x, *t, s));
        // Name the urgent tasks holding the pool, so the owner sees why the others wait.
        if pool_waits {
            evidence.extend(x.pool_urgent.iter().map(|(t, ms)| {
                format!(
                    "urgent #{t} holds a GitHub runner, out for {} min",
                    mins(*ms)
                )
            }));
        }
        evidence.extend(x.slot_holders.iter().map(|h| {
            let units: Vec<String> = h.units.iter().map(|(r, n)| format!("{r}={n}")).collect();
            let pid = match h.pid {
                0 => "unknown".to_string(),
                p => p.to_string(),
            };
            format!(
                "not a task's: {} (pid {pid}) holds {} for {} min",
                h.label,
                units.join(", "),
                mins(h.held_ms)
            )
        }));
        let saturated = saturated_pool(x, l, &slow);
        let (severity, summary) = if saturated {
            (
                Severity::Note,
                format!(
                    "{} tasks wait for a full GitHub pool behind an urgent task; it is draining",
                    slow.len()
                ),
            )
        } else {
            (
                Severity::Warn,
                format!("{} tasks wait long for a slot", slow.len()),
            )
        };
        out.push(f(
            "overloaded:slots".into(),
            "overloaded",
            severity,
            summary,
            evidence,
        ));
    }
    // An assumed-busy reading is a placeholder, not a measurement: no finding.
    if let Some(p) = x.load_pct.filter(|p| !x.load_assumed && *p >= l.load_pct) {
        // A high reading alone is expected during batches: only a task waiting for a
        // slot makes it worth a finding (stage s4127, decision 3878).
        if !slow.is_empty() {
            let summary = format!("the machine is at {p}% load");
            let mut evidence = match x.load_source {
                Some(src) => vec![format!("CPU reading from {src}")],
                None => vec![],
            };
            evidence.push("with tasks wait long for a slot".into());
            out.push(f(
                "overloaded:load".into(),
                "overloaded",
                Severity::Warn,
                summary,
                evidence,
            ));
        }
    }
    if x.stall_ms >= l.stall_ms {
        out.push(f(
            "overloaded:disk".into(),
            "overloaded",
            Severity::Warn,
            format!("file creates on a disk take {} ms", x.stall_ms),
            vec![],
        ));
    }
    let frozen: Vec<&(Option<u64>, u64)> = x
        .frozen_launches
        .iter()
        .filter(|(_, ms)| *ms > l.frozen_launch_ms)
        .collect();
    if !frozen.is_empty() {
        let mut ev: Vec<String> = frozen
            .iter()
            .map(|(t, ms)| {
                format!(
                    "{} launching for {} s",
                    t.map_or("a step host".to_string(), |t| format!("#{t}")),
                    ms / 1000
                )
            })
            .collect();
        if x.syspolicyd_down {
            ev.push("syspolicyd is not running".into());
        }
        out.push(f(
            "overloaded:launches".into(),
            "overloaded",
            Severity::Severe,
            format!("{} step hosts do not finish launching", frozen.len()),
            ev,
        ));
    }
    for (dir, n, secs) in blocked_compiles(&x.procs, l.blocked_compile_ms / 1000) {
        if n >= l.blocked_compiles {
            out.push(f(
                format!("overloaded:blocked-compiles:{dir}"),
                "overloaded",
                Severity::Severe,
                format!(
                    "{n} compiles have sat in uninterruptible wait for up to {} min with no CPU, listing `{dir}`",
                    secs / 60
                ),
                vec![
                    format!("their `-L dependency=` is `{dir}`; a build directory with hundreds of thousands of files stalls rustc's directory listing"),
                    "check the size of that directory's own entry (`ls -ld`); rename it aside to unblock them".into(),
                ],
            ));
        }
    }
    if let Some(m) = x.mem_free_mb.filter(|m| *m < l.mem_free_mb) {
        out.push(f(
            "overloaded:memory".into(),
            "overloaded",
            Severity::Warn,
            format!("{m} MB of memory free"),
            vec![],
        ));
    }
    if x.cpu_gate_held_ms >= l.cpu_gate_ms && !cpu_listed {
        out.push(f(
            "overloaded:cpu-gate".into(),
            "overloaded",
            Severity::Warn,
            format!(
                "the CPU gate has held work back for {} min",
                mins(x.cpu_gate_held_ms)
            ),
            vec![],
        ));
    }
    // failures not addressed
    let undiagnosed: Vec<u64> = x
        .failed
        .iter()
        .filter(|t| t.undiagnosed && t.failed_ms > l.undiagnosed_ms)
        .map(|t| t.task)
        .collect();
    if !undiagnosed.is_empty() {
        out.push(f(
            "failures:undiagnosed".into(),
            "failures",
            Severity::Warn,
            format!("failed without a diagnosis: {}", list(&undiagnosed)),
            vec![],
        ));
    }
    let handed: Vec<u64> = x
        .failed
        .iter()
        .filter(|t| {
            t.handed_off_ms > 0 && l.handoff_ttl_ms > 0 && t.handed_off_ms > l.handoff_ttl_ms
        })
        .map(|t| t.task)
        .collect();
    if !handed.is_empty() {
        out.push(f(
            "failures:handed-off".into(),
            "failures",
            Severity::Warn,
            format!(
                "handed to the owner and unanswered past the limit: {}",
                list(&handed)
            ),
            vec![],
        ));
    }
    let old: Vec<&(u64, u64, u64)> = x
        .pending_diagnoses
        .iter()
        .filter(|(_, _, age)| *age > l.pending_diagnosis_ms)
        .collect();
    if !old.is_empty() {
        out.push(f(
            "failures:pending-diagnosis".into(),
            "failures",
            Severity::Warn,
            format!("{} diagnoses wait for the owner", old.len()),
            old.iter()
                .map(|(id, t, age)| {
                    let mut line = format!("diagnosis #{id} of #{t}, {} min old", mins(*age));
                    if let Some((_, ask)) = x.pending_diagnosis_asks.iter().find(|(i, _)| i == id) {
                        line.push_str(&format!("; it asks: {ask}"));
                    }
                    line
                })
                .collect(),
        ));
    }
    let mut by_sig: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    for t in &x.failed {
        if !t.signature.is_empty() {
            by_sig.entry(&t.signature).or_default().push(t.task);
        }
    }
    for (sig, ids) in by_sig {
        if ids.len() >= l.same_failure {
            out.push(f(
                format!("failures:same:{sig}"),
                "failures",
                Severity::Warn,
                format!("the same failure on {} tasks: {sig}", ids.len()),
                vec![format!("tasks {}", list(&ids))],
            ));
        }
    }
    for (what, ms) in &x.red {
        if *ms > l.red_ms {
            let mut ev = vec![];
            if let Some(fz) = what
                .strip_prefix("landing:")
                .and_then(|p| x.freezes.iter().find(|f| f.project == p))
            {
                ev.push(format!("cause: {}", fz.reason));
                ev.push(format!(
                    "{} landing tasks wait on the freeze: {}",
                    fz.tasks.len(),
                    list(&fz.tasks)
                ));
                ev.push(match fz.fix_task {
                    Some(id) => format!("fix: task #{id}"),
                    None => "fix: none filed yet, the base's red must be fixed".to_string(),
                });
            }
            out.push(f(
                format!("failures:red:{what}"),
                "failures",
                Severity::Severe,
                format!("{what} has been red for {} min", mins(*ms)),
                ev,
            ));
        }
    }
    if x.update_failures >= l.update_failures {
        out.push(f(
            "failures:update".into(),
            "failures",
            Severity::Severe,
            format!(
                "the self-update failed {} times in a row",
                x.update_failures
            ),
            vec![],
        ));
    }
    // the daemon itself
    if x.restarts >= l.restarts {
        out.push(f(
            "daemon:restarts".into(),
            "daemon",
            Severity::Severe,
            format!("the daemon restarted {} times lately", x.restarts),
            vec![],
        ));
    }
    if let Some(exe) = &x.off_bundle {
        out.push(f(
            "daemon:off-bundle".into(),
            "daemon",
            Severity::Warn,
            "masond is not running from the coordinator bundle".into(),
            vec![format!(
                "it runs from {exe}; macOS may not apply its Local Network permission there \
                 (docs/nodes.md, \"The coordinator\"). The launchd loader in bootstrap/ may be \
                 older than the bundle support"
            )],
        ));
    }
    if x.late_loops >= l.late_loops {
        out.push(f(
            "daemon:late-loop".into(),
            "daemon",
            Severity::Warn,
            format!("the event loop woke late {} times lately", x.late_loops),
            late_evidence(x),
        ));
    }
    for (kind, p95) in &x.slow_pages {
        out.push(f(
            format!("daemon:slow-view:{kind}"),
            "daemon",
            Severity::Warn,
            format!(
                "the {kind} page has taken over 5 s to reach the monitor for 10 minutes \
                 (95th percentile {:.1} s)",
                *p95 as f64 / 1000.0
            ),
            vec!["`mason health pipeline` lists the slow views and the read held longest".into()],
        ));
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

/// What the worst late wake saw; nothing when no stall length is known.
fn late_evidence(x: &Facts) -> Vec<String> {
    if x.late_worst_ms == 0 {
        return vec![];
    }
    let stall = if matches!(x.late_work.as_str(), "" | "none" | "unknown") {
        format!(
            "worst stall {} ms, no work marked on the loop during it",
            x.late_worst_ms
        )
    } else {
        format!(
            "worst stall {} ms, work on the loop: {}",
            x.late_worst_ms, x.late_work
        )
    };
    let load = x.late_load.map_or_else(
        || "unknown".to_string(),
        |p| format!("{p}% (1-minute average)"),
    );
    let marks = if x.late_marks.is_empty() {
        "none".to_string()
    } else {
        x.late_marks.join(", ")
    };
    vec![
        stall,
        format!("load at that stall: {load}; marked during it: {marks}"),
    ]
}

/// The findings not handled within the cooldown. `handled` is (key, when it was handled).
pub fn fresh(
    findings: &[Finding],
    handled: &[(String, u64)],
    now: u64,
    cooldown_ms: u64,
) -> Vec<Finding> {
    findings
        .iter()
        .filter(|fd| fd.severity != Severity::Note)
        .filter(|fd| {
            !handled
                .iter()
                .any(|(k, at)| *k == fd.key && now.saturating_sub(*at) < cooldown_ms)
        })
        .cloned()
        .collect()
}

/// Whether the report is severe: the session then runs on a stronger tier.
pub fn severe(findings: &[Finding]) -> bool {
    findings.iter().any(|f| f.severity == Severity::Severe)
}

/// Why nothing can land for MASON's own project, or `None` when the pipeline could take in a
/// task and heal itself. The daemon asks this itself: the session's word is not enough.
pub fn cannot_land(x: &Facts, l: &Limits) -> Option<String> {
    if x.launch_blocked {
        return Some("step hosts cannot launch".into());
    }
    if x.update_blocked {
        return Some("the self-update cannot take over".into());
    }
    if x.landing_failed >= l.cannot_land && x.landed == 0 {
        return Some(format!(
            "landing failed for {} tasks and nothing landed",
            x.landing_failed
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn family_drops_a_trailing_instance() {
        assert_eq!(family("stuck:task:126"), "stuck:task");
        assert_eq!(family("stuck:host:1743"), "stuck:host");
        assert_eq!(
            family("stuck:task:landing-yield"),
            "stuck:task:landing-yield"
        );
        assert_eq!(family("threshold"), "threshold");
        assert_eq!(family("stuck:queue"), "stuck:queue");
    }

    use super::*;

    fn keys(v: &[Finding]) -> Vec<String> {
        v.iter().map(|f| f.key.clone()).collect()
    }

    fn l() -> Limits {
        Limits::default()
    }

    #[test]
    fn load_finding_names_a_known_source() {
        let x = Facts {
            load_pct: Some(99),
            load_source: Some("loadavg"),
            slot_waits: vec![(3, "compile".into(), H)],
            ..Default::default()
        };
        let out = judge(&x, &l());
        let f = out.iter().find(|f| f.key == "overloaded:load").unwrap();
        assert_eq!(f.summary, "the machine is at 99% load");
        assert!(f.evidence.iter().any(|e| e.contains("loadavg")));
    }

    #[test]
    fn a_landed_task_is_not_waiting_for_a_slot() {
        let x = |state: &str| Facts {
            tasks: vec![TaskFact {
                id: 0,
                state: state.into(),
                ..Default::default()
            }],
            slot_waits: vec![(0, "compile".into(), 78_148 * MIN)],
            ..Default::default()
        };
        let slots = |state| {
            judge(&x(state), &l())
                .iter()
                .any(|f| f.key == "overloaded:slots")
        };
        assert!(!slots("landed"));
        assert!(slots("developing"));
    }

    fn rustc(pid: u32, state: &str, elapsed_s: u64, cpu_s: u64, dir: &str) -> ProcFact {
        ProcFact {
            pid,
            state: state.into(),
            elapsed_s,
            cpu_s,
            command: format!("/x/bin/rustc --crate-name a -L dependency={dir} src/lib.rs"),
        }
    }

    #[test]
    fn many_compiles_in_uninterruptible_wait_name_their_directory() {
        let dir = "/c/mason-target.noindex/base-cargo-workspace/debug/deps";
        let mut procs: Vec<ProcFact> = (1..=5).map(|i| rustc(i, "U", 2760, 3, dir)).collect();
        // Busy, sleeping and too-young ones do not count.
        procs.push(rustc(10, "R", 2760, 2000, dir));
        procs.push(rustc(11, "U", 30, 0, dir));
        procs.push(rustc(12, "U", 2760, 3, "/c/other/debug/deps"));
        let x = Facts {
            procs,
            ..Default::default()
        };
        let out = judge(&x, &l());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].key, format!("overloaded:blocked-compiles:{dir}"));
        assert!(out[0].summary.starts_with("5 compiles"));
        assert!(out[0].summary.contains(dir));
        // Fewer than the limit: quiet.
        let x = Facts {
            procs: vec![rustc(1, "U", 2760, 3, dir)],
            ..Default::default()
        };
        assert!(judge(&x, &l()).is_empty());
        // A space in a folder's name: two folders, each under the limit, are not counted as one.
        let a = "/u/Library/Application Support/mason/a/debug/deps";
        let b = "/u/Library/Application Support/mason/b/debug/deps";
        let mut procs: Vec<ProcFact> = (1..=3).map(|i| rustc(i, "U", 2760, 3, a)).collect();
        procs.extend((4..=6).map(|i| rustc(i, "U", 2760, 3, b)));
        let x = Facts {
            procs: procs.clone(),
            ..Default::default()
        };
        assert!(judge(&x, &l()).is_empty());
        // One over the limit is named in full.
        procs.push(rustc(7, "U", 2760, 3, a));
        let x = Facts {
            procs,
            ..Default::default()
        };
        let out = judge(&x, &l());
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].key, format!("overloaded:blocked-compiles:{a}"));
        assert!(out[0].summary.starts_with("4 compiles"));
        assert!(out[0].summary.contains(a));
    }

    #[test]
    fn ps_rows_parse() {
        let v = parse_ps("  42 U     46:00 0:01.50 /x/rustc -L dependency=/d/deps a.rs\n 7 Ss 1-02:03:04 10:00 launchd\njunk\n");
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].pid, v[0].elapsed_s, v[0].cpu_s), (42, 2760, 1));
        assert_eq!(dependency_dir(&v[0].command), Some("/d/deps"));
        for (command, dir) in [
            (
                "rustc -Ldependency=/a b/deps --cap-lints allow",
                "/a b/deps",
            ),
            ("rustc -L dependency=/a b/deps", "/a b/deps"),
            ("rustc -L dependency=/a b/deps /s t/a.rs", "/a b/deps"),
        ] {
            assert_eq!(dependency_dir(command), Some(dir), "{command}");
        }
        assert_eq!(v[1].elapsed_s, 93_784);
    }

    #[test]
    fn a_busy_task_in_one_state_for_hours_is_stuck_long() {
        let task = |in_state_ms| TaskFact {
            id: 5,
            state: "developing".into(),
            is_step: true,
            in_state_ms,
            typical_hi_ms: Some(20 * MIN),
            silent_ms: MIN,
            waiting: None,
            holders: None,
            pool_wait: false,
            pool_only_wait: false,
            grant_wait: false,
            capacity_wait_ms: 0,
            held: false,
            queued_to_land: false,
            queue_held: false,
            pause_ended_ago_ms: None,
            suites_running: false,
            ci_progress_ms: 0,
            provider_pause: None,
            hold_on: None,
            never_starts: None,
            base_red: None,
            workflow_approval: None,
        };
        let x = |t: TaskFact, rounds: u32| Facts {
            tasks: vec![t],
            rounds: vec![RoundFact {
                task: 5,
                rounds,
                attempt: 2,
                last_checks: vec!["red (3 failing)".into()],
                remote: Vec::new(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(judge(&x(task(5 * H), 2), &l()).is_empty());
        let out = judge(&x(task(7 * H), 2), &l());
        assert_eq!(keys(&out), vec!["stuck:long:5".to_string()]);
        assert_eq!(out[0].severity, Severity::Warn);
        assert!(out[0].evidence.iter().any(|e| e.contains("attempt 2")));
        // The 7th round without submitting, at any age.
        assert!(judge(&x(task(MIN), 6), &l()).is_empty());
        assert_eq!(
            keys(&judge(&x(task(MIN), 7), &l())),
            vec!["stuck:long:5".to_string()]
        );
        // Landing has a shorter floor.
        let mut t = task(3 * H);
        t.state = "landing".into();
        t.typical_hi_ms = None;
        assert_eq!(
            keys(&judge(&x(t, 0), &l())),
            vec!["stuck:long:5".to_string()]
        );
    }

    /// A develop run 900 minutes in its state, against a limit of 815.
    fn long_develop(capacity_min: u64, pool_wait: bool, rounds: u32) -> Vec<Finding> {
        let limits = Limits {
            long_min_ms: 815 * MIN,
            ..l()
        };
        let x = Facts {
            tasks: vec![TaskFact {
                id: 5,
                state: "developing".into(),
                is_step: true,
                in_state_ms: 900 * MIN,
                typical_hi_ms: None,
                silent_ms: MIN,
                waiting: pool_wait.then(|| ("a GitHub runner".into(), 30 * MIN)),
                holders: None,
                pool_wait,
                pool_only_wait: false,
                grant_wait: false,
                capacity_wait_ms: capacity_min * MIN,
                held: false,
                queued_to_land: false,
                queue_held: false,
                pause_ended_ago_ms: None,
                suites_running: false,
                ci_progress_ms: 0,
                provider_pause: None,
                hold_on: None,
                never_starts: None,
                base_red: None,
                workflow_approval: None,
            }],
            rounds: vec![RoundFact {
                task: 5,
                rounds,
                ..Default::default()
            }],
            ..Default::default()
        };
        judge(&x, &limits)
    }

    #[test]
    fn stuck_long_does_not_count_capacity_waits() {
        assert!(long_develop(850, false, 0).is_empty());
        let out = long_develop(50, false, 0);
        assert_eq!(keys(&out), ["stuck:long:5"]);
        assert!(
            out[0].evidence[0].starts_with("in developing 900 min, of which 50 min waiting for"),
            "{:?}",
            out[0].evidence
        );
        assert!(out[0].evidence[0].ends_with("working 850 min, limit 815 min"));
    }

    #[test]
    fn a_slot_wait_is_neither_a_silent_host_nor_a_stuck_task() {
        let judged = |waiting: Option<u64>, capacity_min: u64| {
            let x = Facts {
                tasks: vec![TaskFact {
                    id: 3767,
                    state: "testing".into(),
                    is_step: true,
                    in_state_ms: 192 * MIN,
                    typical_hi_ms: Some(52 * MIN),
                    silent_ms: 58 * MIN,
                    waiting: waiting.map(|m| {
                        let on = "base check: Waiting for test-suite slot: 4th in line";
                        (on.into(), m * MIN)
                    }),
                    capacity_wait_ms: capacity_min * MIN,
                    ..Default::default()
                }],
                silent_hosts: vec![(3767, 58 * MIN)],
                ..Default::default()
            };
            judge(&x, &l())
        };
        assert!(judged(Some(58), 58).is_empty());
        assert_eq!(keys(&judged(Some(121), 121)), ["stuck:wait:3767"]);
        // A past wait does not count toward the task's limit.
        assert_eq!(keys(&judged(None, 58)), ["stuck:host:3767"]);
        assert_eq!(
            keys(&judged(None, 0)),
            ["stuck:host:3767", "stuck:task:3767"]
        );
    }

    #[test]
    fn a_pool_wait_past_the_limit_is_stuck_wait_only() {
        // A short current wait: stuck:long stays quiet while the pool wait lasts.
        assert!(long_develop(0, true, 0).is_empty());
        let x = Facts {
            tasks: vec![TaskFact {
                id: 5,
                state: "developing".into(),
                is_step: true,
                in_state_ms: 900 * MIN,
                waiting: Some(("a GitHub runner".into(), 850 * MIN)),
                pool_wait: true,
                pool_only_wait: false,
                grant_wait: false,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(keys(&judge(&x, &l())), ["stuck:wait:5"]);
    }

    #[test]
    fn the_seventh_check_round_is_stuck_long_whatever_the_waits() {
        for (capacity, pool_wait) in [(0, false), (900, false), (900, true)] {
            assert_eq!(
                keys(&long_develop(capacity, pool_wait, 7)),
                ["stuck:long:5"]
            );
        }
    }

    #[test]
    fn capacity_waits_are_totalled_from_the_wait_events() {
        let task = TaskId(5);
        let start = |at, task, class: &str, on: &str| Event {
            at: crate::Timestamp(at),
            kind: EventKind::WaitStarted {
                task,
                on: on.into(),
                class: Some(class.into()),
            },
        };
        let end = |at| Event {
            at: crate::Timestamp(at),
            kind: EventKind::WaitEnded { task },
        };
        let events = [
            // Before the task entered its state.
            start(10, task, "gha", ""),
            end(90),
            start(100, task, "gha", ""),
            end(130),
            // Another task's wait.
            start(130, TaskId(6), "gha", ""),
            // The owner's, replaced by a compile wait, which a node wait replaces.
            start(140, task, "approval", ""),
            start(200, task, "compile", ""),
            start(210, task, "environment", "Waiting for a node: full"),
            end(215),
            start(220, task, "environment", "git is busy"),
            end(300),
            // Dropped by the run that starts at 330.
            start(310, task, "node:n1", ""),
            // Still open.
            start(400, task, "test-suite", ""),
        ];
        assert_eq!(
            capacity_wait_ms(&events, task, &[100, 330], 100, 407, &|_, _| 0),
            30 + 10 + 5 + 20 + 7
        );
    }

    #[test]
    fn stale_github_poll_raises_remote_run_poll_stale() {
        let mut x = Facts {
            tasks: vec![TaskFact {
                id: 5,
                state: "testing".into(),
                is_step: true,
                in_state_ms: 5 * MIN,
                typical_hi_ms: Some(20 * MIN),
                ..Default::default()
            }],
            rounds: vec![RoundFact {
                task: 5,
                ..Default::default()
            }],
            ..Default::default()
        };
        let none = judge(&x, &l());
        assert!(!none
            .iter()
            .any(|f| f.key.starts_with("remote-run-poll-stale")));
        x.rounds[0].stale_polls = vec![("987".into(), 28 * MIN)];
        let out = judge(&x, &l());
        let f = out
            .iter()
            .find(|f| f.key == "remote-run-poll-stale:5")
            .expect("finding");
        assert_eq!(f.severity, Severity::Warn);
        assert!(f.summary.contains("987") && f.summary.contains("28 min"));
    }

    #[test]
    fn a_stale_run_beside_a_polled_one_is_not_reported() {
        let mut x = Facts {
            tasks: vec![TaskFact {
                id: 5,
                state: "testing".into(),
                is_step: true,
                ..Default::default()
            }],
            rounds: vec![RoundFact {
                task: 5,
                stale_polls: vec![("987".into(), 28 * MIN)],
                replaced_polls: vec!["987".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(!keys(&judge(&x, &l())).contains(&"remote-run-poll-stale:5".to_string()));
        // A stale run of another step is still named, without the replaced one.
        x.rounds[0].stale_polls.push(("990".into(), 40 * MIN));
        let out = judge(&x, &l());
        let f = out
            .iter()
            .find(|f| f.key == "remote-run-poll-stale:5")
            .expect("finding");
        assert!(f.summary.contains("990"), "{}", f.summary);
        assert_eq!(f.evidence.len(), 1, "{:?}", f.evidence);
    }

    #[test]
    fn stuck_long_names_open_remote_runs() {
        let mut x = Facts {
            tasks: vec![TaskFact {
                id: 5,
                state: "developing".into(),
                is_step: true,
                in_state_ms: 7 * H,
                typical_hi_ms: Some(20 * MIN),
                silent_ms: 0,
                waiting: None,
                holders: None,
                pool_wait: false,
                pool_only_wait: false,
                grant_wait: false,
                capacity_wait_ms: 0,
                held: false,
                queued_to_land: false,
                queue_held: false,
                pause_ended_ago_ms: None,
                suites_running: false,
                ci_progress_ms: 0,
                provider_pause: None,
                hold_on: None,
                never_starts: None,
                base_red: None,
                workflow_approval: None,
            }],
            rounds: vec![RoundFact {
                task: 5,
                ..Default::default()
            }],
            ..Default::default()
        };
        let out = judge(&x, &l());
        assert!(!out[0].evidence.iter().any(|e| e.contains("remote")));
        x.rounds[0].remote =
            vec!["test step on node marmot, waiting false, polled 1 min ago".into()];
        let out = judge(&x, &l());
        assert_eq!(
            out[0]
                .evidence
                .iter()
                .filter(|e| e.contains("remote run"))
                .count(),
            1
        );
    }

    #[test]
    fn running_outside_the_bundle_is_a_finding_and_inside_it_is_not() {
        let mut x = Facts::default();
        assert!(judge(&x, &l()).is_empty());
        x.off_bundle = Some("/Volumes/sp/runtimes/abc/masond".into());
        let v = judge(&x, &l());
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].key, "daemon:off-bundle");
        assert!(v[0].evidence[0].contains("/Volumes/sp/runtimes/abc/masond"));
    }

    #[test]
    fn healthy_facts_give_no_findings() {
        assert!(judge(&Facts::default(), &l()).is_empty());
        let x = Facts {
            tasks: vec![TaskFact {
                id: 1,
                state: "developing".into(),
                is_step: true,
                in_state_ms: 10 * MIN,
                typical_hi_ms: Some(20 * MIN),
                silent_ms: MIN,
                waiting: None,
                holders: None,
                pool_wait: false,
                pool_only_wait: false,
                grant_wait: false,
                capacity_wait_ms: 0,
                held: false,
                queued_to_land: false,
                queue_held: false,
                pause_ended_ago_ms: None,
                suites_running: false,
                ci_progress_ms: 0,
                provider_pause: None,
                hold_on: None,
                never_starts: None,
                base_red: None,
                workflow_approval: None,
            }],
            load_pct: Some(40),
            ..Default::default()
        };
        assert!(judge(&x, &l()).is_empty());
    }

    #[test]
    fn a_silent_host_waiting_on_a_resource_is_not_stuck() {
        let mut t = TaskFact {
            id: 9,
            state: "developing".into(),
            is_step: true,
            in_state_ms: 2 * H,
            typical_hi_ms: None,
            silent_ms: 2 * H,
            waiting: Some(("exclusive".into(), 52 * MIN)),
            holders: None,
            pool_wait: false,
            pool_only_wait: false,
            grant_wait: false,
            capacity_wait_ms: 0,
            held: false,
            queued_to_land: false,
            queue_held: false,
            pause_ended_ago_ms: None,
            suites_running: false,
            ci_progress_ms: 0,
            provider_pause: None,
            hold_on: None,
            never_starts: None,
            base_red: None,
            workflow_approval: None,
        };
        let x = Facts {
            tasks: vec![t.clone()],
            silent_hosts: vec![(9, 2 * H)],
            ..Default::default()
        };
        assert!(!keys(&judge(&x, &l())).contains(&"stuck:host:9".to_string()));
        t.waiting = None;
        let x = Facts {
            tasks: vec![t],
            silent_hosts: vec![(9, 2 * H)],
            ..Default::default()
        };
        assert!(keys(&judge(&x, &l())).contains(&"stuck:host:9".to_string()));
    }

    #[test]
    fn a_step_waiting_for_grant_units_is_not_stuck_but_stays_a_wait() {
        let run = |grant_wait: bool, in_state: u64| {
            let x = Facts {
                tasks: vec![TaskFact {
                    id: 9,
                    state: "testing".into(),
                    is_step: true,
                    in_state_ms: in_state,
                    silent_ms: in_state,
                    typical_hi_ms: Some(10 * MIN),
                    grant_wait,
                    ..Default::default()
                }],
                silent_hosts: vec![(9, in_state)],
                ..Default::default()
            };
            keys(&judge(&x, &l()))
        };
        let waiting = run(true, 5 * H);
        for p in ["stuck:host:9", "stuck:task:9", "stuck:long:9"] {
            assert!(!waiting.contains(&p.to_string()), "{p}: {waiting:?}");
        }
        assert!(waiting.contains(&"stuck:wait:9".to_string()), "{waiting:?}");
        assert!(!run(true, 30 * MIN).contains(&"stuck:wait:9".to_string()));
        let silent = run(false, 5 * H);
        assert!(silent.contains(&"stuck:host:9".to_string()), "{silent:?}");
        assert!(silent.contains(&"stuck:task:9".to_string()), "{silent:?}");
    }

    #[test]
    fn a_silent_host_only_waiting_for_a_pool_unit_is_not_stuck() {
        let host = |pool_wait: bool, pool_only_wait: bool| {
            let x = Facts {
                tasks: vec![TaskFact {
                    id: 9,
                    state: "testing".into(),
                    is_step: true,
                    in_state_ms: 2 * H,
                    silent_ms: 2 * H,
                    pool_wait,
                    pool_only_wait,
                    ..Default::default()
                }],
                silent_hosts: vec![(9, 2 * H)],
                ..Default::default()
            };
            keys(&judge(&x, &l())).contains(&"stuck:host:9".to_string())
        };
        assert!(!host(true, true));
        assert!(host(false, false));
        // One granted, silent run plus one waiting request: still reported.
        assert!(host(true, false));
    }

    #[test]
    fn a_step_waiting_for_owner_approval_or_a_zero_slot_is_a_wait_note_not_stuck() {
        let mk = |hold_on: Option<&str>, never: Option<&str>| Facts {
            tasks: vec![TaskFact {
                id: 9,
                state: "testing".into(),
                is_step: true,
                in_state_ms: 10 * H,
                silent_ms: 10 * H,
                hold_on: hold_on.map(String::from),
                never_starts: never.map(String::from),
                ..Default::default()
            }],
            ..Default::default()
        };
        let none = judge(&mk(None, None), &l());
        assert!(keys(&none).contains(&"stuck:task:9".to_string()));
        let held = judge(
            &mk(Some("d11ad6d2da before its tests: touches .mason"), None),
            &l(),
        );
        assert!(!keys(&held).iter().any(|k| k.starts_with("stuck:task:9")));
        let n = held
            .iter()
            .find(|f| f.category == "wait")
            .expect("wait note");
        assert_eq!(n.severity, Severity::Note);
        assert!(
            n.summary.contains("your approval of d11ad6d2da"),
            "{}",
            n.summary
        );
        let never = judge(
            &mk(None, Some("can never start here: test-suite limit is 0")),
            &l(),
        );
        assert!(!keys(&never).iter().any(|k| k.starts_with("stuck:task:9")));
        assert!(never
            .iter()
            .any(|f| f.category == "wait" && f.summary.contains("can never start here")));
    }

    #[test]
    fn a_task_waiting_for_the_workflow_approval_is_a_note_not_stuck() {
        let text = format!(
            "environment problem, not the task's fault: no node can run `t`, and it {WORKFLOW_APPROVAL_MARK}; retrying"
        );
        let run = |approval: Option<String>| {
            judge(
                &Facts {
                    tasks: vec![TaskFact {
                        id: 9,
                        state: "testing".into(),
                        is_step: true,
                        in_state_ms: 10 * H,
                        silent_ms: 10 * H,
                        waiting: Some((text.clone(), 10 * H)),
                        workflow_approval: approval,
                        ..Default::default()
                    }],
                    silent_hosts: vec![(9, 10 * H)],
                    ..Default::default()
                },
                &l(),
            )
        };
        assert!(keys(&run(None)).contains(&"stuck:wait:9".to_string()));
        let out = run(workflow_approval_wait(&text));
        assert_eq!(keys(&out), vec!["wait-approval:9".to_string()]);
        assert_eq!(out[0].category, "wait");
        assert_eq!(out[0].severity, Severity::Note);
        assert!(
            out[0].summary.contains("`mason task approve-protected 9`"),
            "{}",
            out[0].summary
        );
    }

    #[test]
    fn workflow_approval_wait_matches_only_the_approval_text() {
        let text = format!("it {WORKFLOW_APPROVAL_MARK} as it is now");
        assert_eq!(workflow_approval_wait(&text), Some(text.clone()));
        for other in [
            "Waiting for a node",
            "compile",
            "environment problem, not the task's fault: disk full; retrying",
            "waiting for claude: paused by owner",
        ] {
            assert_eq!(workflow_approval_wait(other), None, "{other}");
        }
    }

    #[test]
    fn a_silent_host_held_for_approval_is_not_stuck() {
        let mut t = TaskFact {
            id: 9,
            state: "landing".into(),
            is_step: true,
            in_state_ms: 2 * H,
            silent_ms: 2 * H,
            held: true,
            ..Default::default()
        };
        let x = Facts {
            tasks: vec![t.clone()],
            silent_hosts: vec![(9, 2 * H)],
            ..Default::default()
        };
        assert!(!keys(&judge(&x, &l())).contains(&"stuck:host:9".to_string()));
        t.held = false;
        let x = Facts {
            tasks: vec![t],
            silent_hosts: vec![(9, 2 * H)],
            ..Default::default()
        };
        assert!(keys(&judge(&x, &l())).contains(&"stuck:host:9".to_string()));
    }

    #[test]
    fn a_land_step_queued_to_land_is_not_a_silent_host() {
        let mut t = TaskFact {
            id: 9,
            state: "landing".into(),
            is_step: true,
            in_state_ms: 2 * H,
            silent_ms: 2 * H,
            queued_to_land: true,
            ..Default::default()
        };
        let x = Facts {
            tasks: vec![t.clone()],
            silent_hosts: vec![(9, 2 * H)],
            ..Default::default()
        };
        assert!(!keys(&judge(&x, &l())).contains(&"stuck:host:9".to_string()));
        // In a running batch whose log is silent, it is still reported.
        t.queued_to_land = false;
        let x = Facts {
            tasks: vec![t],
            silent_hosts: vec![(9, 2 * H)],
            ..Default::default()
        };
        assert!(keys(&judge(&x, &l())).contains(&"stuck:host:9".to_string()));
    }

    #[test]
    fn a_landing_queued_to_land_is_judged_by_the_landing_queue_finding() {
        let mut t = TaskFact {
            id: 9,
            state: "landing".into(),
            is_step: true,
            in_state_ms: 12 * H,
            silent_ms: 12 * H,
            queued_to_land: true,
            ..Default::default()
        };
        let run = |t: &TaskFact| {
            keys(&judge(
                &Facts {
                    tasks: vec![t.clone()],
                    ..Default::default()
                },
                &l(),
            ))
        };
        let k = run(&t);
        assert!(!k.contains(&"stuck:task:9".to_string()));
        assert!(!k.contains(&"stuck:long:9".to_string()));
        assert!(k.contains(&"stuck:landing-queue:9".to_string()));
        t.queue_held = true;
        assert!(!run(&t).contains(&"stuck:landing-queue:9".to_string()));
        t.queue_held = false;
        // Queued long before a pause that has just ended: the time under it does not count.
        t.pause_ended_ago_ms = Some(MIN);
        assert!(!run(&t).contains(&"stuck:landing-queue:9".to_string()));
        t.pause_ended_ago_ms = Some(l().long_landing_min_ms.max(l().stuck_min_ms));
        assert!(!run(&t).contains(&"stuck:landing-queue:9".to_string()));
        t.pause_ended_ago_ms = Some(l().long_landing_min_ms.max(l().stuck_min_ms) + 1);
        assert!(run(&t).contains(&"stuck:landing-queue:9".to_string()));
        t.pause_ended_ago_ms = None;
        t.queued_to_land = false;
        let k = run(&t);
        assert!(k.contains(&"stuck:task:9".to_string()));
        assert!(k.contains(&"stuck:long:9".to_string()));
        assert!(!k.contains(&"stuck:landing-queue:9".to_string()));
        // Held for the owner's approval: an owner wait, not a queue with no batch forming.
        t.queued_to_land = true;
        t.hold_on = Some("303921c98a: touches .mason".into());
        let k = run(&t);
        assert!(k.contains(&"wait-owner:9".to_string()));
        assert!(!k.contains(&"stuck:landing-queue:9".to_string()));
    }

    /// #9 queued to land for 12 hours behind the open batches given.
    fn queued_behind(open_batches: Vec<OpenBatchFact>) -> Vec<Finding> {
        let x = Facts {
            tasks: vec![TaskFact {
                id: 9,
                state: "landing".into(),
                is_step: true,
                in_state_ms: 12 * H,
                silent_ms: 12 * H,
                queued_to_land: true,
                ..Default::default()
            }],
            open_batches,
            ..Default::default()
        };
        judge(&x, &l())
    }

    fn batch_ahead(quiet_ms: u64) -> OpenBatchFact {
        OpenBatchFact {
            batch: 2235,
            quiet_ms,
            tasks: vec![9],
        }
    }

    #[test]
    fn a_task_queued_behind_a_working_batch_is_not_stuck() {
        let k = keys(&queued_behind(vec![batch_ahead(MIN)]));
        assert!(!k.contains(&"stuck:landing-queue:9".to_string()), "{k:?}");
        // One working batch is enough beside a silent one.
        let k = keys(&queued_behind(vec![batch_ahead(5 * H), batch_ahead(MIN)]));
        assert!(!k.contains(&"stuck:landing-queue:9".to_string()), "{k:?}");
    }

    #[test]
    fn a_queue_with_no_batch_is_still_reported() {
        let k = keys(&queued_behind(Vec::new()));
        assert!(k.contains(&"stuck:landing-queue:9".to_string()), "{k:?}");
        // Another project's batch is not ahead of it.
        let other = OpenBatchFact {
            tasks: vec![8],
            ..batch_ahead(MIN)
        };
        let k = keys(&queued_behind(vec![other]));
        assert!(k.contains(&"stuck:landing-queue:9".to_string()), "{k:?}");
    }

    #[test]
    fn a_queue_behind_a_silent_batch_is_still_reported() {
        let out = queued_behind(vec![batch_ahead(l().stuck_min_ms)]);
        let f = out
            .iter()
            .find(|f| f.key == "stuck:landing-queue:9")
            .expect("finding");
        assert!(
            f.evidence.iter().any(|e| e.contains("batch #2235")),
            "{:?}",
            f.evidence
        );
    }

    #[test]
    fn a_land_step_running_suites_is_judged_by_the_suites_limit() {
        let mk = |suites_running: bool| TaskFact {
            id: 9,
            state: "landing".into(),
            is_step: true,
            suites_running,
            ..Default::default()
        };
        let host = |t: TaskFact, ms: u64| {
            let x = Facts {
                tasks: vec![t],
                silent_hosts: vec![(9, ms)],
                ..Default::default()
            };
            keys(&judge(&x, &l())).contains(&"stuck:host:9".to_string())
        };
        assert!(!host(mk(true), 2 * H));
        assert!(host(mk(true), 5 * H));
        assert!(host(mk(false), 2 * H));
        let mut t = mk(true);
        t.queued_to_land = true;
        assert!(!host(t.clone(), 5 * H));
        t.queued_to_land = false;
        t.held = true;
        assert!(!host(t.clone(), 5 * H));
        t.held = false;
        t.waiting = Some(("slot".into(), 1));
        assert!(!host(t, 5 * H));
    }

    #[test]
    fn a_task_far_past_its_usual_time_without_progress_is_stuck() {
        let mut t = TaskFact {
            id: 7,
            state: "developing".into(),
            is_step: true,
            in_state_ms: 5 * H,
            typical_hi_ms: Some(20 * MIN),
            silent_ms: 2 * H,
            waiting: None,
            holders: None,
            pool_wait: false,
            pool_only_wait: false,
            grant_wait: false,
            capacity_wait_ms: 0,
            held: false,
            queued_to_land: false,
            queue_held: false,
            pause_ended_ago_ms: None,
            suites_running: false,
            ci_progress_ms: 0,
            provider_pause: None,
            hold_on: None,
            never_starts: None,
            base_red: None,
            workflow_approval: None,
        };
        let x = Facts {
            tasks: vec![t.clone()],
            ..Default::default()
        };
        assert_eq!(keys(&judge(&x, &l())), ["stuck:task:7"]);
        // Progress lately: slow, not stuck.
        t.silent_ms = MIN;
        let x = Facts {
            tasks: vec![t.clone()],
            ..Default::default()
        };
        assert!(judge(&x, &l()).is_empty());
        // A long wait on a slot is its own finding.
        t.waiting = Some(("compile".into(), 3 * H));
        let x = Facts {
            tasks: vec![t],
            ..Default::default()
        };
        assert_eq!(keys(&judge(&x, &l())), ["stuck:wait:7"]);
    }

    #[test]
    fn a_step_queued_for_a_runner_pool_is_not_stuck_task() {
        let mut t = TaskFact {
            id: 11,
            state: "landing".into(),
            is_step: true,
            in_state_ms: 3 * H,
            typical_hi_ms: None,
            silent_ms: 3 * H,
            waiting: Some(("a GitHub runner: 19 of 16 in use".into(), 36 * MIN)),
            holders: None,
            pool_wait: true,
            pool_only_wait: false,
            grant_wait: false,
            capacity_wait_ms: 0,
            held: false,
            queued_to_land: false,
            queue_held: false,
            pause_ended_ago_ms: None,
            suites_running: false,
            ci_progress_ms: 0,
            provider_pause: None,
            hold_on: None,
            never_starts: None,
            base_red: None,
            workflow_approval: None,
        };
        let x = |t: &TaskFact| Facts {
            tasks: vec![t.clone()],
            slot_waits: vec![(11, "a GitHub runner: 19 of 16 in use".into(), 36 * MIN)],
            ..Default::default()
        };
        assert_eq!(keys(&judge(&x(&t), &l())), ["overloaded:slots"]);
        // Not a pool wait: past the landing floor, it is judged.
        t.pool_wait = false;
        assert!(keys(&judge(&x(&t), &l())).contains(&"stuck:task:11".to_string()));
        // A pool wait past wait_ms is still stuck:wait.
        t.pool_wait = true;
        t.waiting = Some(("a GitHub runner".into(), 3 * H));
        assert!(keys(&judge(&x(&t), &l())).contains(&"stuck:wait:11".to_string()));
    }

    /// #2268 waits `wait` for a full GitHub pool whose holders run `run` (newest grant `grant`
    /// ago); `urgent` lists urgent pool holders.
    fn pool_facts(wait: u64, run: u64, grant: u64, urgent: &[(u64, u64)]) -> Facts {
        let slot = "a GitHub runner: 18 of 18 in use";
        Facts {
            tasks: vec![TaskFact {
                id: 2268,
                state: "develop".into(),
                is_step: true,
                in_state_ms: wait,
                silent_ms: wait,
                waiting: Some((slot.into(), wait)),
                holders: Some(HolderFact {
                    last_grant_ms: grant,
                    run_ms: run,
                    queue_depth: 2,
                    position: 1,
                    check: true,
                    live_in_time: false,
                }),
                pool_wait: true,
                ..Default::default()
            }],
            slot_waits: vec![(2268, slot.into(), wait)],
            pool_urgent: urgent.to_vec(),
            ..Default::default()
        }
    }

    fn slots(v: &[Finding]) -> Finding {
        v.iter()
            .find(|fd| fd.key == "overloaded:slots")
            .cloned()
            .expect("overloaded:slots")
    }

    #[test]
    fn overloaded_slots_names_the_holders_that_are_no_task_s() {
        let mut x = pool_facts(36 * MIN, 60 * MIN, MIN, &[]);
        x.slot_holders = vec![SlotHolder {
            label: "interactive `cargo test`".into(),
            pid: 4321,
            held_ms: 100 * MIN,
            units: vec![("compile".into(), 2), ("test-suite".into(), 1)],
        }];
        let s = slots(&judge(&x, &l()));
        assert!(s.evidence.iter().any(|e| e
            == "not a task's: interactive `cargo test` (pid 4321) holds compile=2, test-suite=1 \
                for 100 min"));
    }

    #[test]
    fn a_full_pool_draining_behind_an_urgent_task_is_a_note() {
        let x = pool_facts(36 * MIN, 60 * MIN, MIN, &[(2282, 3 * MIN)]);
        let v = judge(&x, &l());
        let s = slots(&v);
        assert_eq!(s.severity, Severity::Note);
        assert!(s.evidence.iter().any(|e| e.contains("urgent #2282")
            && e.contains("3 min")
            && e.contains("GitHub runner")));
        assert!(fresh(&[s], &[], 0, l().cooldown_ms).is_empty());
    }

    #[test]
    fn a_pool_wait_past_the_drain_time_or_without_grants_is_a_warning() {
        // Longer than the holders' longest run.
        let s = slots(&judge(
            &pool_facts(90 * MIN, 60 * MIN, MIN, &[(2282, 3 * MIN)]),
            &l(),
        ));
        assert_eq!(s.severity, Severity::Warn);
        assert!(s.evidence.iter().any(|e| e.contains("urgent #2282")));
        // No grant within wait_ms: the pool does not move.
        let s = slots(&judge(
            &pool_facts(36 * MIN, 60 * MIN, l().wait_ms, &[(2282, 3 * MIN)]),
            &l(),
        ));
        assert_eq!(s.severity, Severity::Warn);
    }

    #[test]
    fn without_an_urgent_holder_or_with_a_cpu_wait_the_pool_stays_a_warning() {
        let s = slots(&judge(&pool_facts(36 * MIN, 60 * MIN, MIN, &[]), &l()));
        assert_eq!(s.severity, Severity::Warn);
        assert_eq!(s.summary, "1 tasks wait long for a slot");
        assert_eq!(
            s.evidence,
            ["#2268 waits 36 min for a GitHub runner: 18 of 18 in use"]
        );
        // A CPU-gate wait beside the pool wait is not saturation.
        let mut x = pool_facts(36 * MIN, 60 * MIN, MIN, &[(2282, 3 * MIN)]);
        x.slot_waits.push((439, "cpu gate".into(), 40 * MIN));
        assert_eq!(slots(&judge(&x, &l())).severity, Severity::Warn);
    }

    fn frozen_facts(state: &str, id: u64, listed: &[u64]) -> Facts {
        Facts {
            tasks: vec![TaskFact {
                id,
                state: state.into(),
                is_step: true,
                in_state_ms: 3 * H,
                silent_ms: 3 * H,
                ..Default::default()
            }],
            freezes: vec![FreezeFact {
                project: "mason".into(),
                tasks: listed.to_vec(),
                reason: "after batch #9 found the base red: x".into(),
                fix_task: None,
                since_ms: 0,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_landing_under_a_freeze_is_not_stuck() {
        let out = judge(&frozen_facts("landing", 5, &[5, 6]), &l());
        assert!(keys(&out).is_empty(), "{:?}", keys(&out));
        let mut x = frozen_facts("landing", 5, &[5]);
        x.freezes.clear();
        let k = keys(&judge(&x, &l()));
        assert!(k.contains(&"stuck:task:5".to_string()), "{k:?}");
    }

    #[test]
    fn a_freeze_not_listing_a_task_does_not_spare_it() {
        let k = keys(&judge(&frozen_facts("developing", 5, &[5]), &l()));
        assert!(k.contains(&"stuck:task:5".to_string()), "{k:?}");
        let k = keys(&judge(&frozen_facts("landing", 5, &[6]), &l()));
        assert!(k.contains(&"stuck:task:5".to_string()), "{k:?}");
    }

    #[test]
    fn the_landing_red_finding_names_the_freeze() {
        let mut x = frozen_facts("landing", 5, &[5, 6]);
        x.red = vec![("landing:mason".into(), 10 * H)];
        let out = judge(&x, &l());
        let fnd = out
            .iter()
            .find(|f| f.key == "failures:red:landing:mason")
            .expect("red finding");
        let ev = fnd.evidence.join("\n");
        assert!(ev.contains("2 landing tasks wait on the freeze"), "{ev}");
        assert!(ev.contains("batch #9"), "{ev}");
        assert!(ev.contains("none filed yet"), "{ev}");
        assert_eq!(keys(&out), ["failures:red:landing:mason"]);
    }

    #[test]
    fn a_landing_without_history_gets_the_long_landing_floor() {
        let landing = |ms| {
            let x = Facts {
                tasks: vec![TaskFact {
                    id: 12,
                    state: "landing".into(),
                    is_step: true,
                    in_state_ms: ms,
                    silent_ms: ms,
                    ..Default::default()
                }],
                ..Default::default()
            };
            judge(&x, &l())
                .into_iter()
                .filter(|f| f.key == "stuck:task:12")
                .collect::<Vec<_>>()
        };
        assert!(landing(45 * MIN).is_empty());
        assert!(landing(l().long_landing_min_ms).is_empty());
        let out = landing(l().long_landing_min_ms + MIN);
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].summary,
            "#12 has been landing for 121 min, no history for this step, with no progress for 121 min"
        );
        assert_eq!(
            out[0].evidence,
            ["limit 120 min (no history for this step)"]
        );
    }

    #[test]
    fn provider_pause_of_parses_only_provider_pauses() {
        assert_eq!(
            provider_pause_of("waiting for claude_api_key: paused by brian since Sat 03:58 UTC"),
            Some("claude_api_key")
        );
        assert_eq!(provider_pause_of("paused by brian (pause for scope)"), None);
        assert_eq!(provider_pause_of("waiting for a slot"), None);
        assert_eq!(provider_pause_of("waiting for approval"), None);
    }

    #[test]
    fn a_paused_provider_step_is_a_note_not_stuck() {
        let mk = |pause: Option<&str>| Facts {
            tasks: vec![TaskFact {
                id: 21,
                state: "develop".into(),
                is_step: true,
                in_state_ms: 1000 * H,
                silent_ms: 1000 * H,
                provider_pause: pause.map(String::from),
                ..Default::default()
            }],
            silent_hosts: vec![(21, 600 * H)],
            rounds: vec![RoundFact {
                task: 21,
                rounds: 50,
                ..Default::default()
            }],
            ..Default::default()
        };
        let out = judge(
            &mk(Some(
                "waiting for claude_api_key: paused by brian since Sat 03:58 UTC",
            )),
            &l(),
        );
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].key, "provider-paused:21");
        assert_eq!(out[0].severity, Severity::Note);
        assert!(out[0].summary.contains("claude_api_key"));
        assert!(out[0].summary.contains("paused by brian"));
        assert!(fresh(&out, &[], 0, 0).is_empty());
        let plain = judge(&mk(None), &l());
        assert!(plain.iter().any(|f| f.key == "stuck:task:21"));
        assert!(plain.iter().any(|f| f.key == "stuck:host:21"));
    }

    #[test]
    fn a_landings_ci_progress_is_not_counted_by_stuck_long() {
        let long = |state: &str, ci: u64| {
            let x = Facts {
                tasks: vec![TaskFact {
                    id: 13,
                    state: state.into(),
                    is_step: true,
                    in_state_ms: 139 * MIN,
                    silent_ms: MIN,
                    ci_progress_ms: ci,
                    ..Default::default()
                }],
                ..Default::default()
            };
            judge(&x, &l())
                .into_iter()
                .filter(|f| f.key == "stuck:long:13")
                .count()
        };
        assert_eq!(long("landing", 0), 1);
        assert_eq!(long("landing", 40 * MIN), 0);
        // Only a landing gets the subtraction.
        assert_eq!(long("developing", 40 * MIN), long("developing", 0));
    }

    fn waiter(id: u64, wait: u64, h: Option<HolderFact>) -> TaskFact {
        TaskFact {
            id,
            state: "developing".into(),
            is_step: true,
            in_state_ms: wait,
            typical_hi_ms: None,
            silent_ms: MIN,
            waiting: Some(("compile".into(), wait)),
            holders: h,
            pool_wait: false,
            pool_only_wait: false,
            grant_wait: false,
            capacity_wait_ms: 0,
            held: false,
            queued_to_land: false,
            queue_held: false,
            pause_ended_ago_ms: None,
            suites_running: false,
            ci_progress_ms: 0,
            provider_pause: None,
            hold_on: None,
            never_starts: None,
            base_red: None,
            workflow_approval: None,
        }
    }

    fn crowd(wait: u64, grant: u64) -> Vec<Finding> {
        // Two holders: the newest granted `grant` ago, the oldest at least 20 min ago, so
        // `grant` alone says how long since the last grant.
        let h = holder_fact(
            &[100 * H - grant, 100 * H - grant.max(20 * MIN)],
            100 * H,
            23,
            23,
            false,
        );
        let x = Facts {
            tasks: (1..=23).map(|i| waiter(i, wait, h.clone())).collect(),
            ..Default::default()
        };
        judge(&x, &l())
    }

    #[test]
    fn waiters_behind_progressing_holders_are_not_stuck() {
        assert!(crowd(3 * H, 10 * MIN).is_empty());
        assert_eq!(crowd(3 * H, 3 * H).len(), 23);
        // A fresh grant keeps it a note, however long the wait (decision 1620).
        let f = crowd(9 * H, 10 * MIN);
        assert!(f.iter().all(|x| x.key.starts_with("stuck:aged-wait:")));
        assert!(f.iter().all(|x| x.severity == Severity::Note));
        assert_eq!(f.len(), 23);
    }

    #[test]
    fn waiters_are_judged_by_the_work_ahead_of_them() {
        let at = |position: u32, wait: u64| {
            let h = holder_fact(
                &[100 * H - 10 * MIN, 100 * H - 90 * MIN],
                100 * H,
                9,
                position,
                false,
            );
            let x = Facts {
                tasks: vec![waiter(7, wait, h)],
                ..Default::default()
            };
            keys(&judge(&x, &l()))
        };
        // Fresh grant: past the old position x run bound, still no stuck:wait.
        assert!(at(2, 200 * MIN).is_empty());
        // Under the wait_ms floor.
        assert!(at(2, 100 * MIN).is_empty());
        // Position 9 x 90 min = 810 min.
        assert!(!at(9, 200 * MIN)
            .iter()
            .any(|k| k.starts_with("stuck:wait:")));
    }

    #[test]
    fn a_long_cumulative_wait_with_a_fresh_grant_is_a_note() {
        // #1620: waited 453 min, newest grant 0 min ago, position 1, run 0.
        let at = |grant: u64| {
            let h = holder_fact(&[100 * H - grant], 100 * H, 1, 1, false);
            let x = Facts {
                tasks: vec![waiter(7, 453 * MIN, h)],
                ..Default::default()
            };
            judge(&x, &l())
        };
        let f = at(0);
        assert_eq!(keys(&f), ["stuck:aged-wait:7"]);
        assert_eq!(f[0].severity, Severity::Note);
        assert_eq!(keys(&at(MIN)), ["stuck:aged-wait:7"]);
        // A quiet holder still raises stuck:wait.
        assert_eq!(keys(&at(3 * H)), ["stuck:wait:7"]);
    }

    #[test]
    fn an_aged_wait_past_a_bound_names_it() {
        // One waiter, newest grant 10 min ago, depth 19.
        let at = |position: u32, run: u64, wait: u64| {
            let h = holder_fact(
                &[100 * H - 10 * MIN, 100 * H - run],
                100 * H,
                19,
                position,
                false,
            );
            let x = Facts {
                tasks: vec![waiter(4056, wait, h)],
                ..Default::default()
            };
            let mut f = judge(&x, &l());
            assert_eq!(keys(&f), ["stuck:aged-wait:4056"]);
            assert_eq!(f[0].severity, Severity::Note);
            f.remove(0)
        };
        // #4056: 8th in line, waited 894 min, whole-queue bound 19 x 29.1 min = 553 min.
        let f = at(8, 29 * MIN + 7_000, 894 * MIN);
        assert!(
            f.summary.contains("past the whole-queue bound 553 min"),
            "{}",
            f.summary
        );
        assert!(f
            .evidence
            .iter()
            .any(|e| e
                == "position 8 of 19 in line, longest holder run 29 min, newest grant 10 min ago"));
        // Past position 8 x 50 min = 400 min, under the queue's 950 min.
        let f = at(8, 50 * MIN, 500 * MIN);
        assert!(
            f.summary.ends_with("past the position bound 400 min"),
            "{}",
            f.summary
        );
        // Under both bounds (19th of 19 at 50 min is 950 min).
        let f = at(19, 50 * MIN, 500 * MIN);
        assert!(
            f.summary.ends_with("holders are progressing"),
            "{}",
            f.summary
        );
    }

    #[test]
    fn check_holders_give_no_run_length_bound() {
        let at = |grant: u64, wait: u64| {
            let h = holder_fact(
                &[100 * H - grant, 100 * H - 8 * MIN.max(grant)],
                100 * H,
                9,
                2,
                true,
            );
            let x = Facts {
                tasks: vec![waiter(7, wait, h)],
                ..Default::default()
            };
            judge(&x, &l())
        };
        // #1111: newest grant 1 min ago, longest run 8 min, position 2, waited 747 min.
        let f = at(MIN, 747 * MIN);
        assert_eq!(keys(&f), ["stuck:aged-wait:7"]);
        assert_eq!(f[0].severity, Severity::Note);
        assert!(!f[0].summary.contains("past"), "{}", f[0].summary);
        assert!(!f[0].evidence.iter().any(|e| e.contains("bound")));
        // No grant for 3 h: the quiet branch still fires.
        assert_eq!(keys(&at(3 * H, 4 * H)), ["stuck:wait:7"]);
    }

    #[test]
    fn a_wait_behind_live_holders_inside_their_time_is_a_note() {
        let at = |live_in_time: bool| {
            let mut h = holder_fact(&[100 * H - 3 * H], 100 * H, 1, 1, false).unwrap();
            h.live_in_time = live_in_time;
            let x = Facts {
                tasks: vec![waiter(7, 4 * H, Some(h))],
                ..Default::default()
            };
            judge(&x, &l())
        };
        let f = at(true);
        assert_eq!(keys(&f), ["wait-held:7"]);
        assert_eq!(f[0].severity, Severity::Note);
        assert!(fresh(&f, &[], 0, H).is_empty());
        assert_eq!(keys(&at(false)), ["stuck:wait:7"]);
    }

    #[test]
    fn an_old_progressing_wait_is_a_note_that_starts_no_session() {
        let f = crowd(7 * H, 10 * MIN);
        assert_eq!(f.len(), 23);
        assert!(f
            .iter()
            .all(|x| x.severity == Severity::Note && x.key.starts_with("stuck:aged-wait:")));
        assert!(fresh(&f, &[], 0, H).is_empty());
        assert!(!severe(&f));
    }

    #[test]
    fn a_queue_with_free_slots_that_starts_nothing_is_severe() {
        let x = Facts {
            queued: 4,
            queued_oldest_ms: H,
            free_slots: true,
            ..Default::default()
        };
        let v = judge(&x, &l());
        assert_eq!(keys(&v), ["stuck:queue"]);
        assert!(severe(&v));
        let paused = Facts { paused: true, ..x };
        assert!(judge(&paused, &l()).is_empty());
    }

    #[test]
    fn overload_has_a_finding_for_each_symptom() {
        let x = Facts {
            slot_waits: vec![(3, "compile".into(), H)],
            load_pct: Some(99),
            stall_ms: 20_000,
            frozen_launches: vec![(Some(3), 10 * MIN)],
            syspolicyd_down: true,
            mem_free_mb: Some(100),
            cpu_gate_held_ms: H,
            silent_hosts: vec![(4, H)],
            ..Default::default()
        };
        let v = judge(&x, &l());
        assert_eq!(
            keys(&v),
            [
                "overloaded:cpu-gate",
                "overloaded:disk",
                "overloaded:launches",
                "overloaded:load",
                "overloaded:memory",
                "overloaded:slots",
                "stuck:host:4"
            ]
        );
        let launches = v.iter().find(|f| f.key == "overloaded:launches").unwrap();
        assert!(launches.evidence.iter().any(|e| e.contains("syspolicyd")));
    }

    #[test]
    fn one_wait_is_one_finding() {
        let x = Facts {
            slot_waits: vec![(439, "cpu gate".into(), 90 * MIN)],
            cpu_gate_held_ms: 90 * MIN,
            ..Default::default()
        };
        let v = judge(&x, &l());
        assert_eq!(keys(&v), ["overloaded:slots"]);
        assert!(v[0].evidence.iter().any(|e| e.contains("CPU gate")));
    }

    #[test]
    fn assumed_load_is_not_a_finding() {
        let x = Facts {
            load_pct: Some(100),
            load_assumed: true,
            load_source: Some("assumed-busy"),
            ..Default::default()
        };
        assert!(judge(&x, &l()).is_empty());
    }

    #[test]
    fn measured_load_still_shows() {
        let x = Facts {
            load_pct: Some(100),
            load_assumed: false,
            load_source: Some("mach"),
            slot_waits: vec![(3, "compile".into(), H)],
            ..Default::default()
        };
        assert_eq!(
            keys(&judge(&x, &l())),
            ["overloaded:load", "overloaded:slots"]
        );
    }

    #[test]
    fn loadavg_alone_is_not_a_finding() {
        let x = Facts {
            load_pct: Some(100),
            load_source: Some("loadavg"),
            ..Default::default()
        };
        assert!(judge(&x, &l()).is_empty());
    }

    fn busy() -> Facts {
        Facts {
            load_pct: Some(100),
            load_source: Some("loadavg"),
            ..Default::default()
        }
    }

    #[test]
    fn a_slot_wait_with_load_raises_it() {
        let x = Facts {
            slot_waits: vec![(3, "compile".into(), H)],
            ..busy()
        };
        let v = judge(&x, &l());
        let f = v.iter().find(|f| f.key == "overloaded:load").unwrap();
        assert!(f.evidence.iter().any(|e| e.contains("loadavg")));
        assert!(f
            .evidence
            .iter()
            .any(|e| e == "with tasks wait long for a slot"));
    }

    #[test]
    fn each_load_without_a_waiting_task_is_silent() {
        let cases = [
            Facts {
                cpu_gate_held_ms: H,
                ..busy()
            },
            Facts {
                late_loops: 3,
                ..busy()
            },
            Facts {
                queued: 2,
                free_slots: true,
                running: 0,
                queued_oldest_ms: H,
                ..busy()
            },
        ];
        for x in cases {
            let found = keys(&judge(&x, &l()));
            assert!(!found.is_empty(), "the symptom keeps its own finding");
            assert!(!found.contains(&"overloaded:load".to_string()), "{found:?}");
        }
    }

    #[test]
    fn a_slot_wait_at_the_limit_does_not_raise_load() {
        let x = Facts {
            slot_waits: vec![(3, "compile".into(), l().slot_wait_ms)],
            ..busy()
        };
        assert!(judge(&x, &l()).is_empty());
    }

    #[test]
    fn a_small_symptom_is_not_one() {
        let x = Facts {
            load_pct: Some(100),
            load_source: Some("loadavg"),
            slot_waits: vec![(3, "compile".into(), 1_000)],
            late_loops: 1,
            ..Default::default()
        };
        assert!(!keys(&judge(&x, &l())).contains(&"overloaded:load".to_string()));
    }

    #[test]
    fn failures_not_addressed_are_found() {
        let failed = |task, sig: &str, undiagnosed| FailedFact {
            task,
            signature: sig.into(),
            failed_ms: H,
            undiagnosed,
            ..Default::default()
        };
        let x = Facts {
            failed: vec![
                failed(1, "clippy", true),
                failed(2, "clippy", false),
                failed(3, "clippy", false),
                failed(4, "other", false),
            ],
            pending_diagnoses: vec![(9, 2, 10 * H)],
            pending_diagnosis_asks: vec![(9, "run star on a node".into())],
            red: vec![("landing:mason".into(), 5 * H), ("base:mason".into(), MIN)],
            update_failures: 3,
            ..Default::default()
        };
        let found = judge(&x, &l());
        let pd = found
            .iter()
            .find(|f| f.key == "failures:pending-diagnosis")
            .expect("finding");
        assert!(pd.evidence.iter().any(|e| e.contains("run star on a node")));
        assert_eq!(
            keys(&found),
            [
                "failures:pending-diagnosis",
                "failures:red:landing:mason",
                "failures:same:clippy",
                "failures:undiagnosed",
                "failures:update"
            ]
        );
    }

    #[test]
    fn a_task_handed_off_past_the_ttl_is_found() {
        let failed = |task, handed_off_ms| FailedFact {
            task,
            signature: format!("sig{task}"),
            failed_ms: 10 * H,
            handed_off_ms,
            ..Default::default()
        };
        let x = Facts {
            failed: vec![failed(1, 3 * H), failed(2, H), failed(3, 0)],
            ..Default::default()
        };
        let found = judge(&x, &l());
        let f = found
            .iter()
            .find(|f| f.key == "failures:handed-off")
            .expect("finding");
        assert!(f.summary.contains('1') && !f.summary.contains('2'), "{f:?}");
        let off = Limits {
            handoff_ttl_ms: 0,
            ..l()
        };
        assert!(!judge(&x, &off)
            .iter()
            .any(|f| f.key == "failures:handed-off"));
    }

    #[test]
    fn the_late_loop_finding_names_the_worst_stall() {
        let mut x = Facts {
            late_loops: 3,
            late_worst_ms: 900,
            late_work: "disk-probe".into(),
            ..Default::default()
        };
        let found = judge(&x, &l());
        let ev = &found
            .iter()
            .find(|f| f.key == "daemon:late-loop")
            .unwrap()
            .evidence;
        assert!(ev
            .iter()
            .any(|e| e.contains("900 ms") && e.contains("disk-probe")));
        x.late_worst_ms = 0;
        let found = judge(&x, &l());
        assert!(found
            .iter()
            .find(|f| f.key == "daemon:late-loop")
            .unwrap()
            .evidence
            .is_empty());
    }

    #[test]
    fn the_late_loop_finding_names_the_load_and_marks() {
        let mut x = Facts {
            late_loops: 3,
            late_worst_ms: 900,
            late_load: Some(100),
            late_marks: vec!["disk-probe".into(), "GET_/api/tasks".into()],
            ..Default::default()
        };
        let line = |x: &Facts| {
            judge(x, &l())
                .into_iter()
                .find(|f| f.key == "daemon:late-loop")
                .unwrap()
                .evidence
                .join("\n")
        };
        let ev = line(&x);
        assert!(ev.contains("load at that stall: 100%"), "{ev}");
        assert!(ev.contains("disk-probe, GET_/api/tasks"), "{ev}");
        x.late_load = None;
        x.late_marks.clear();
        let ev = line(&x);
        assert!(
            ev.contains("load at that stall: unknown; marked during it: none"),
            "{ev}"
        );
    }

    #[test]
    fn a_late_loop_with_no_marked_work_names_no_work() {
        let x = Facts {
            late_loops: 3,
            late_worst_ms: 715,
            late_work: "unknown".into(),
            ..Default::default()
        };
        let found = judge(&x, &l());
        let ev = &found
            .iter()
            .find(|f| f.key == "daemon:late-loop")
            .unwrap()
            .evidence;
        assert!(ev.iter().any(|e| e.contains("715 ms")));
        assert!(!ev
            .iter()
            .any(|e| e.contains("disk-probe") || e.contains("work on the loop")));
    }

    #[test]
    fn the_daemon_itself_is_watched() {
        let x = Facts {
            restarts: 4,
            late_loops: 3,
            ..Default::default()
        };
        assert_eq!(
            keys(&judge(&x, &l())),
            ["daemon:late-loop", "daemon:restarts"]
        );
    }

    #[test]
    fn a_start_after_a_clean_stop_is_not_unplanned() {
        assert_eq!(unplanned_starts(&["stopped", "start"]), 0);
        // One stop excuses one start: a crash after it still counts.
        assert_eq!(unplanned_starts(&["stopped", "start", "start"]), 1);
    }

    #[test]
    fn a_planned_start_is_not_a_restart() {
        assert_eq!(unplanned_starts(&["planned", "start"]), 0);
        assert_eq!(unplanned_starts(&["start", "start", "start"]), 3);
        assert_eq!(unplanned_starts(&["planned", "cancelled", "start"]), 1);
        assert_eq!(unplanned_starts(&["planned", "start", "start", "start"]), 2);
        let x = Facts {
            restarts: unplanned_starts(&["planned", "start", "start", "start", "start"]),
            ..Default::default()
        };
        assert_eq!(keys(&judge(&x, &l())), ["daemon:restarts"]);
    }

    #[test]
    fn keys_are_the_same_on_every_tick() {
        let mk = |ms| Facts {
            stall_ms: 9_000,
            slot_waits: vec![(5, "test".into(), ms)],
            ..Default::default()
        };
        let a = keys(&judge(&mk(H), &l()));
        let b = keys(&judge(&mk(2 * H), &l()));
        assert_eq!(a, b);
    }

    #[test]
    fn a_handled_finding_waits_out_its_cooldown_and_a_new_one_goes_through() {
        let x = Facts {
            stall_ms: 9_000,
            load_pct: Some(99),
            slot_waits: vec![(3, "compile".into(), H)],
            ..Default::default()
        };
        let all = judge(&x, &l());
        let handled = vec![("overloaded:disk".to_string(), 1_000)];
        let c = l().cooldown_ms;
        let fresh_now = fresh(&all, &handled, 2_000, c);
        assert_eq!(keys(&fresh_now), ["overloaded:load", "overloaded:slots"]);
        // After the cooldown the same finding is raised again.
        assert_eq!(fresh(&all, &handled, 1_000 + c, c).len(), 3);
    }

    #[test]
    fn nothing_can_land_is_decided_from_facts() {
        assert_eq!(cannot_land(&Facts::default(), &l()), None);
        let x = Facts {
            landing_failed: 3,
            ..Default::default()
        };
        assert!(cannot_land(&x, &l()).unwrap().contains("landing failed"));
        let y = Facts {
            landing_failed: 3,
            landed: 1,
            ..Default::default()
        };
        assert_eq!(cannot_land(&y, &l()), None);
        let z = Facts {
            launch_blocked: true,
            ..Default::default()
        };
        assert!(cannot_land(&z, &l()).unwrap().contains("launch"));
    }

    #[test]
    fn a_base_red_wait_is_named_not_silent() {
        let text = "`ios-unit` is red on 86cd53c392 too: x (fix: task #3344)";
        let t = TaskFact {
            id: 9,
            state: "testing".into(),
            is_step: true,
            in_state_ms: 188 * MIN,
            silent_ms: 188 * MIN,
            base_red: Some(text.into()),
            ..Default::default()
        };
        let x = Facts {
            tasks: vec![t],
            silent_hosts: vec![(9, 188 * MIN)],
            ..Default::default()
        };
        let out = judge(&x, &l());
        let ks = keys(&out);
        assert!(ks.contains(&"wait-base-red:9".to_string()), "{ks:?}");
        for p in [
            "stuck:host:9",
            "stuck:task:9",
            "stuck:long:9",
            "stuck:wait:9",
        ] {
            assert!(!ks.contains(&p.to_string()), "{ks:?}");
        }
        assert!(out.iter().any(|f| f.summary.contains("task #3344")));
    }

    #[test]
    fn base_red_wait_only_names_a_red_base() {
        assert!(base_red_wait("`ios-unit` is red on 86cd53c392 too: x").is_some());
        assert!(base_red_wait("compile slot").is_none());
        assert!(base_red_wait("Waiting for the machine").is_none());
        assert!(base_red_wait("waiting for claude: paused by brian").is_none());
    }
}
