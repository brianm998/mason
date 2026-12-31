// SPDX-License-Identifier: GPL-3.0-or-later

//! The remote runs MASON has on GitHub or on a node, for the monitor's "Remote runs" section
//! (#767): what owns
//! each run, where it is (waiting for a pool unit, queued, running, done), its jobs and its last
//! update. A run is entered here when it asks for a pool unit and when its hold is written, and
//! kept for ten minutes after it ends. The registry lives in this process; a daemon that
//! restarts has no history, only the runs it adopts again.
//!
//! Jobs are read by the run's own poll (`remote::poll`), never by a second loop here.

use crate::daemon::{now_ms, Daemon};
use mason_protocol::{GithubJob, GithubRun, GithubRunList};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A finished run stays in the list this long.
pub const KEEP_MS: u64 = 10 * 60 * 1000;

/// How long past its runner limit a run that was picked up may still excuse its step's silence:
/// the poll cancels it at the limit and then waits for its output.
const LIMIT_MARGIN_MS: u64 = 10 * 60 * 1000;

/// How long a node run may go unpolled before it counts as silent.
const NODE_MISS_BUDGET_MS: u64 = 2 * 60 * 1000;

#[derive(Clone, Debug, Default)]
pub struct Job {
    pub name: String,
    /// queued, running or done.
    pub state: String,
    pub conclusion: String,
    pub step: String,
    /// The shown step's place among the job's steps (1 first, 0 none) and how many it has.
    pub step_index: u32,
    pub steps_total: u32,
    /// The job's page on GitHub (http or https), empty when not known.
    pub url: String,
}

/// An unfinished run as the landing view reads it ([`seen`]).
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub id: String,
    /// It waits for a runner pool unit.
    pub waiting: bool,
    pub jobs: Vec<Job>,
    /// When a poll last got an answer and found it still going.
    pub polled_ms: Option<u64>,
    /// The GitHub run's page, empty until the run is made (or for a node run).
    pub url: String,
    /// The ref the run was pushed on (empty before it is pushed, or for a request waiting).
    pub ref_name: String,
    /// It runs on a node, not on GitHub.
    pub node: bool,
}

/// The unfinished runs under `scope` whose id begins with `prefix`.
pub fn seen(scope: &Path, prefix: &str) -> Vec<Seen> {
    let scope = scope.display().to_string();
    reg()
        .iter()
        .filter(|e| e.scope == scope && e.finished_ms.is_none() && e.id.starts_with(prefix))
        .map(|e| {
            let (url, ref_name) = record_facts(e);
            Seen {
                id: e.id.clone(),
                waiting: e.waiting,
                jobs: e.jobs.clone(),
                polled_ms: e.polled_ms,
                url,
                ref_name,
                node: is_node_run(e),
            }
        })
        .collect()
}

/// The GitHub run's address and the ref it went out on, from the entry's record (empty for a
/// node run, a request still waiting, or a run not made yet).
fn record_facts(e: &Entry) -> (String, String) {
    if is_node_run(e) || e.waiting {
        return Default::default();
    }
    e.record
        .as_deref()
        .and_then(crate::remote::record_url_ref)
        .map(|(u, r)| (crate::batch_ci::safe_url(&u), r))
        .unwrap_or_default()
}

/// An unfinished run of a task (agent check, test step or debt payment) of one task in the registry ([`of_task`]).
#[derive(Clone, Debug, Default)]
pub struct TaskRun {
    pub id: String,
    pub suite: String,
    /// It waits for a runner pool unit.
    pub waiting: bool,
    pub jobs: Vec<Job>,
    pub polled_ms: Option<u64>,
    /// `agent check`, `test step` or `debt payment`.
    pub kind: String,
    /// The GitHub run's page, empty until the run is made (or for a node run).
    pub url: String,
    /// The ref the run was pushed on (empty before it is pushed, or for a request waiting).
    pub ref_name: String,
    /// It runs on a node, not on GitHub.
    pub node: bool,
}

/// The unfinished runs of `task` under `scope`: agent checks, test steps and debt payments.
pub fn of_task(scope: &Path, task: u64) -> Vec<TaskRun> {
    let scope = scope.display().to_string();
    reg()
        .iter()
        .filter(|e| e.scope == scope && e.task == task && e.finished_ms.is_none())
        .map(|e| {
            let (url, ref_name) = record_facts(e);
            TaskRun {
                id: e.id.clone(),
                suite: e.suite.clone(),
                waiting: e.waiting,
                jobs: e.jobs.clone(),
                polled_ms: e.polled_ms,
                kind: e.kind.clone(),
                url,
                ref_name,
                node: is_node_run(e),
            }
        })
        .collect()
}

#[derive(Clone, Debug, Default)]
struct Entry {
    /// The daemon (its hosts directory) the run belongs to.
    scope: String,
    id: String,
    /// The owning task, 0 when none (a landing batch).
    task: u64,
    owner: String,
    kind: String,
    suite: String,
    runs_on: String,
    shards: u32,
    /// The run's record, which says what GitHub run it is and where it stands.
    record: Option<PathBuf>,
    waiting: bool,
    since_ms: u64,
    updated_ms: u64,
    finished_ms: Option<u64>,
    outcome: String,
    jobs: Vec<Job>,
    /// The runner limit, counted from `picked_ms`.
    limit_ms: u64,
    /// When a runner took the run, and when a poll last succeeded and found it still going.
    picked_ms: Option<u64>,
    polled_ms: Option<u64>,
    /// Seconds a node run's phase has written no output, as its node last reported.
    quiet_s: Option<u64>,
    /// The last poll's error and when it failed; cleared when a poll succeeds.
    poll_error: Option<(String, u64)>,
    /// Why the watch of this run ended while it stayed open, and when; cleared when a poll
    /// succeeds or another attempt is watched.
    gave_up: Option<(String, u64)>,
}

static REG: Mutex<Vec<Entry>> = Mutex::new(Vec::new());

fn reg() -> std::sync::MutexGuard<'static, Vec<Entry>> {
    REG.lock().unwrap_or_else(|e| e.into_inner())
}

/// What kind of run a host id names: a landing batch (`b480-…`), a debt, or a task's step.
fn classify(id: &str, key: &str, kind: &str) -> (u64, String, String) {
    let task = key
        .strip_prefix("task ")
        .and_then(|n| n.parse::<u64>().ok())
        .or_else(|| crate::sweep::parse_host_id(id).map(|(t, _)| t));
    if let Some(n) = task {
        let owner = if kind == "debt" {
            format!("debt #{n}")
        } else {
            format!("#{n}")
        };
        return (n, owner, shown(kind));
    }
    match crate::sweep::parse_batch_host_id(id) {
        Some(n) => {
            let k = if id.contains("lint") {
                "landing lint"
            } else {
                "landing suite"
            };
            (0, format!("b{n}"), k.to_string())
        }
        None if kind == "debt" => (0, id.to_string(), shown(kind)),
        None => (0, id.to_string(), shown(kind)),
    }
}

/// The words for a run's kind: the holds say `check`, `test_step`, `batch` or `debt`.
fn shown(kind: &str) -> String {
    match kind {
        "check" => "agent check",
        "test_step" => "test step",
        "debt" => "debt payment",
        "script" => "agent script",
        k => k,
    }
    .to_string()
}

/// A request for a pool unit that has not been granted: removed when dropped.
pub struct WaitGuard {
    scope: String,
    id: String,
}

/// Note that `task`'s `kind` of run waits for a runner pool unit.
pub fn waiting(d: &Daemon, task: u64, kind: &str, owner: &str) -> WaitGuard {
    waiting_at(&d.cfg.hosts_dir(), task, kind, owner)
}

/// [`waiting`] under a hosts directory given.
pub fn waiting_at(hosts_dir: &Path, task: u64, kind: &str, owner: &str) -> WaitGuard {
    let scope = hosts_dir.display().to_string();
    let id = format!("wait-{task}-{owner}-{kind}");
    let now = now_ms();
    reg().push(Entry {
        scope: scope.clone(),
        id: id.clone(),
        task,
        owner: owner.to_string(),
        kind: kind.to_string(),
        waiting: true,
        since_ms: now,
        updated_ms: now,
        ..Default::default()
    });
    WaitGuard { scope, id }
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        reg().retain(|e| !(e.scope == self.scope && e.id == self.id));
    }
}

/// A run went out: enter it (replacing a waiting entry of the same owner).
#[allow(clippy::too_many_arguments)]
pub fn started(
    scope: &Path,
    id: &str,
    key: &str,
    kind: &str,
    suite: &str,
    runs_on: &str,
    shards: u32,
    record: &Path,
    limit_ms: u64,
) {
    let scope = scope.display().to_string();
    let (task, owner, kind) = classify(id, key, kind);
    let now = now_ms();
    let mut r = reg();
    r.retain(|e| !(e.scope == scope && e.waiting && e.task == task && e.owner == owner));
    r.retain(|e| !(e.scope == scope && e.id == id));
    r.push(Entry {
        scope,
        id: id.to_string(),
        task,
        owner,
        kind,
        suite: suite.to_string(),
        runs_on: runs_on.to_string(),
        shards: shards.max(1),
        record: Some(record.to_path_buf()),
        since_ms: now,
        updated_ms: now,
        limit_ms,
        ..Default::default()
    });
}

/// The run's poll succeeded at `now` and found it still going; `picked_ms` is when a runner
/// took it, if one has.
pub fn polled(record: &Path, picked_ms: Option<u64>, now: u64) {
    for e in reg()
        .iter_mut()
        .filter(|e| e.record.as_deref() == Some(record))
    {
        e.picked_ms = picked_ms;
        e.polled_ms = Some(now);
        e.poll_error = None;
        e.gave_up = None;
    }
}

/// The run `id`, recorded at `record`, is about to be watched. A retry (`-r1`), a shard rerun
/// (`-s1`) and a later wave (`-w2`) have their own id and record, so the open entry of the run
/// they stand in for moves to that record; without this its polls reach no entry and a live run
/// looks stale (decision 4320).
pub fn follow(record: &Path, id: &str, now: u64) {
    let mut r = reg();
    if let Some(e) = r.iter_mut().find(|e| e.record.as_deref() == Some(record)) {
        e.gave_up = None;
        return;
    }
    let attempt_of = |e: &Entry| {
        e.finished_ms.is_none()
            && e.record.as_deref().and_then(Path::parent) == record.parent()
            && id
                .strip_prefix(e.id.as_str())
                .is_some_and(is_attempt_suffix)
    };
    if let Some(e) = r.iter_mut().find(|e| attempt_of(e)) {
        e.record = Some(record.to_path_buf());
        e.jobs.clear();
        e.picked_ms = None;
        e.polled_ms = Some(now);
        e.updated_ms = now;
        e.poll_error = None;
        e.gave_up = None;
    }
}

/// One or more of `-r<n>`, `-s<n>` and `-w<n>`.
fn is_attempt_suffix(s: &str) -> bool {
    s.strip_prefix('-').is_some_and(|s| {
        s.split('-').all(|p| {
            p.strip_prefix(['r', 's', 'w'])
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
    })
}

/// The watch of the run at `record` ended at `now` because of `why`. The first reason stands.
pub fn gave_up(record: &Path, why: &str, now: u64) {
    for e in reg()
        .iter_mut()
        .filter(|e| e.record.as_deref() == Some(record))
    {
        e.gave_up
            .get_or_insert_with(|| (why.chars().take(200).collect(), now));
    }
}

/// A node run has been quiet this long before its quiet time is named (as `node_jobs::QUIET_S`).
const QUIET_NAMED_S: u64 = 600;

/// Record the quiet time the node reports for the open run with job `id`. Display only.
pub fn set_quiet(id: &str, quiet_s: u64) {
    for e in reg()
        .iter_mut()
        .filter(|e| e.id == id && e.finished_ms.is_none() && is_node_run(e))
    {
        e.quiet_s = Some(quiet_s);
    }
}

/// How long a step silent for `silent_ms` counts as silent when it waits on a run: a run that a
/// runner took, that is within its limit (plus a margin), counts from its last successful poll.
/// Otherwise `silent_ms` stands.
fn quiet_ms(
    silent_ms: u64,
    picked_ms: Option<u64>,
    polled_ms: Option<u64>,
    limit_ms: u64,
    now: u64,
) -> u64 {
    match (picked_ms, polled_ms) {
        (Some(picked), Some(polled))
            if now
                < picked
                    .saturating_add(limit_ms)
                    .saturating_add(LIMIT_MARGIN_MS) =>
        {
            silent_ms.min(now.saturating_sub(polled))
        }
        _ => silent_ms,
    }
}

/// How long a step waiting on a node run is silent: a run polled lately speaks from its last
/// poll; one never polled, or whose last poll is older than the miss budget, is as silent as the
/// step (#1492).
fn node_quiet_ms(silent_ms: u64, since_ms: u64, polled_ms: Option<u64>, now: u64) -> u64 {
    match polled_ms {
        Some(p) if now.saturating_sub(p) < NODE_MISS_BUDGET_MS => {
            silent_ms.min(now.saturating_sub(p))
        }
        Some(_) => silent_ms,
        None => silent_ms.max(now.saturating_sub(since_ms)),
    }
}

/// [`quiet_ms`] over the unfinished GitHub runs of `task` under `scope`: the least silent one
/// speaks for the step.
pub fn remote_quiet_ms(scope: &Path, task: u64, silent_ms: u64, now: u64) -> u64 {
    let scope = scope.display().to_string();
    reg()
        .iter()
        .filter(|e| e.scope == scope && e.task == task)
        .filter(|e| e.finished_ms.is_none() && !e.waiting)
        .map(|e| {
            if is_node_run(e) {
                node_quiet_ms(silent_ms, e.since_ms, e.polled_ms, now)
            } else {
                quiet_ms(silent_ms, e.picked_ms, e.polled_ms, e.limit_ms, now)
            }
        })
        .fold(silent_ms, u64::min)
}

/// `task` has a request for a GitHub runner pool unit that has not been granted.
pub fn pool_waiting(scope: &Path, task: u64) -> bool {
    let scope = scope.display().to_string();
    reg()
        .iter()
        .any(|e| e.scope == scope && e.task == task && e.waiting)
}

/// Drop each waiting entry under `scope` that began at or before `cutoff_ms` and whose task has no
/// request left anywhere (`has_request` says): its guard's thread is gone or stuck, so the step
/// is not queued for a runner, nothing is running it (#3297). Returns the tasks dropped.
pub fn drop_orphan_waits(
    scope: &Path,
    cutoff_ms: u64,
    has_request: &dyn Fn(u64) -> bool,
) -> Vec<u64> {
    let scope = scope.display().to_string();
    let mut gone = vec![];
    reg().retain(|e| {
        let orphan =
            e.scope == scope && e.waiting && e.since_ms <= cutoff_ms && !has_request(e.task);
        if orphan {
            gone.push(e.task);
        }
        !orphan
    });
    gone
}

/// `task` has a request waiting for a pool unit and no open run that was granted one.
pub fn pool_only_waiting(scope: &Path, task: u64) -> bool {
    let scope = scope.display().to_string();
    let reg = reg();
    let mut mine = reg.iter().filter(|e| e.scope == scope && e.task == task);
    let waiting = mine.clone().any(|e| e.waiting);
    waiting && !mine.any(|e| e.finished_ms.is_none() && !e.waiting)
}

/// When the oldest open GitHub run of `task` under `scope` went out: one that holds a pool unit
/// (not a request still waiting for one, not a node run, not finished). `None` without one.
/// For overloaded:slots, which names an urgent task holding the pool (s2310).
pub fn on_github_of(scope: &Path, task: u64) -> Option<u64> {
    let scope = scope.display().to_string();
    reg()
        .iter()
        .filter(|e| e.scope == scope && e.task == task)
        .filter(|e| e.finished_ms.is_none() && !e.waiting && !is_node_run(e))
        .map(|e| e.since_ms)
        .min()
}

/// The run of `task` under `scope` that is open on a node or GitHub (not a request still waiting
/// for a runner), as words. A GitHub run that was never polled and has been open `stale_ms` or
/// longer is not counted (#2484): a poll runs in the step host, so a run never polled after that
/// long has no poll behind it, and it must not keep a silent host from being restarted.
pub fn running_of(scope: &Path, task: u64, now: u64, stale_ms: u64) -> Option<String> {
    let scope = scope.display().to_string();
    reg()
        .iter()
        .filter(|e| {
            e.scope == scope
                && e.task == task
                && e.finished_ms.is_none()
                && !e.waiting
                && !(!is_node_run(e)
                    && e.polled_ms.is_none()
                    && now.saturating_sub(e.since_ms) >= stale_ms)
                && !poll_is_stale(e, now)
        })
        .max_by_key(|e| e.since_ms)
        .map(|e| {
            let on = if e.runs_on.is_empty() {
                "GitHub"
            } else {
                e.runs_on.as_str()
            };
            let quiet = match e.quiet_s {
                Some(q) if q >= QUIET_NAMED_S => format!(", no output for {} min", q / 60),
                _ => String::new(),
            };
            format!("an open {} on {on}{quiet}", e.kind)
        })
}

/// A GitHub run is not live once its last successful poll is this old: above the poll backoff cap
/// ([`crate::remote::RUN_POLL_MAX_BACKOFF_S`]), so a run polled on schedule never reaches it
/// (decisions 3109 and 4320).
pub const POLL_STALE_MS: u64 = 15 * 60 * 1000;
const _: () = assert!(crate::remote::RUN_POLL_MAX_BACKOFF_S * 1000 < POLL_STALE_MS);

/// Was this GitHub run polled, but not for [`POLL_STALE_MS`]? Node runs never are.
fn poll_is_stale(e: &Entry, now: u64) -> bool {
    !is_node_run(e)
        && !e.waiting
        && e.polled_ms
            .is_some_and(|p| now.saturating_sub(p) >= POLL_STALE_MS)
}

/// The open GitHub runs of `task` under `scope` whose last poll is [`POLL_STALE_MS`] or more old:
/// `(id, record, poll age in ms)`.
pub fn polled_stale_of(scope: &Path, task: u64, now: u64) -> Vec<(String, Option<PathBuf>, u64)> {
    let scope = scope.display().to_string();
    reg()
        .iter()
        .filter(|e| e.scope == scope && e.task == task && e.finished_ms.is_none())
        .filter(|e| poll_is_stale(e, now))
        .map(|e| {
            (
                e.id.clone(),
                e.record.clone(),
                now.saturating_sub(e.polled_ms.unwrap_or(0)),
            )
        })
        .collect()
}

/// The ids of the stale runs ([`polled_stale_of`]) of `task` whose step (the same owner and
/// kind of run) has another run polled within [`POLL_STALE_MS`]: a newer one replaced them.
pub fn replaced_polls_of(scope: &Path, task: u64, now: u64) -> Vec<String> {
    let scope = scope.display().to_string();
    let reg = reg();
    let mine = || reg.iter().filter(|e| e.scope == scope && e.task == task);
    let fresh = |old: &Entry| {
        mine().any(|e| {
            e.id != old.id
                && e.owner == old.owner
                && e.kind == old.kind
                && e.polled_ms
                    .is_some_and(|p| now.saturating_sub(p) < POLL_STALE_MS)
        })
    };
    mine()
        .filter(|e| e.finished_ms.is_none() && poll_is_stale(e, now) && fresh(e))
        .map(|e| e.id.clone())
        .collect()
}

/// A poll of the run at `record` failed at `now` with `msg`.
pub fn poll_failed(record: &Path, msg: &str, now: u64) {
    for e in reg()
        .iter_mut()
        .filter(|e| e.record.as_deref() == Some(record))
    {
        e.poll_error = Some((msg.chars().take(200).collect(), now));
    }
}

/// The GitHub runs that make `task` look alive to nothing: every unfinished run of `task` under
/// `scope` is a GitHub run that was never polled and went out `stale_ms` or longer ago, and none
/// waits for a pool unit. Each is `(id, record)`. Empty when the task has no such run, or any
/// other open run (polled, on a node, or waiting).
pub fn never_polled_of(
    scope: &Path,
    task: u64,
    now: u64,
    stale_ms: u64,
) -> Vec<(String, Option<PathBuf>)> {
    let scope = scope.display().to_string();
    let reg = reg();
    let open: Vec<&Entry> = reg
        .iter()
        .filter(|e| e.scope == scope && e.task == task && e.finished_ms.is_none())
        .collect();
    let dead = |e: &Entry| {
        !e.waiting
            && !is_node_run(e)
            && e.polled_ms.is_none()
            && now.saturating_sub(e.since_ms) >= stale_ms
    };
    if open.is_empty() || !open.iter().all(|e| dead(e)) {
        return vec![];
    }
    open.iter()
        .map(|e| (e.id.clone(), e.record.clone()))
        .collect()
}

/// One short line for each unfinished run of `task` under `scope`: kind, where it runs, whether it
/// waits for a runner, and the age of its last successful poll. Evidence for `stuck:long`.
pub fn open_of(scope: &Path, task: u64, now: u64) -> Vec<String> {
    let scope = scope.display().to_string();
    reg()
        .iter()
        .filter(|e| e.scope == scope && e.task == task && e.finished_ms.is_none())
        .map(|e| {
            let poll = e.polled_ms.map_or("never polled".to_string(), |p| {
                format!("polled {} min ago", now.saturating_sub(p) / 60_000)
            });
            let on = if e.runs_on.is_empty() {
                "no runner yet"
            } else {
                e.runs_on.as_str()
            };
            let quiet = e
                .quiet_s
                .map_or(String::new(), |q| format!(", no output for {} min", q / 60));
            let failed = e.poll_error.as_ref().map_or(String::new(), |(m, at)| {
                format!(
                    ", last poll failed {} min ago: {m}",
                    now.saturating_sub(*at) / 60_000
                )
            });
            let gave_up = e.gave_up.as_ref().map_or(String::new(), |(why, at)| {
                format!(
                    ", poll gave up {} min ago: {why}",
                    now.saturating_sub(*at) / 60_000
                )
            });
            format!(
                "{} on {on}, waiting {}, {poll}{failed}{gave_up}{quiet}",
                e.kind, e.waiting
            )
        })
        .collect()
}

/// The run ended: how, from its record (collected with code 0 is green).
pub fn finished(scope: &Path, id: &str, outcome: Option<&str>) {
    let scope = scope.display().to_string();
    let now = now_ms();
    let mut r = reg();
    for e in r.iter_mut().filter(|e| e.scope == scope && e.id == id) {
        e.finished_ms = Some(now);
        e.updated_ms = now;
        e.outcome = outcome.unwrap_or("cancelled").to_string();
    }
}

/// The jobs the run's poll just read, with the time.
pub fn set_jobs(record: &Path, jobs: Vec<Job>) {
    let now = now_ms();
    for e in reg()
        .iter_mut()
        .filter(|e| e.record.as_deref() == Some(record))
    {
        if e.jobs
            .iter()
            .map(|j| (&j.state, &j.step))
            .collect::<Vec<_>>()
            != jobs.iter().map(|j| (&j.state, &j.step)).collect::<Vec<_>>()
        {
            e.updated_ms = now;
        }
        e.jobs = jobs.clone();
    }
}

/// A run that is on a node: `runs_on` is "node <name>".
fn is_node_run(e: &Entry) -> bool {
    e.runs_on.starts_with("node ")
}

/// A run went out to the node `node`: enter it, as [`started`] does for GitHub. It is told apart
/// by its `runs_on`, "node <name>", and has no GitHub run, so no jobs and no link.
pub fn node_started(scope: &Path, id: &str, suite: &str, node: &str, record: &Path) {
    let kind = if crate::sweep::parse_batch_host_id(id).is_some() {
        "batch"
    } else if id.contains("-script") {
        "script"
    } else if id.contains("check") {
        "check"
    } else {
        "test_step"
    };
    started(
        scope,
        id,
        "",
        kind,
        suite,
        &format!("node {node}"),
        1,
        record,
        0,
    );
}

/// The record's stage, for the run's own line.
fn stage(record: &Path) -> (String, String, Option<u64>) {
    match crate::remote::run_stage(record) {
        Some(v) => v,
        None => ("queued".into(), String::new(), None),
    }
}

fn mins(s: u64) -> String {
    if s < 90 {
        format!("{s} s")
    } else {
        format!("{} min", s / 60)
    }
}

/// The section for the home view (empty when no project runs on GitHub or on a node).
pub fn view(
    d: &Daemon,
    rows: &dyn Fn(u64) -> Option<(String, String, String, String)>,
    project: &str,
) -> GithubRunList {
    let now = now_ms();
    let scope = d.cfg.hosts_dir().display().to_string();
    let enabled = crate::remote::any_remote(d) || d.nodes.cfg(&d.cfg.config_dir).enabled;
    let mut mine: Vec<Entry> = {
        let mut r = reg();
        r.retain(|e| {
            e.finished_ms
                .is_none_or(|f| now.saturating_sub(f) < KEEP_MS)
        });
        r.iter().filter(|e| e.scope == scope).cloned().collect()
    };
    // A project filter keeps the runs of that project's tasks (the rows say which); a landing
    // batch has no task and is kept.
    mine.retain(|e| project.is_empty() || e.task == 0 || rows(e.task).is_some());
    // Running ones first (the oldest first), then the waiting in the order they will start
    // (the order they asked), then the finished.
    let rank = |e: &Entry| (e.finished_ms.is_some() as u8, e.waiting as u8, e.since_ms);
    mine.sort_by_key(rank);
    let runs: Vec<GithubRun> = mine
        .iter()
        .map(|e| {
            let (title, task_state, activity, project_name) = rows(e.task).unwrap_or_default();
            let (st, url, picked) = match (&e.record, e.waiting) {
                // A run on a node has no GitHub run to look at: it is running from when it went.
                _ if is_node_run(e) && !e.waiting => ("running".into(), String::new(), None),
                (Some(rec), false) => stage(rec),
                _ => ("waiting".into(), String::new(), None),
            };
            let state = if e.finished_ms.is_some() {
                e.outcome.clone()
            } else {
                st
            };
            let since = if e.finished_ms.is_some() {
                e.finished_ms.unwrap_or(now)
            } else {
                picked.unwrap_or(e.since_ms)
            };
            let elapsed_s = if e.finished_ms.is_some() {
                0
            } else {
                now.saturating_sub(since) / 1000
            };
            let jobs: Vec<GithubJob> = e
                .jobs
                .iter()
                .map(|j| GithubJob {
                    name: j.name.clone(),
                    state: j.state.clone(),
                    conclusion: j.conclusion.clone(),
                    step: j.step.clone(),
                    url: j.url.clone(),
                })
                .collect();
            let done = e.jobs.iter().filter(|j| j.state == "done").count();
            let progress = if e.finished_ms.is_some() || e.waiting {
                String::new()
            } else {
                let step = e
                    .jobs
                    .iter()
                    .find(|j| !j.step.is_empty())
                    .map(|j| j.step.clone());
                let mut p = if state == "running" {
                    format!("running {}", mins(elapsed_s))
                } else {
                    String::new()
                };
                if e.jobs.len() > 1 {
                    p = format!("{done} of {} jobs done", e.jobs.len());
                }
                if let Some(s) = step {
                    p = format!("{p}, step {s}");
                }
                p
            };
            GithubRun {
                id: e.id.clone(),
                task: e.task,
                title,
                owner: e.owner.clone(),
                task_state,
                task_activity: activity,
                kind: e.kind.clone(),
                suite: e.suite.clone(),
                runs_on: e.runs_on.clone(),
                shards: e.shards,
                state,
                elapsed_s,
                url,
                jobs,
                progress,
                updated_ago_s: now.saturating_sub(e.updated_ms) / 1000,
                project: project_name,
            }
        })
        .collect();
    let used = d.broker.used(mason_scheduler::GHA);
    let limit = d.broker.limit(mason_scheduler::GHA).unwrap_or(0);
    let waiting = runs.iter().filter(|r| r.state == "waiting").count() as u32;
    GithubRunList {
        enabled,
        pool_used: used,
        pool_limit: limit,
        waiting,
        runs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_core::health::{judge, Facts, Limits};

    const MIN: u64 = 60 * 1000;
    const LIMIT: u64 = 90 * MIN;
    const PICKED: u64 = 1_000 * MIN;

    fn reported(silent_ms: u64) -> bool {
        let x = Facts {
            silent_hosts: vec![(7, silent_ms)],
            ..Default::default()
        };
        judge(&x, &Limits::default())
            .iter()
            .any(|f| f.key == "stuck:host:7")
    }

    /// A registry scope of the test's own, with one run of task 7 in it.
    fn run(name: &str) -> (PathBuf, PathBuf) {
        let scope = PathBuf::from(format!("/nowhere/{name}/hosts"));
        let record = PathBuf::from(format!("/nowhere/{name}/t7r1-u.remote"));
        started(
            &scope,
            "t7r1-u",
            "task 7",
            "test_step",
            "u",
            "ubuntu-latest",
            1,
            &record,
            LIMIT,
        );
        (scope, record)
    }

    #[test]
    fn a_waiting_entry_without_a_request_is_dropped() {
        let scope = PathBuf::from("/nowhere/orphan/hosts");
        let _a = waiting_at(&scope, 31, "test_step", "place:u");
        let _b = waiting_at(&scope, 32, "test_step", "place:u");
        let cutoff = now_ms() + 1;
        let gone = drop_orphan_waits(&scope, cutoff, &|t| t == 32);
        assert_eq!(gone, vec![31]);
        assert!(!pool_waiting(&scope, 31));
        assert!(pool_waiting(&scope, 32));
        // A wait younger than the cutoff is kept even with no request.
        let _c = waiting_at(&scope, 33, "test_step", "place:u");
        assert!(drop_orphan_waits(&scope, 0, &|_| false).is_empty());
        assert!(pool_waiting(&scope, 33));
    }

    #[test]
    fn an_unpolled_github_run_past_the_threshold_is_not_live() {
        let (scope, record) = run("unpolled_stale");
        let since = reg()
            .iter()
            .find(|e| e.scope == scope.display().to_string())
            .unwrap()
            .since_ms;
        let stale = 30 * MIN;
        assert_eq!(running_of(&scope, 7, since + 31 * MIN, stale), None);
        assert_eq!(
            running_of(&scope, 7, since + 5 * MIN, stale).as_deref(),
            Some("an open test step on ubuntu-latest")
        );
        polled(&record, Some(PICKED), since + 30 * MIN);
        assert!(running_of(&scope, 7, since + 31 * MIN, stale).is_some());
    }

    #[test]
    fn a_github_run_polled_long_ago_is_not_live() {
        let (scope, record) = run("polled_long_ago");
        let t0 = 1_000 * MIN;
        polled(&record, Some(PICKED), t0);
        let now = t0 + POLL_STALE_MS;
        assert_eq!(running_of(&scope, 7, now, 30 * MIN), None);
        let stale = polled_stale_of(&scope, 7, now);
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].0, "t7r1-u");
        assert_eq!(stale[0].2, POLL_STALE_MS);
        // Replaced only by a polled run of the same step.
        assert!(replaced_polls_of(&scope, 7, now).is_empty());
        for (id, kind) in [("t7r2-c", "check"), ("t7r2-u", "test_step")] {
            let newer = record.with_file_name(format!("{id}.remote"));
            started(
                &scope,
                id,
                "task 7",
                kind,
                "unit",
                "ubuntu-latest",
                1,
                &newer,
                60 * MIN,
            );
            polled(&newer, Some(PICKED), now);
            let want: &[&str] = if kind == "check" { &[] } else { &["t7r1-u"] };
            assert_eq!(replaced_polls_of(&scope, 7, now), want);
        }
    }

    #[test]
    fn a_github_run_polled_inside_the_window_stays_live() {
        let (scope, record) = run("polled_inside");
        let t0 = 1_000 * MIN;
        polled(&record, Some(PICKED), t0);
        let now = t0 + POLL_STALE_MS - 1;
        assert!(running_of(&scope, 7, now, 30 * MIN).is_some());
        assert!(polled_stale_of(&scope, 7, now).is_empty());
    }

    #[test]
    fn node_run_is_never_stale() {
        let scope = PathBuf::from("/nowhere/stale_node/hosts");
        let record = PathBuf::from("/nowhere/stale_node/t7r1-n.remote");
        node_started(&scope, "t7r1-n", "task 7", "marmot", &record);
        polled(&record, None, 1_000 * MIN);
        let now = 1_000 * MIN + 10 * POLL_STALE_MS;
        assert!(running_of(&scope, 7, now, 30 * MIN).is_some());
        assert!(polled_stale_of(&scope, 7, now).is_empty());
    }

    #[test]
    fn a_failed_poll_is_named_in_the_open_run_evidence() {
        let (scope, record) = run("poll_failed");
        let t0 = 1_000 * MIN;
        polled(&record, Some(PICKED), t0);
        poll_failed(&record, "HTTP 502", t0 + 5 * MIN);
        let lines = open_of(&scope, 7, t0 + 8 * MIN);
        assert!(lines[0].contains("last poll failed 3 min ago: HTTP 502"));
        polled(&record, Some(PICKED), t0 + 9 * MIN);
        assert!(!open_of(&scope, 7, t0 + 9 * MIN)[0].contains("failed"));
    }

    #[test]
    fn gave_up_keeps_the_first_reason_and_open_of_names_it() {
        let (scope, record) = run("gave_up");
        let t0 = 1_000 * MIN;
        polled(&record, Some(PICKED), t0);
        gave_up(&record, "GitHub did not answer", t0 + MIN);
        gave_up(&record, "later", t0 + 2 * MIN);
        let line = open_of(&scope, 7, t0 + 4 * MIN).remove(0);
        assert!(line.contains("poll gave up 3 min ago: GitHub did not answer"));
        assert_eq!(of_task(&scope, 7).len(), 1);
        polled(&record, Some(PICKED), t0 + 5 * MIN);
        assert!(!open_of(&scope, 7, t0 + 5 * MIN)[0].contains("gave up"));
    }

    #[test]
    fn a_retrys_polls_keep_the_first_runs_entry_live() {
        let (scope, record) = run("retry_follows");
        let t0 = 1_000 * MIN;
        polled(&record, Some(PICKED), t0);
        gave_up(&record, "the run was cut", t0);
        // Another task's id that only shares the prefix is not an attempt of this run.
        let other = record.with_file_name("t7r1-u2.remote");
        follow(&other, "t7r1-u2", t0);
        let retry = record.with_file_name("t7r1-u-r1-s1.remote");
        follow(&retry, "t7r1-u-r1-s1", t0 + 20 * MIN);
        assert!(!open_of(&scope, 7, t0 + 20 * MIN)[0].contains("gave up"));
        polled(&retry, None, t0 + 40 * MIN);
        assert!(polled_stale_of(&scope, 7, t0 + 40 * MIN).is_empty());
        assert_eq!(of_task(&scope, 7).len(), 1);
    }

    #[test]
    fn an_unpolled_node_run_stays_live_and_finished_or_waiting_do_not_count() {
        let scope = PathBuf::from("/nowhere/unpolled_node/hosts");
        let record = PathBuf::from("/nowhere/unpolled_node/t7r1-n.remote");
        node_started(&scope, "t7r1-n", "task 7", "marmot", &record);
        let since = reg()
            .iter()
            .find(|e| e.scope == scope.display().to_string())
            .unwrap()
            .since_ms;
        assert!(running_of(&scope, 7, since + 31 * MIN, 30 * MIN).is_some());
        finished(&scope, "t7r1-n", Some("success"));
        assert_eq!(running_of(&scope, 7, since + 1, 30 * MIN), None);
    }

    #[test]
    fn a_picked_up_run_inside_its_limit_is_not_silent() {
        let (scope, record) = run("inside");
        let now = PICKED + 60 * MIN;
        polled(&record, Some(PICKED), now - 2 * MIN);
        let quiet = remote_quiet_ms(&scope, 7, 60 * MIN, now);
        assert_eq!(quiet, 2 * MIN);
        assert!(!reported(quiet));
    }

    #[test]
    fn running_of_names_the_newest_open_run_and_its_quiet_time() {
        let scope = PathBuf::from("/nowhere/quiet_node/hosts");
        let old = PathBuf::from("/nowhere/quiet_node/t7r1-u.remote");
        let new = PathBuf::from("/nowhere/quiet_node/t7r2-check-n.remote");
        started(
            &scope,
            "t7r1-u",
            "task 7",
            "check",
            "u",
            "ubuntu-latest",
            1,
            &old,
            LIMIT,
        );
        polled(&old, Some(PICKED), now_ms());
        std::thread::sleep(std::time::Duration::from_millis(2));
        node_started(&scope, "t7r2-check-n", "task 7", "marmot", &new);
        let now = now_ms();
        assert_eq!(
            running_of(&scope, 7, now, 30 * MIN).as_deref(),
            Some("an open agent check on node marmot")
        );
        set_quiet("t7r2-check-n", 75 * 60);
        assert_eq!(
            running_of(&scope, 7, now, 30 * MIN).as_deref(),
            Some("an open agent check on node marmot, no output for 75 min")
        );
        assert!(open_of(&scope, 7, now)
            .iter()
            .any(|l| l.contains("node marmot") && l.contains("no output for 75 min")));
        set_quiet("t7r2-check-n", 60);
        assert_eq!(
            running_of(&scope, 7, now, 30 * MIN).as_deref(),
            Some("an open agent check on node marmot")
        );
    }

    #[test]
    fn pool_waiting_lasts_from_waiting_to_the_guard_drop() {
        let (scope, _) = run("poolwait");
        // A started run is not a pool wait.
        assert!(!pool_waiting(&scope, 7));
        let id = "wait-7-#7-test_step".to_string();
        reg().push(Entry {
            scope: scope.display().to_string(),
            id: id.clone(),
            task: 7,
            waiting: true,
            ..Default::default()
        });
        let guard = WaitGuard {
            scope: scope.display().to_string(),
            id,
        };
        assert!(pool_waiting(&scope, 7));
        assert!(!pool_waiting(&scope, 8));
        drop(guard);
        assert!(!pool_waiting(&scope, 7));
    }

    #[test]
    fn on_github_of_counts_only_open_github_runs() {
        let (scope, _) = run("ongithub");
        assert!(on_github_of(&scope, 7).is_some());
        assert_eq!(on_github_of(&scope, 8), None);
        // A request still waiting for a pool unit holds none.
        let s = scope.display().to_string();
        reg().push(Entry {
            scope: s.clone(),
            id: "wait-9-#9-check".into(),
            task: 9,
            waiting: true,
            ..Default::default()
        });
        assert_eq!(on_github_of(&scope, 9), None);
        // A node run is not on GitHub.
        node_started(
            &scope,
            "t10r1-u",
            "u",
            "marmot",
            &PathBuf::from("/nowhere/ongithub/t10r1-u.remote"),
        );
        assert_eq!(on_github_of(&scope, 10), None);
        // A finished run holds nothing.
        finished(&scope, "t7r1-u", Some("green"));
        assert_eq!(on_github_of(&scope, 7), None);
    }

    #[test]
    fn a_run_past_its_limit_and_margin_is_still_silent() {
        let (scope, record) = run("past");
        let now = PICKED + LIMIT + LIMIT_MARGIN_MS;
        polled(&record, Some(PICKED), now - MIN);
        let quiet = remote_quiet_ms(&scope, 7, 100 * MIN, now);
        assert_eq!(quiet, 100 * MIN);
        assert!(reported(quiet));
        // Just inside the margin it is excused.
        assert_eq!(remote_quiet_ms(&scope, 7, 100 * MIN, now - 1), MIN - 1);
    }

    #[test]
    fn node_run_never_polled_past_the_budget_is_silent() {
        let silent = 5 * MIN;
        assert_eq!(node_quiet_ms(silent, 0, None, 30 * MIN), 30 * MIN);
        assert_eq!(node_quiet_ms(silent, 0, Some(29 * MIN), 30 * MIN), MIN);
        assert_eq!(node_quiet_ms(silent, 0, Some(10 * MIN), 30 * MIN), silent);
    }

    #[test]
    fn polls_that_keep_failing_are_reported() {
        let (scope, record) = run("failing");
        polled(&record, Some(PICKED), PICKED);
        let quiet = remote_quiet_ms(&scope, 7, 45 * MIN, PICKED + 31 * MIN);
        assert_eq!(quiet, 31 * MIN);
        assert!(reported(quiet));
    }

    #[test]
    fn only_a_live_picked_up_run_of_the_task_excuses_silence() {
        let (scope, record) = run("others");
        let now = PICKED + 50 * MIN;
        let quiet = |task| remote_quiet_ms(&scope, task, 40 * MIN, now);
        // Never polled, then still queued on GitHub.
        assert_eq!(quiet(7), 40 * MIN);
        polled(&record, None, now);
        assert_eq!(quiet(7), 40 * MIN);
        // A local step has no run, and another daemon's run is not this one's.
        polled(&record, Some(PICKED), now);
        assert_eq!(quiet(8), 40 * MIN);
        assert!(reported(quiet(8)));
        let elsewhere = Path::new("/nowhere/elsewhere/hosts");
        assert_eq!(remote_quiet_ms(elsewhere, 7, 40 * MIN, now), 40 * MIN);
        assert_eq!(quiet(7), 0);
        finished(&scope, "t7r1-u", Some("green"));
        assert_eq!(quiet(7), 40 * MIN);
    }
}
