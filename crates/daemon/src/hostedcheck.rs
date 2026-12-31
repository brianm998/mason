// SPDX-License-Identifier: GPL-3.0-or-later

//! A test command run under a step host, so that a daemon which restarts, or
//! takes over by `exec`, finds it again instead of leaving it orphaned.
//!
//! Used by the develop agent's `run_check` (host id `t<task>r<run>-check<n>`) and
//! by landing's re-test (`b<batch>-retest<n>`). Each run has a record next to its
//! log, `<id>.check`, holding a key (the tree it ran on, and the command) and
//! whether its result has been given to a caller. A call:
//!
//! - attaches to a run with the same key that is in flight (in this process, or
//!   found again after a restart);
//! - takes the result of a run with the same key that finished while the daemon
//!   was away and was never given to anyone;
//! - otherwise starts a new run on the next free number.
//!
//! The limit counts from the host's start, not from the call that collects it.

use crate::daemon::{now_ms, Daemon};
use mason_core::StepRunId;
use mason_landing::git;
use mason_step_host::client::{collect_to_file_until, ClientError};
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use mason_step_host::registry::{read_kv, write_kv, HostInfo};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub struct CheckSpec {
    /// `t5r7-check`, `b3-retest`: the run's number is appended.
    pub id_prefix: String,
    /// Where the log, exit record and run record go.
    pub log_dir: PathBuf,
    pub cmd: String,
    /// A build to run before `cmd` when the check goes to GitHub: it is sent as `RunSpec.build`
    /// of the same run, so one runner builds and tests (#771). Where the check runs here it
    /// is `None` (the build is its own run, holding a `compile` slot).
    pub build: Option<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub limit: Duration,
    /// What the command runs on, from [`tree_key`].
    pub tree: String,
    /// Polled while the command runs: `Some(note)` stops it (the owner skipped or forced
    /// what it belongs to). The outcome then carries the note in `stopped`.
    pub stop: Option<StopFn>,
    /// The machine slots the caller holds while the command runs (empty: none). Written next
    /// to the host so that a daemon which restarts counts them as held until the host's
    /// command ends (s589).
    pub holds: std::collections::BTreeMap<String, u32>,
    /// Whose run it is, as the resources list shows it: `#567 check`.
    pub label: String,
    /// The task and suite a develop-phase `run_check` runs for, so that the one function that
    /// decides where runs go (#698) can say. `None` for everything else.
    pub place: Option<(Option<mason_core::TaskId>, Box<mason_testing::Suite>)>,
    /// A landing check (#702): no task owns it, so it follows the global switch alone.
    pub global: bool,
    /// An agent's `run_check` without `fresh`: a delivered run of the same tree and command
    /// whose result is still on disk answers this call, and nothing is run (#2874). `false`
    /// for everything else (release, landing, the test step).
    pub reuse_delivered: bool,
}

pub use crate::hostholds::{running_holds, HostHold};

fn write_holds(dir: &Path, spec: &CheckSpec) {
    crate::hostholds::write(&HostHold {
        dir: dir.to_path_buf(),
        label: spec.label.clone(),
        uses: spec.holds.clone(),
        ..Default::default()
    });
}

/// Where a check's live counts go: the develop step's run, as the sub-count `name`, from
/// the output of the suite's parser (none: nothing to count).
#[derive(Clone)]
pub struct CheckProgress {
    pub run: StepRunId,
    /// Which entry of the run's check history this run belongs to.
    pub check: usize,
    /// "check cargo-workspace".
    pub name: String,
    pub suite: Option<mason_testing::Suite>,
    /// Where a failure line goes while the run goes on (#1610), and the generation of the run.
    pub watch: Option<(Arc<crate::earlyred::Watch>, u64)>,
    /// A check's build, not its tests: the output counts units compiled (display only) as the
    /// sub-count [`mason_core::buildcount::CHECK_SUB`], against the usual build size of this
    /// suite (the name its past builds were kept under).
    pub build: Option<String>,
}

impl CheckProgress {
    /// A function that takes the output as it arrives, keeps the counts and the test
    /// executable cargo is on, and reports both. For display: no verdict comes of it.
    fn feeder(&self, d: &Arc<Daemon>) -> impl FnMut(&[u8]) {
        let mut live = self
            .suite
            .as_ref()
            .filter(|_| self.build.is_none())
            .and_then(|s| mason_testing::LiveCount::new(s.parser, s))
            .map(|l| (l, Default::default()));
        let unit = self
            .suite
            .as_ref()
            .map(|s| s.unit.clone())
            .unwrap_or_default();
        let mut building = self.build.as_ref().map(|suite| {
            crate::buildfeed::BuildFeed::new(d, self.run, mason_core::buildcount::CHECK_SUB, suite)
        });
        let (d, run, check, name) = (d.clone(), self.run, self.check, self.name.clone());
        let mut partial: Vec<u8> = vec![];
        let mut exe = String::new();
        let watch = self.watch.clone();
        move |b: &[u8]| {
            if let Some(bf) = building.as_mut() {
                bf.feed(b);
            }
            if let Some((l, last)) = live.as_mut() {
                l.feed(b);
                let c: mason_testing::Counts = l.counts();
                if *last != Some(c.passed) {
                    *last = Some(c.passed);
                    d.progress_sub(run, &name, None, |s| {
                        if s.done.source != mason_core::progress::Source::Reported {
                            s.unit.clone_from(&unit);
                            s.done = mason_core::progress::Figure::counted(c.passed);
                        }
                    });
                }
            }
            partial.extend_from_slice(b);
            while let Some(i) = partial.iter().position(|x| *x == b'\n') {
                let line: Vec<u8> = partial.drain(..=i).collect();
                if let Some((w, gen)) = &watch {
                    w.note(*gen, &String::from_utf8_lossy(&line));
                }
                if let Some(e) = executable_of(&String::from_utf8_lossy(&line)) {
                    if e != exe {
                        exe = e.clone();
                        d.check_edit(run, check, |c, _| c.current = e);
                    }
                }
            }
        }
    }
}

/// The test executable a cargo `Running unittests src/lib.rs (target/debug/deps/foo-0123abcd…)`
/// line names (the file's name without cargo's hash), `None` for any other line.
pub fn executable_of(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("Running ")?;
    let path = rest.rsplit_once('(').and_then(|(_, p)| p.strip_suffix(')'));
    let base = path.map(|p| p.rsplit('/').next().unwrap_or(p));
    let name = match base {
        Some(b) => match b.rsplit_once('-') {
            Some((n, h)) if h.len() >= 8 && h.bytes().all(|c| c.is_ascii_hexdigit()) => n,
            _ => b,
        },
        None => rest,
    };
    (!name.is_empty()).then(|| name.to_string())
}

/// See [`CheckSpec::stop`].
pub type StopFn = Arc<dyn Fn() -> Option<String> + Send + Sync>;

#[derive(Clone, Debug)]
pub struct CheckOutcome {
    pub passed: bool,
    pub timed_out: bool,
    /// The last lines of the output.
    pub output: String,
    /// All of the output, for parsing files out of it; `output` is the tail kept for notes.
    pub full: String,
    /// The id of the host that ran it.
    pub id: String,
    /// Why it was stopped before it ended, when [`CheckSpec::stop`] stopped it. Such a run
    /// did not pass or fail; it was not finished.
    pub stopped: Option<String>,
    /// For a run that carried a build and did not pass: which part ended it, "build" or
    /// "run", when the runner said. `None` otherwise.
    pub phase: Option<String>,
    /// `Some(id)` when nothing was run: the result of the earlier, delivered run `id` of the
    /// same tree and command is shown again (#2874).
    pub reused: Option<String>,
}

type Shared = Result<CheckOutcome, String>;

#[derive(Default)]
struct Slot {
    result: Mutex<Option<Shared>>,
    cv: Condvar,
}

fn inflight() -> &'static Mutex<HashMap<PathBuf, Arc<Slot>>> {
    static M: std::sync::OnceLock<Mutex<HashMap<PathBuf, Arc<Slot>>>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

/// What the tree a command will run on is: its committed tree, and, when the
/// worktree differs from it, a hash of the difference. A key no two states share
/// if git cannot say.
pub fn tree_key(wt: &Path) -> String {
    let unique = || format!("unknown-{}", now_ms());
    let Ok(tree) = git::run(wt, &["rev-parse", "HEAD^{tree}"]) else {
        return unique();
    };
    let tree = tree.trim().to_string();
    let Ok(status) = git::run(
        wt,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=all",
        ],
    ) else {
        return unique();
    };
    if status.trim().is_empty() {
        return tree;
    }
    let mut h = Sha256::new();
    h.update(status.as_bytes());
    let Ok(diff) = git::run(wt, &["--no-optional-locks", "diff", "HEAD"]) else {
        return unique();
    };
    h.update(diff.as_bytes());
    let Ok(untracked) = git::run(
        wt,
        &["ls-files", "--others", "--exclude-standard", "--full-name"],
    ) else {
        return unique();
    };
    let files: Vec<&str> = untracked.lines().filter(|l| !l.is_empty()).collect();
    for chunk in files.chunks(200) {
        let mut args = vec!["hash-object", "--no-filters", "--"];
        args.extend(chunk.iter().copied());
        match git::run(wt, &args) {
            Ok(o) => h.update(o.as_bytes()),
            Err(_) => return unique(),
        }
    }
    let sum: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    format!("{tree}+{}", &sum[..16])
}

/// A develop check this process is running: whose it is, and which suite (#826).
#[derive(Clone, Debug, PartialEq, Eq)]
struct LiveCheck {
    task: u64,
    suite: String,
    /// The run's key (tree and command): a call that would attach to it is not its replacement.
    key: String,
}

fn live_checks() -> &'static Mutex<HashMap<String, LiveCheck>> {
    static M: std::sync::OnceLock<Mutex<HashMap<String, LiveCheck>>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

/// Runs asked to cancel, by host id, with the words the owner reads.
fn cancel_requests() -> &'static Mutex<HashMap<String, String>> {
    static M: std::sync::OnceLock<Mutex<HashMap<String, String>>> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

/// The suite a develop check's host id names: `t5r7-check-exit-scripts9` is `exit-scripts`.
fn suite_of(id: &str) -> Option<String> {
    let (_, tail) = id.split_once("-check-")?;
    let s = tail.trim_end_matches(|c: char| c.is_ascii_digit());
    (!s.is_empty()).then(|| s.to_string())
}

/// Which of `live` a new run `id` of `task` and `suite` supersedes: every other run of the
/// same task and suite, whatever its run number. Other suites and other tasks are never named.
fn superseded_by(
    live: &HashMap<String, LiveCheck>,
    id: &str,
    task: u64,
    suite: &str,
) -> Vec<String> {
    let mut v: Vec<String> = live
        .iter()
        .filter(|(i, l)| i.as_str() != id && l.task == task && l.suite == suite)
        .map(|(i, _)| i.clone())
        .collect();
    v.sort();
    v
}

/// Ask the check `id` to end now: a remote one is cancelled on GitHub, its ref deleted and its
/// units freed by the path a skip takes; a local one has its host stopped. The cancellation
/// is logged, and noted beside the run's log for the task's progress.
fn cancel_check(d: &Daemon, id: &str, why: &str) {
    tracing::info!(host = %id, "{why}");
    cancel_requests()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id.to_string(), why.to_string());
    if running(d, id) {
        stop_host(d, id);
    }
}

/// A new check of `suite` by `task` is about to queue as `spec`: cancel this task's runs of the
/// suite that are out (running, or waiting on GitHub) and are not the same run (tree and command),
/// so their units are freed now and not when the new run registers. Returns the ids cancelled.
/// A run with the same key is left alone: the new call attaches to it.
pub fn cancel_superseded(d: &Daemon, task: u64, suite: &str, spec: &CheckSpec) -> Vec<String> {
    let key = run_key(spec);
    let ids: Vec<String> = live_checks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, l)| l.task == task && l.suite == suite && l.key != key)
        .map(|(i, _)| i.clone())
        .collect();
    for id in &ids {
        cancel_check(
            d,
            id,
            &format!(
                "cancelled an older {suite} run ({id}) for #{task}: a newer check replaces it"
            ),
        );
    }
    ids
}

/// The agent step of `task` ended: cancel every check it still has running (#826).
pub fn cancel_task(d: &Daemon, task: u64) -> usize {
    let ids: Vec<String> = live_checks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, l)| l.task == task)
        .map(|(i, _)| i.clone())
        .collect();
    for id in &ids {
        let suite = suite_of(id).unwrap_or_default();
        cancel_check(
            d,
            id,
            &format!("cancelled a {suite} run (#{task}): its develop step ended"),
        );
    }
    ids.len()
}

fn run_key(spec: &CheckSpec) -> String {
    key_of(&spec.tree, &spec.cmd)
}

/// The key a run is filed under: the tree it runs on and the command. A suite's run records and
/// local hosts use the same shape, so a run is only ever reused for what it ran.
pub fn key_of(tree: &str, cmd: &str) -> String {
    let mut h = Sha256::new();
    h.update(tree.as_bytes());
    h.update([0]);
    h.update(cmd.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn record_path(spec: &CheckSpec, id: &str) -> PathBuf {
    spec.log_dir.join(format!("{id}.check"))
}

thread_local! {
    /// The task and run whose `run_check` call is on this thread, while it holds its results
    /// until the agent has its answer ([`hold_results`]).
    static DEFER: std::cell::RefCell<Option<(u64, u64)>> = const { std::cell::RefCell::new(None) };
}

fn deferred_owner() -> Option<(u64, u64)> {
    DEFER.with(|c| *c.borrow())
}

/// Finished runs whose result the agent has not been answered with yet: (log dir, id, key).
type Unanswered = Mutex<HashMap<(u64, u64), Vec<(PathBuf, String, String)>>>;

fn unanswered() -> &'static Unanswered {
    static M: OnceLock<Unanswered> = OnceLock::new();
    M.get_or_init(Default::default)
}

/// Ends [`hold_results`] when dropped.
pub struct HoldGuard(Option<(u64, u64)>);

impl Drop for HoldGuard {
    fn drop(&mut self) {
        DEFER.with(|c| *c.borrow_mut() = self.0);
    }
}

/// For the calls made on this thread while the guard lives, a finished run of `task`'s `run`
/// stays undelivered (so a replay of the call, with the same tree and command, takes its
/// result instead of running it again) until [`answered`] says the agent has the answer.
pub fn hold_results(task: u64, run: u64) -> HoldGuard {
    HoldGuard(DEFER.with(|c| c.replace(Some((task, run)))))
}

/// The agent has the whole answer of its `run_check` call: the runs it used are delivered.
pub fn answered(task: u64, run: u64) {
    let held = unanswered()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(task, run))
        .unwrap_or_default();
    for (log_dir, id, key) in held {
        let _ = write_kv(
            &log_dir.join(format!("{id}.check")),
            &[("key", key), ("delivered", "1".into())],
        );
    }
}

/// The run `id` of `spec` has been answered for: a run of the same tree and command made after
/// this takes a new number, instead of attaching to this one's result. For a check that runs a
/// suite again within one call (#1609).
pub fn release(spec: &CheckSpec, id: &str) {
    // `released`: not reused by a later call either (#2874).
    let _ = write_kv(
        &record_path(spec, id),
        &[
            ("key", run_key(spec)),
            ("delivered", "1".into()),
            ("released", "1".into()),
        ],
    );
}

fn mark_delivered(spec: &CheckSpec, id: &str, key: &str) {
    let _ = write_kv(
        &record_path(spec, id),
        &[("key", key.to_string()), ("delivered", "1".into())],
    );
}

/// Is there already a run of `spec` whose result nobody has been given: one in
/// flight (in this process, or found again after a restart) or one that
/// finished while the daemon was away? Such a call attaches or collects, and
/// starts nothing, so it has nothing to queue for.
pub fn pending(d: &Arc<Daemon>, spec: &CheckSpec) -> bool {
    undelivered(spec).any(|id| {
        inflight()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&d.cfg.hosts_dir().join(&id))
            || matches!(
                mason_step_host::registry::status_of(&host_dir_of(&d.cfg.hosts_dir(), &id)),
                Ok(s) if s.state != mason_step_host::registry::HostState::Lost
            )
            || recorded_off_mac(d, spec, &id)
    })
}

/// Is a run of `spec` (same tree) dispatched to GitHub and not completed? Such a call follows
/// it and queues for nothing: its units are counted already, or are adopted by
/// [`crate::remote::adopt_out_run`] (#1957).
pub fn out_run_recorded(spec: &CheckSpec) -> bool {
    (0u32..)
        .map(|n| format!("{}{n}", spec.id_prefix))
        .map_while(|id| {
            let rec = crate::remote::record_path(&spec.log_dir, &id);
            rec.exists().then_some(rec)
        })
        .any(|rec| crate::remote::out_run(&rec).is_some_and(|(_, _, tree)| tree == spec.tree))
}

/// The ids of the runs of `spec` (same tree and command) whose result nobody has been given.
fn undelivered(spec: &CheckSpec) -> impl Iterator<Item = String> + '_ {
    let key = run_key(spec);
    (0u32..)
        .map(|n| format!("{}{n}", spec.id_prefix))
        .map_while(|id| read_kv(&record_path(spec, &id)).ok().map(|kv| (id, kv)))
        .filter(move |(_, kv)| {
            kv.get("key") == Some(&key) && kv.get("delivered").map(String::as_str) != Some("1")
        })
        .map(|(id, _)| id)
}

/// Does the develop check `id` of `spec` have a run off this Mac to attach to or take (#1244):
/// a job on a paired node, a node's kept result, or a collected GitHub run of this tree? Such a
/// call queues for nothing: a node's slots may all be taken by this very job.
fn recorded_off_mac(d: &Arc<Daemon>, spec: &CheckSpec, id: &str) -> bool {
    check_owner(id).is_some()
        && (crate::node_exec::recorded_node(d, &spec.log_dir, id).is_some()
            || crate::remote::collected(&spec.log_dir, id, &spec.tree).is_some())
}

/// Runs whose kept result a reopened batch has already taken once in this process: a second
/// call for the same step (a retry of a red result) runs the check.
fn taken() -> &'static Mutex<std::collections::HashSet<PathBuf>> {
    static M: OnceLock<Mutex<std::collections::HashSet<PathBuf>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

/// The result of a run of `spec` that finished before a restart, for a landing batch reopened in
/// its first round (#2992): a finished run of this id prefix (which carries the batch, round,
/// tier and suite) over the same tree and command whose result is complete, a GitHub run that
/// was collected or a local run with its exit record. A run cut off, not collected or over
/// another tree is not one: `None`, and the caller runs the check. Each such run is taken once.
pub fn kept_result(d: &Arc<Daemon>, spec: &CheckSpec, first_round: bool) -> Option<CheckOutcome> {
    if !first_round {
        return None;
    }
    let key = run_key(spec);
    for n in 0u32.. {
        let id = format!("{}{n}", spec.id_prefix);
        let Ok(kv) = read_kv(&record_path(spec, &id)) else {
            break;
        };
        let delivered = kv.get("delivered").map(String::as_str) == Some("1");
        let live = inflight()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&d.cfg.hosts_dir().join(&id));
        if !delivered || live || kv.contains_key("superseded") {
            continue;
        }
        let github = crate::remote::collected(&spec.log_dir, &id, &spec.tree);
        let exit = read_kv(&spec.log_dir.join(format!("{id}.exit"))).ok();
        let num = |k: &str| exit.as_ref().and_then(|e| e.get(k)?.parse::<i64>().ok());
        let log = spec.log_dir.join(format!("{id}.log"));
        let facts = crate::reopen::KeptRun {
            key_match: kv.get("key") == Some(&key),
            tree_match: true,
            collected: github.is_some() || (exit.is_some() && log.exists()),
            signal: github
                .as_ref()
                .map_or_else(|| num("signal").unwrap_or(1) != 0, |f| f.signal != 0),
            timed_out: github.as_ref().is_some_and(|f| f.timed_out),
            stopped: false,
        };
        if !crate::reopen::kept(&facts, first_round) {
            continue;
        }
        if !taken()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(spec.log_dir.join(&id))
        {
            continue;
        }
        return Some(match github {
            Some(f) => collected_outcome(spec, &id, f),
            None => {
                let full = std::fs::read_to_string(&log).unwrap_or_default();
                CheckOutcome {
                    passed: num("code") == Some(0),
                    timed_out: false,
                    output: crate::jobs::tail(&full, 40),
                    full,
                    id,
                    stopped: None,
                    phase: None,
                    reused: None,
                }
            }
        });
    }
    None
}

/// Run `spec` (or attach to, or take the result of, the run that already is it).
/// Blocks until there is a result.
pub fn run(d: &Arc<Daemon>, spec: &CheckSpec, grant: &crate::remote::Grant) -> Shared {
    run_with(d, spec, None, grant)
}

/// [`run`], feeding the develop step's progress with the run's live counts (for display only;
/// the verdict is what the command's exit says, as ever).
pub fn run_with(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
    progress: Option<&CheckProgress>,
    grant: &crate::remote::Grant,
) -> Shared {
    run_observed(d, spec, progress, grant, &|_| {})
}

pub(crate) fn run_observed(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
    progress: Option<&CheckProgress>,
    grant: &crate::remote::Grant,
    waiting: &dyn Fn(&str),
) -> Shared {
    let _ = std::fs::create_dir_all(&spec.log_dir);
    let key = run_key(spec);
    // Find or allocate, one caller at a time, so two calls never take one number.
    // Earlier runs of this prefix on another tree that nobody here is collecting: a call
    // on a new tree means their results will never be asked for.
    let mut superseded: Vec<String> = vec![];
    let mut reuse_of: Option<String> = None;
    let (id, slot, collector) = {
        let mut map = inflight().lock().unwrap_or_else(|e| e.into_inner());
        let mut n = 0u32;
        loop {
            let id = format!("{}{n}", spec.id_prefix);
            let rec = record_path(spec, &id);
            let mapkey = d.cfg.hosts_dir().join(&id);
            match read_kv(&rec) {
                Err(_) => {
                    // A free number: this run is new.
                    for ext in ["log", "exit", "remote"] {
                        let _ = std::fs::remove_file(spec.log_dir.join(format!("{id}.{ext}")));
                    }
                    crate::node_exec::clear_results(&spec.log_dir, &id);
                    let _ = write_kv(&rec, &[("key", key.clone()), ("delivered", "0".into())]);
                    let slot = Arc::new(Slot::default());
                    map.insert(mapkey, slot.clone());
                    break (id, slot, true);
                }
                Ok(kv) => {
                    let same = kv.get("key") == Some(&key);
                    let delivered = kv.get("delivered").map(String::as_str) == Some("1");
                    let reusable = same
                        && delivered
                        && spec.reuse_delivered
                        && !kv.contains_key("superseded")
                        && !kv.contains_key("released")
                        && !map.contains_key(&mapkey)
                        && spec.log_dir.join(format!("{id}.log")).exists();
                    if reusable {
                        reuse_of = Some(id.clone());
                    }
                    if (same && !delivered) || reusable {
                        if let Some(slot) = map.get(&mapkey) {
                            break (id, slot.clone(), false);
                        }
                        // In flight or finished in a daemon that is gone: collect it.
                        let slot = Arc::new(Slot::default());
                        map.insert(mapkey, slot.clone());
                        break (id, slot, true);
                    }
                    if !same && !delivered && !map.contains_key(&mapkey) {
                        superseded.push(id);
                    }
                }
            }
            n += 1;
        }
    };
    for old in superseded {
        if running(d, &old) && stop_host(d, &old) {
            tracing::info!(host = %old, now = %id, "stopped a check on an older tree that nobody will collect");
        }
        crate::node_exec::drop_jobs(d, &spec.log_dir, &old);
        let _ = write_kv(
            &record_path(spec, &old),
            &[
                (
                    "key",
                    read_kv(&record_path(spec, &old))
                        .ok()
                        .and_then(|kv| kv.get("key").cloned())
                        .unwrap_or_default(),
                ),
                ("delivered", "1".into()),
                ("superseded", id.clone()),
            ],
        );
    }
    let mine = check_owner(&id).zip(suite_of(&id));
    if collector {
        if let Some(((task, _), suite)) = &mine {
            let older = {
                let mut live = live_checks().lock().unwrap_or_else(|e| e.into_inner());
                let older = superseded_by(&live, &id, *task, suite);
                live.insert(
                    id.clone(),
                    LiveCheck {
                        task: *task,
                        suite: suite.clone(),
                        key: key.clone(),
                    },
                );
                older
            };
            for old in older {
                cancel_check(
                    d,
                    &old,
                    &format!(
                        "cancelled an older {suite} run ({old}) for #{task}: {id} replaces it"
                    ),
                );
            }
        }
    }
    if !collector {
        let mut g = slot.result.lock().unwrap_or_else(|e| e.into_inner());
        while g.is_none() {
            g = slot.cv.wait(g).unwrap_or_else(|e| e.into_inner());
        }
        return g.clone().unwrap_or_else(|| Err("no result".into()));
    }
    // A panic in the collector leaves every joiner waiting for good (#2926): the guard gives
    // them an error and frees the slot, so the next check of this tree runs again.
    let mut guard = CollectorGuard {
        slot: slot.clone(),
        key: d.cfg.hosts_dir().join(&id),
        armed: true,
    };
    let mut res = collect(d, spec, &id, progress, grant, waiting);
    if reuse_of.as_deref() == Some(id.as_str()) {
        if let Ok(o) = &mut res {
            o.reused = Some(id.clone());
        }
    }
    // A `favor-local` placement stood for this run only (#832).
    if let (Some((t, s)), Some(project)) = (
        spec.place.as_ref(),
        may_leave(d)
            .then(|| crate::remote::project_of(d, &spec.cwd))
            .flatten(),
    ) {
        crate::place::forget(&project, t.map(|t| t.0), &s.name, "check");
    }
    live_checks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    cancel_requests()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    // Given to its callers now: a later call on the same tree runs again. A call that asked
    // for its results to be held (#1051) is not done until its answer is written to the
    // agent: until then a replay of the call, after a takeover, reuses this result.
    match deferred_owner().filter(|_| check_owner(&id).is_some()) {
        Some(owner) => unanswered()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(owner)
            .or_default()
            .push((spec.log_dir.clone(), id.clone(), key.clone())),
        None => mark_delivered(spec, &id, &key),
    }
    {
        let mut g = slot.result.lock().unwrap_or_else(|e| e.into_inner());
        *g = Some(res.clone());
        slot.cv.notify_all();
    }
    inflight()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&d.cfg.hosts_dir().join(&id));
    guard.armed = false;
    res
}

/// Ends a run whose collector died: waiters get `Err("collector died")` and the `inflight`
/// entry goes.
struct CollectorGuard {
    slot: Arc<Slot>,
    key: PathBuf,
    armed: bool,
}

impl Drop for CollectorGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        {
            let mut g = self.slot.result.lock().unwrap_or_else(|e| e.into_inner());
            if g.is_none() {
                *g = Some(Err("collector died".into()));
            }
            self.slot.cv.notify_all();
        }
        inflight()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

/// Is the step host `id` alive with its command still running?
fn running(d: &Daemon, id: &str) -> bool {
    matches!(
        mason_step_host::registry::status_of(&host_dir_of(&d.cfg.hosts_dir(), id)),
        Ok(s) if s.state == mason_step_host::registry::HostState::Running
    )
}

/// Ask the step host `id` to stop its command (and its children). `false`: it could not be
/// reached.
fn stop_host(d: &Daemon, id: &str) -> bool {
    mason_step_host::client::stop_or_reap(&host_dir_of(&d.cfg.hosts_dir(), id), 1000, "daemon")
}

/// The directory of host `id`: where it is now, `h/<id>` or, once retired, `h/done/<id>`. A
/// check whose result was never delivered can be collected from either (a retired host has
/// exited, and its exit record and journal are all collecting reads). The in-flight map keys
/// stay `h/<id>`: a host in flight is running, so never retired.
fn host_dir_of(hosts: &Path, id: &str) -> PathBuf {
    mason_step_host::registry::find_dir(hosts, id)
}

/// The task and run a develop check's host id names (`t575r3670-check-cargo-workspace2`).
pub fn check_owner(id: &str) -> Option<(u64, u64)> {
    let (head, _) = id.split_once("-check")?;
    let (t, r) = head.strip_prefix('t')?.split_once('r')?;
    Some((t.parse().ok()?, r.parse().ok()?))
}

/// Stop develop checks that survived a daemon restart and that no run can collect any more:
/// their task's open run is another one, or none. Their step hosts outlive the daemon by
/// design, and since s589 they keep their slots, so left alone they run a whole suite for
/// nobody while holding a slot (2026-11-18: three such runs beside two real ones, five full
/// suites under a limit of two). A check this process is collecting is never touched, nor
/// one whose run is still open: its agent may call again and attach to it.
pub fn stop_unwanted(d: &Arc<Daemon>) -> usize {
    use mason_step_host::registry::{HostState, Registry};
    let Ok(all) = Registry::new(d.cfg.hosts_dir()).scan() else {
        return 0;
    };
    let Ok(w) = d.world() else { return 0 };
    let mut n = 0;
    for h in all.into_iter().filter(|h| h.state == HostState::Running) {
        let id = h.info.id.clone();
        let Some((task, run)) = check_owner(&id) else {
            continue;
        };
        if inflight()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&h.info.dir)
        {
            continue;
        }
        if w.open_run(mason_core::TaskId(task)) == Some(StepRunId(run)) {
            continue;
        }
        if stop_host(d, &id) {
            tracing::info!(host = %id, "stopped a check whose run is over: nobody can collect it");
            n += 1;
        }
    }
    n
}

/// Where `spec` runs, in words for the agent's result: "on GitHub Actions" or "on this Mac".
pub fn where_ran(d: &Arc<Daemon>, spec: &CheckSpec) -> String {
    use crate::remote as rm;
    // A coordinator runs nothing itself: never "this Mac" (#3155).
    let local = || {
        if crate::place::coordinator_only(d) {
            "on a node or GitHub Actions (this Mac only coordinates)".to_string()
        } else {
            "on this Mac".to_string()
        }
    };
    if !may_leave(d) {
        return local();
    }
    let Some(project) = rm::project_of(d, &spec.cwd) else {
        return local();
    };
    let exec = match spec.place.as_ref() {
        Some((t, s)) => rm::executor_for(d, &project, rm::Kind::Check, Some((*t, &**s))),
        None if spec.global => global_executor(d, &project, spec),
        None => rm::executor_for(d, &project, rm::Kind::Check, None),
    };
    match exec {
        rm::Executor::GitHub { .. } => "on GitHub Actions".to_string(),
        rm::Executor::Node { nid, .. }
            if crate::place::wait_for(&nid) == Some(crate::place::AWAITS_APPROVAL) =>
        {
            crate::place::waits_for_workflow_approval(
                spec.place.as_ref().and_then(|(t, _)| t.map(|t| t.0)),
            )
        }
        rm::Executor::Node { name, .. } if name.is_empty() => "on a node".to_string(),
        rm::Executor::Node { nid, name } => {
            // A `build` or `unit` check says whether its node already held the project (#1677).
            let warm = spec.place.as_ref().is_some_and(|(_, s)| s.check.is_some())
                && d.nodes
                    .view(&nid)
                    .and_then(|v| v.status)
                    .is_some_and(|s| s["mirrors"][&project].is_object());
            if warm {
                format!("on node {name}, warm build")
            } else {
                format!("on node {name}")
            }
        }
        rm::Executor::Local => local(),
    }
}

/// Where a landing check goes: its batch's home first when its id names a batch (#3169).
fn global_executor(d: &Daemon, project: &str, spec: &CheckSpec) -> crate::remote::Executor {
    match crate::batch_home::batch_of(&spec.id_prefix) {
        Some(b) => crate::remote::executor_batch(d, project, b),
        None => crate::remote::executor_global(d, project),
    }
}

/// Can any run leave this machine at all: a project has `[remote_runs]`, or nodes are on or a
/// project is nodes only? Cheap: lets a seam skip finding its project.
fn may_leave(d: &Daemon) -> bool {
    crate::place::coordinator_only(d)
        || crate::remote::any_remote(d)
        || d.projects()
            .values()
            .any(|p| p.services.placement.is_some())
        || d.nodes.cfg(&d.cfg.config_dir).enabled
}

/// Where `spec` goes when it leaves this machine, decided before anything is queued (#759).
fn executor_of(d: &Arc<Daemon>, spec: &CheckSpec) -> Option<crate::remote::Executor> {
    use crate::remote as rm;
    let project = rm::project_of(d, &spec.cwd)?;
    let place = spec.place.as_ref().map(|(t, s)| (*t, &**s));
    Some(match place {
        Some((t, s)) => rm::executor_for(d, &project, rm::Kind::Check, Some((t, s))),
        None if spec.global => global_executor(d, &project, spec),
        None => rm::executor_for(d, &project, rm::Kind::Check, None),
    })
}

/// The runner label when `spec` goes to GitHub, decided before anything is queued (#759).
fn runs_on_github(d: &Arc<Daemon>, spec: &CheckSpec) -> Option<String> {
    use crate::remote as rm;
    if !rm::any_remote(d) {
        return None;
    }
    match executor_of(d, spec)? {
        rm::Executor::GitHub { runs_on } => Some(runs_on),
        // A node run is `node_for`'s.
        rm::Executor::Node { .. } | rm::Executor::Local => None,
    }
}

/// The node `spec` goes to, when `[nodes]` is on and placement says so.
fn node_for(d: &Arc<Daemon>, spec: &CheckSpec) -> Option<(String, String)> {
    use crate::remote as rm;
    if !may_leave(d) {
        return None;
    }
    // A node is named only with `[nodes] enabled`; a nodes-only run waiting for one is a node run
    // even while nodes are off.
    match executor_of(d, spec)? {
        rm::Executor::Node { nid, name } => Some((nid, name)),
        _ => None,
    }
}

/// What `spec` holds when it goes to GitHub: one `gha` unit per job it starts (its shards, else
/// one), and as many `gha-macos` on a macOS runner (#818). `None`: it runs here.
pub fn pool_units(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
) -> Option<std::collections::BTreeMap<String, u32>> {
    let runs_on = runs_on_github(d, spec)?;
    let suite = spec.place.as_ref().map(|(_, s)| &**s);
    Some(crate::remote::units_for(
        &runs_on,
        crate::remote::jobs_of(suite, &spec.cmd),
    ))
}

/// What `spec` holds when it goes to a node: one unit of that node, and nothing of this machine.
/// `None`: it does not go to a node (it runs here or on GitHub).
pub fn node_units(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
) -> Option<std::collections::BTreeMap<String, u32>> {
    let (nid, _) = node_for(d, spec)?;
    let project = crate::remote::project_of(d, &spec.cwd).unwrap_or_default();
    let suite = spec.place.as_ref().map_or("", |(_, s)| s.name.as_str());
    Some(crate::remote::node_units_waiting(
        d, &project, suite, &spec.cmd, &nid,
    ))
}

/// Asked while a check waits for runner units: the unit of a node that has room for it now, or
/// `None` while none has.
pub type NodeHop = Arc<dyn Fn() -> Option<std::collections::BTreeMap<String, u32>> + Send + Sync>;

/// For a check queued for GitHub: what it asks while it waits for runner units, to see whether a
/// node has room for it in the meantime (placement was decided once, when it queued, and a node
/// may have been full then). It answers with the node's unit under the rules every node run
/// answers to: the suite must be allowed to leave this machine (no `remote = false`, device or
/// `exclusive`) and the project to use nodes. `None`: no node could ever take this check, so it
/// only waits for GitHub.
pub fn node_hop(d: &Arc<Daemon>, spec: &CheckSpec) -> Option<NodeHop> {
    runs_on_github(d, spec)?;
    if !d.nodes.cfg(&d.cfg.config_dir).enabled {
        return None;
    }
    let project = crate::remote::project_of(d, &spec.cwd)?;
    let d = d.clone();
    let global = spec.global;
    let place = spec.place.clone();
    if place.is_none() && !global {
        return None;
    }
    let said: Mutex<Option<String>> = Mutex::new(None);
    let label = spec.id_prefix.clone();
    Some(Arc::new(move || {
        let room = match &place {
            Some((task, suite)) => {
                match crate::place::node_room_or_why(&d, &project, task.map(|t| t.0), suite)
                    .and_then(|r| {
                        // Units that requests already wait for are theirs: leaving the runner
                        // line for one that is gone by the time it is asked for costs the check
                        // its place there.
                        let waiting = d.broker.waiting_for(&crate::nodes::resource(&r.nid));
                        if crate::place::unspoken_for(r.free, waiting) {
                            Ok(r)
                        } else {
                            Err(format!(
                                "node {}: its {} free job(s) are asked for by {waiting} waiting request(s)",
                                r.name, r.free
                            ))
                        }
                    }) {
                    Ok(r) => Some(r),
                    Err(why) => {
                        say_no_room(&said, &label, &why);
                        None
                    }
                }
            }
            // A landing check no task or suite describes: only the project's own rules.
            None => crate::nodes::best_room(&d, &project, None),
        }?;
        Some(crate::remote::node_units_of(&room.nid))
    }))
}

/// Should a waiting check say why its look for a node found none? The first time, and again
/// only when the reason changes. Pure.
pub fn new_no_room_reason(said: &mut Option<String>, why: &str) -> bool {
    if said.as_deref() == Some(why) {
        return false;
    }
    *said = Some(why.to_string());
    true
}

fn say_no_room(said: &Mutex<Option<String>>, check: &str, why: &str) {
    let mut g = said.lock().unwrap_or_else(|e| e.into_inner());
    if new_no_room_reason(&mut g, why) {
        tracing::info!(%check, %why, "a check waiting for GitHub runner units found no node with room");
    }
}

/// Does `spec` leave this machine, for GitHub or a node? Then it needs no local `compile` or
/// `test-suite` slot and no CPU or heat gate: it uses nothing on this Mac (#759).
pub fn goes_remote(d: &Arc<Daemon>, spec: &CheckSpec) -> bool {
    runs_on_github(d, spec).is_some()
        || node_for(d, spec).is_some()
        || undelivered(spec).any(|id| recorded_off_mac(d, spec, &id))
}

/// Is `spec` a check that waits on GitHub while it is out? Not when its only host is a node: a
/// project with no GitHub route is never said to wait on GitHub (#3268).
pub fn waits_on_github(d: &Arc<Daemon>, spec: &CheckSpec) -> bool {
    runs_on_github(d, spec).is_some() || node_for(d, spec).is_none()
}

/// The check on GitHub Actions, when the one function that decides where runs go says so
/// (#697); `None` for the local path, which is every run until #698. The result is the same
/// `CheckOutcome`: `passed` is what the command's exit says. A remote run that is lost is run
/// again, not resumed. No live counts come from it.
/// The suite's `build` is a template until a caller expands it. A landing check carries either
/// its expanded build as `cmd` or a suite with no build (#817); a template is never passed on.
fn build_choice<'a>(suite: Option<&'a mason_testing::Suite>, cmd: &str) -> Option<&'a str> {
    suite
        .and_then(|s| s.build.as_deref())
        .filter(|b| !crate::remote::unfilled(b) && !cmd.starts_with(b))
}

/// The suite as a landing check's place: its placement rules, but no build step of its own.
pub fn without_build(suite: &mason_testing::Suite) -> mason_testing::Suite {
    let mut s = suite.clone();
    s.build = None;
    s
}

/// A local host for this run already exists: a restarted daemon is collecting a run that
/// started here, so its slots were taken (and counted from `holds.kv`) when it started.
fn dir_has_host(d: &Arc<Daemon>, id: &str) -> bool {
    host_dir_of(&d.cfg.hosts_dir(), id).join("host.kv").exists()
}

/// The run spec of a check placed on GitHub. It names the suite the check runs for, so that the
/// workflow sets up that suite's toolchains (Java and Gradle for `compose*`, Xcode for `swift*`):
/// without the name every check got Rust alone, and each compose check failed to compile on the
/// runner's default JDK. Only the name is taken: the command is the check's own, so the suite's
/// rerun and results file stay out of it.
fn check_run_spec(
    project: &str,
    id: &str,
    spec: &CheckSpec,
    runs_on: &str,
) -> crate::remote::RunSpec {
    let mut rs = crate::remote::spec_for(
        project, id, None, &spec.cmd, spec.limit, &spec.env, runs_on, &spec.tree,
    );
    rs.env = crate::testrun::named(rs.env, id);
    if let Some((_, suite)) = spec.place.as_ref() {
        rs.suite = suite.name.clone();
    }
    rs
}

fn remote_check(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
    id: &str,
    progress: Option<&CheckProgress>,
    grant: &crate::remote::Grant,
    pickup_left: Option<Duration>,
    node_failed: &mut Option<String>,
) -> Option<Shared> {
    use crate::remote as rm;
    let runs_on = runs_on_github(d, spec)?;
    let project = rm::project_of(d, &spec.cwd)?;
    let place = spec.place.as_ref().map(|(t, s)| (*t, &**s));
    // The suite's build is the first part of what runs there (it was not run here).
    // It goes in `RunSpec.build`, a separate process, not joined with `&&` (two `cd`s break).
    let build = build_choice(place.map(|(_, s)| s), &spec.cmd);
    let build = spec.build.as_deref().or(build);
    let mut site = rm::site_for_run(
        d,
        &project,
        &spec.cwd,
        place.and_then(|(t, _)| t).map(|t| t.0),
        &spec.holds,
        false,
    )?;
    site = site.for_suite(place.map(|(_, s)| s));
    // A check no runner picks up moves to a node with room (#3155), as a test step's run does.
    site.node_move = crate::nodes::queued_check_move(
        d,
        &project,
        place.and_then(|(t, _)| t).map(|t| t.0),
        place.map(|(_, s)| s),
    );
    if let Some(left) = pickup_left {
        site.pickup_timeout = site.pickup_timeout.min(left);
    }
    let mut rs = rm::with_site_env(
        rm::with_build(check_run_spec(&project, id, spec, &runs_on), build),
        &site,
    );
    // The passes the coordinator kept of this tree go with the job (#1252).
    let kept = with_kept_passes(spec, &mut rs);
    // The suite's own command (whole, or narrowed with a shard command of its own, #873) goes
    // out as one job per shard.
    let rs = match place.map(|(_, s)| s) {
        Some(ps) if ps.shards > 1 && spec.cmd == ps.command => match ps
            .dev_shard_command
            .as_deref()
            // A narrowed check's own shard command (filled in, #880); else the whole suite's.
            .filter(|c| !crate::remote::unfilled(c))
            .or(ps.shard_command.as_deref())
        {
            Some(sc) => {
                // Split as many ways as the lease was given runner units (a flexible request);
                // one unit runs the whole command on one runner.
                // A run that waits for a bigger grant (this machine cannot run it) is split
                // again as this one is.
                let (d2, p2, ps2, sc2) = (d.clone(), project.clone(), ps.clone(), sc.to_string());
                site.resplit = Some(std::sync::Arc::new(move |rs, n| {
                    rm::split_for_grant(
                        rs,
                        ps2.shards,
                        &sc2,
                        Some(n),
                        crate::suites::lists_partial(&ps2),
                        |n| crate::suites::shard_lists(&d2, &p2, &ps2, n),
                    )
                }));
                rm::split_for_grant(
                    rs,
                    ps.shards,
                    sc,
                    grant.granted_runners(),
                    crate::suites::lists_partial(ps),
                    |n| crate::suites::shard_lists(d, &project, ps, n),
                )
            }
            None => rs,
        },
        _ => rs,
    };
    // The units it holds, on record until it ends, for a daemon that restarts (#700).
    let _hold = rm::HoldGuard::new(
        &d.cfg.hosts_dir(),
        &rs,
        id,
        id,
        rs.shards.max(1),
        &spec.log_dir,
        if spec.global || place.is_some_and(|(t, _)| t.is_none()) {
            "batch"
        } else {
            "check"
        },
        place.and_then(|(t, _)| t).map_or(0, |t| t.0),
    );
    grant.note_hold(&rm::holds_dir(&d.cfg.hosts_dir()), &rs.id);
    // A call replayed after a restart finds its run out at GitHub with a grant that holds
    // nothing: the broker counts the run's units before it is followed (#1957).
    if !grant.holds_for(&rm::units_for(&rs.runs_on, rs.shards.max(1))) {
        let rec = rm::record_path(&spec.log_dir, &rs.id);
        rm::adopt_out_run(d, &rec, &rm::out_label(&rec), "a replayed call");
    }
    let note: Mutex<Option<String>> = Mutex::new(None);
    let stop = || {
        let asked = cancel_requests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned();
        let n = match asked {
            Some(n) => n,
            None => spec.stop.as_ref().and_then(|f| f())?,
        };
        *note.lock().unwrap_or_else(|e| e.into_inner()) = Some(n);
        Some(rm::StopWhy::Skipped)
    };
    // A run that gave no result is tried again here, not handed back to the agent (#873); the
    // retry is shown in the check's progress.
    let said = |t: &str| {
        if let Some(p) = progress {
            d.check_edit(p.run, p.check, |c, _| c.current = t.to_string());
        }
    };
    // While the run is out the check's count is shards done of shards, then the tests of each
    // shard whose job has finished (#2207). Display only: the verdict is the finished output.
    if let Some(p) = progress {
        let prev = site.on_poll.take();
        let tracker = crate::shard_count::Tracker::new(p.suite.as_ref());
        let (gh, dd, p) = (site.gh.clone(), d.clone(), p.clone());
        site.on_poll = Some(std::sync::Arc::new(move |id, suite, jobs, every_ms| {
            if let Some(f) = &prev {
                f(id, suite, jobs, every_ms);
            }
            let counts = tracker.poll(jobs, crate::shard_count::quota_allows(), |job| {
                gh.job_log_text(job, crate::shard_count::LOG_MAX)
            });
            crate::shard_count::apply(&dd, p.run, &p.name, &counts);
        }));
    }
    Some(
        match rm::run_retrying_check(
            &site,
            &rs,
            &spec.log_dir,
            &stop,
            &said,
            grant,
            stays_off_this_mac(d, spec),
        ) {
            Ok((None, _)) => {
                // A queued run that moved to a node (#2523) runs there on the unit the move
                // took (#3739).
                let unit = site.node_move.as_ref().and_then(rm::NodeMove::take)?;
                drop(_hold);
                let held = rm::Grant::of(unit.lease);
                return node_check(d, spec, id, progress, Some(unit.nid), &held, node_failed);
            }
            Ok((Some(rm::Outcome::Stopped(_)), _)) => Ok(CheckOutcome {
                passed: false,
                timed_out: false,
                output: String::new(),
                full: String::new(),
                id: id.to_string(),
                stopped: note.lock().unwrap_or_else(|e| e.into_inner()).clone(),
                phase: None,
                reused: None,
            }),
            Ok((Some(rm::Outcome::Done(f)), notes)) => {
                if let Some((_, ps)) = &spec.place {
                    crate::placetimes::record_github(
                        d,
                        &project,
                        crate::nodes::refusal_key(&ps.name, &ps.command),
                        crate::placetimes::is_whole(&ps.command, &spec.cmd, !kept.is_empty()),
                        f.ran_ms,
                        f.timed_out,
                        &f.ran_on,
                        rs.limit.as_millis() as u64,
                    );
                }
                let retried: String = notes.iter().map(|n| format!("({n})\n")).collect();
                let full = crate::node_split::keep_passes(&spec.env, &kept, &f.output);
                let said = crate::node_split::out_of_time_note(
                    &full,
                    f.ran_ms.map_or(0, |ms| ms / 1000),
                    rs.runners(),
                    rs.shards_wanted.max(rs.runners()),
                    !kept.is_empty(),
                )
                .map(|n| format!("({n})\n"))
                .unwrap_or_default();
                Ok(CheckOutcome {
                    passed: f.code == 0 && f.signal == 0 && !f.timed_out,
                    timed_out: f.timed_out,
                    output: format!(
                        "{retried}({})\n{said}{}",
                        f.ran_on,
                        crate::jobs::tail(&full, 40)
                    ),
                    full,
                    id: id.to_string(),
                    stopped: None,
                    phase: f.phase.clone(),
                    reused: None,
                })
            }
            Err(e) => Err(match rm::environmental(&e) {
                // Two runs gave no result: not a failure of the code (#873). Landing waits out
                // such an outage by this prefix (#772).
                Some(why) => format!("{OUTAGE_PREFIX}{why}"),
                None => e,
            }),
        },
    )
}

/// The result of a GitHub run that was collected before a restart.
fn collected_outcome(spec: &CheckSpec, id: &str, f: crate::remote::Finished) -> CheckOutcome {
    let suite = spec.place.as_ref().map_or("", |(_, s)| s.name.as_str());
    let kept = crate::node_split::kept_env(&spec.env, suite, &spec.tree);
    let full = crate::node_split::keep_passes(&spec.env, &kept, &f.output);
    CheckOutcome {
        passed: f.code == 0 && f.signal == 0 && !f.timed_out,
        timed_out: f.timed_out,
        output: format!("({})\n{}", f.ran_on, crate::jobs::tail(&full, 40)),
        full,
        id: id.to_string(),
        stopped: None,
        phase: f.phase,
        reused: None,
    }
}

/// What takes a check's output as it arrives.
type Feed = Box<dyn FnMut(&[u8])>;

/// The check on a node, when placement says so (the multi-machine plan, §3.9). `None`: it does
/// not go to a node, or no node had room, and the caller takes the next place: here, with the
/// slots a local run holds.
fn node_check(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
    id: &str,
    progress: Option<&CheckProgress>,
    spill: Option<String>,
    grant: &crate::remote::Grant,
    node_failed: &mut Option<String>,
) -> Option<Shared> {
    use crate::remote as rm;
    let nid = match spill {
        Some(n) => n,
        // A job already sent (or finished) for this id is attached to whatever room the node
        // reports now: a fresh placement could name no node while the job's own slot is taken
        // (#1244).
        None => match crate::node_exec::recorded_node(d, &spec.log_dir, id) {
            Some(n) => n,
            None => node_for(d, spec)?.0,
        },
    };
    let project = rm::project_of(d, &spec.cwd)?;
    let base_ref = rm::base_ref_of(d, &project)?;
    let place = spec.place.as_ref().map(|(t, s)| (*t, &**s));
    // The suite's build is the first part of what runs there, as a separate process.
    let build = build_choice(place.map(|(_, s)| s), &spec.cmd);
    let build = spec.build.as_deref().or(build);
    let mut rs = rm::with_build(check_run_spec(&project, id, spec, "node"), build);
    // A landing batch's checks ask the node for the slot that built the batch (#3169).
    if spec.global {
        if let Some(b) = crate::batch_home::batch_of(&spec.id_prefix) {
            rs.env
                .push(("MASON_SLOT_KEY".into(), crate::batch_home::slot_key(b)));
        }
    }
    // The passes the coordinator kept of this tree go with the job (#1252).
    let kept = with_kept_passes(spec, &mut rs);
    // A suite with shards is one job per shard on the node, as it is one runner per shard on
    // GitHub (#1252).
    let note: Mutex<Option<String>> = Mutex::new(None);
    let stop = || {
        let asked = cancel_requests()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned();
        let n = match asked {
            Some(n) => n,
            None => spec.stop.as_ref().and_then(|f| f())?,
        };
        *note.lock().unwrap_or_else(|e| e.into_inner()) = Some(n);
        Some(rm::StopWhy::Skipped)
    };
    let mut feed: Feed = match progress {
        Some(p) => Box::new(p.feeder(d)),
        None => Box::new(|_| {}),
    };
    // The check was queued for GitHub (or its units were taken before placement changed): on a
    // node it uses no runner, so its `gha` units go back now and not when the node is done. If
    // the node gives it back, the run through GitHub asks for them again.
    if grant.give_runners() {
        tracing::info!(check = %id, node = %nid, "the check runs on a node: its GitHub runner units go back");
    }
    let (outcome, ways) = execute_on_node(
        d,
        spec,
        &project,
        &rs,
        &nid,
        &base_ref,
        &stop,
        &mut |_, b| feed(b),
        Some(grant),
    );
    Some(match outcome {
        Err(rm::Fail::Environmental(why)) => {
            // Jobs of it still out are cancelled: the check is run somewhere else.
            crate::node_exec::drop_jobs(d, &spec.log_dir, id);
            if grant.give_node() {
                tracing::info!(check = %id, node = %nid, "the node did not take the check: its unit goes back");
            }
            if crate::place::coordinator_only(d) {
                tracing::warn!(check = %id, "{why}; waiting for a node or GitHub: {}", crate::place::COORDINATES);
            } else {
                tracing::warn!(check = %id, "{why}; running it here instead");
            }
            // The result of wherever it runs next says why it left the node (#1197).
            if crate::node_exec::is_base_failure(&why) {
                *node_failed = Some(why);
            }
            return None;
        }
        // A node without the job's base (#1197) is said as an outage: no verdict.
        Err(rm::Fail::Error(e)) => Err(match rm::environmental(&e) {
            Some(why) => format!("{OUTAGE_PREFIX}{why}"),
            None => e,
        }),
        // A wait for a node ends with the daemon: that is no verdict on the check.
        Ok(rm::Outcome::Stopped(rm::StopWhy::Gone)) if d.is_shutting_down() => {
            Err("the daemon is stopping; run the check again".into())
        }
        Ok(rm::Outcome::Stopped(_)) => Ok(CheckOutcome {
            passed: false,
            timed_out: false,
            output: String::new(),
            full: String::new(),
            id: id.to_string(),
            stopped: note.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            phase: None,
            reused: None,
        }),
        // Cut off a second time with no test named: no result, never a failure (#2028).
        Ok(rm::Outcome::Done(f)) if crate::node_exec::is_no_result(f.timed_out, &f.output) => {
            Err(format!(
                "{OUTAGE_PREFIX}{}",
                crate::node_exec::no_result_answer(rs.limit.as_secs())
            ))
        }
        Ok(rm::Outcome::Done(f)) => {
            let full = crate::node_split::keep_passes(&spec.env, &kept, &f.output);
            let said = crate::node_split::out_of_time_note(
                &full,
                f.ran_ms.map_or(0, |ms| ms / 1000),
                ways,
                ways,
                !kept.is_empty(),
            )
            .map(|n| format!("({n})\n"))
            .unwrap_or_default();
            Ok(CheckOutcome {
                passed: f.code == 0 && f.signal == 0 && !f.timed_out,
                timed_out: f.timed_out,
                output: format!("({})\n{said}{}", f.ran_on, crate::jobs::tail(&full, 40)),
                full,
                id: id.to_string(),
                stopped: None,
                phase: f.phase.clone(),
                reused: None,
            })
        }
    })
}

/// The units of node resource `res` held for shards beyond the check's own first one.
fn extra_held(extra: &std::cell::RefCell<Vec<crate::sched::Lease>>, res: &str) -> usize {
    extra
        .borrow()
        .iter()
        .map(|l| l.count_of(res) as usize)
        .sum()
}

/// A run on node `nid`, split into one job per shard when it is the suite's own sharded command
/// (the shards the node has no room for go to GitHub, #2031), else one job. Also how many jobs it
/// was split into (1 when not split). A check (`node_check`) and a task's test step
/// (`suites::run_on_node`) both run through it, so both split alike (#2429).
#[allow(clippy::too_many_arguments)]
pub(crate) fn execute_on_node(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
    project: &str,
    rs: &crate::remote::RunSpec,
    nid: &str,
    base_ref: &str,
    stop: &(dyn Fn() -> Option<crate::remote::StopWhy> + Sync),
    live: &mut dyn FnMut(u64, &[u8]),
    grant: Option<&crate::remote::Grant>,
) -> (Result<crate::remote::Outcome, crate::remote::Fail>, u32) {
    use crate::remote as rm;
    let id = rs.id.as_str();
    // Before the split: its shards must reach neither a node nor GitHub (#3737).
    if let Err(e) = crate::node_exec::allowed_on_a_node(d, Some(nid), rs) {
        return (Err(e), 1);
    }
    let split = node_split_plan(d, spec, project, rs, nid);
    // The check holds one unit of the node, and every shard it runs there is a job of the node:
    // it holds a unit for each shard that runs at once, as many as the broker has free (the
    // others wait their turn on the node).
    let res = crate::nodes::resource(nid);
    let owner = spec
        .place
        .as_ref()
        .and_then(|(t, _)| *t)
        .or_else(|| check_owner(&rs.id).map(|(t, _)| mason_core::TaskId(t)));
    // A run that reaches a node after its grant gave a unit back (a node refused it, GitHub gave
    // it back) takes a new one (#3887).
    if let Some(g) = grant.filter(|g| !g.holds_node_unit(&res)) {
        if let Some(l) = crate::remote::take_node_units_up_to(
            d,
            project,
            owner,
            &res,
            1,
            &format!("{} (on the node)", spec.label),
        ) {
            g.add_node_unit(l);
        }
    }
    // The grant holds this node's unit, itself or through the step's lease (`Grant::units`
    // lists runner units only).
    let holds_node = grant.is_some_and(|g| g.holds_node_unit(&res));
    let extra: std::cell::RefCell<Vec<crate::sched::Lease>> = Default::default();
    let split = match (split, holds_node) {
        (Some((jobs, width, sc)), true) => {
            if let Some(l) = crate::remote::take_node_units_up_to(
                d,
                project,
                owner,
                &res,
                width.saturating_sub(1) as u32,
                &format!("{} (its shards on the node)", spec.label),
            ) {
                extra.borrow_mut().push(l);
            }
            Some((
                jobs,
                crate::node_split::units_width(width, 1 + extra_held(&extra, &res)),
                sc,
            ))
        }
        (split, _) => split,
    };
    let ways = split.as_ref().map_or(1, |(jobs, _, _)| jobs.len() as u32);
    // One limit for the whole split check (#2031), counted from here. A suite that builds once
    // has the build's own allowance beside it (decision 2925).
    let builds_once = split
        .as_ref()
        .is_some_and(|(_, _, sc)| crate::node_split::builds_once(sc));
    let budget = if builds_once {
        crate::node_split::Budget::with_build(
            spec.limit,
            crate::node_split::build_allowance(recorded_build(d, project, &rs.suite, nid)),
        )
    } else {
        crate::node_split::Budget::new(spec.limit)
    };
    let github = split
        .as_ref()
        .and_then(|_| github_for_split(d, spec, project));
    let outcome = match (&split, github) {
        (Some((jobs, width, sc)), Some(runs_on)) => {
            // Only as many shards go to GitHub as it has runner units free now (#2596): a shard
            // sent there to wait would sit behind other work while the node has room.
            let plan =
                crate::node_split::plan(jobs.len() as u32, *width, Some(gha_free(d, &runs_on)));
            tracing::info!(check = %id, node = %nid, node_shards = ?plan.node, github_shards = ?plan.github, "a split check: the shards the node has no room for go to GitHub");
            let feed = std::cell::RefCell::new(live);
            let rounds = std::sync::atomic::AtomicU32::new(0);
            // The check's node unit lasts as long as its node shards run (#2596).
            let one = std::collections::BTreeMap::from([(res.clone(), 1u32)]);
            let release = || {
                // The units the shards held go back with the check's own.
                extra.borrow_mut().clear();
                if let (true, Some(g)) = (holds_node, grant) {
                    g.give_node();
                }
            };
            let regain = |give_up: &dyn Fn() -> bool| match (holds_node, grant) {
                (true, Some(g)) => g.take_node(one.clone(), give_up),
                _ => true,
            };
            let room = || {
                let (max, running) = node_jobs(d, spec, project, rs, nid);
                let free = max.saturating_sub(running) as usize;
                // Shards that run at once are bounded by the units the check holds.
                match holds_node {
                    true => free.min(1 + extra_held(&extra, &res)),
                    false => free,
                }
            };
            let say = |t: &str| {
                let mut f = feed.borrow_mut();
                f(0, t.as_bytes())
            };
            let seat = crate::node_split::NodeSeat {
                release: &release,
                regain: &regain,
                room: &room,
                width: *width,
                pause: crate::node_exec::poll_interval(),
                say: &say,
            };
            crate::node_split::run_planned(
                &plan,
                &format!("node {nid}"),
                &|shards: &[u32]| {
                    let mine: Vec<rm::RunSpec> = shards
                        .iter()
                        .map(|n| jobs[*n as usize - 1].clone())
                        .collect();
                    crate::node_split::run_node_share(
                        &mine,
                        *width,
                        jobs.len() as u32,
                        sc,
                        &budget,
                        &|js: &[rm::RunSpec], w: usize| {
                            crate::node_split::execute_split(
                                d,
                                nid,
                                js,
                                w,
                                &spec.cwd,
                                base_ref,
                                &spec.log_dir,
                                &budget,
                                true,
                                stop,
                                &mut |n, b| {
                                    budget.note_output(b);
                                    let mut f = feed.borrow_mut();
                                    f(n, b)
                                },
                            )
                        },
                    )
                },
                &|open: &crate::node_split::Open, halted: &(dyn Fn() -> bool + Sync)| {
                    let round = rounds.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    github_shards(d, spec, id, &runs_on, open, &budget, halted, round)
                },
                Some(&seat),
            )
        }
        (Some((jobs, width, sc)), None) => {
            let feed = std::cell::RefCell::new(live);
            crate::node_split::run_node_alone(
                &format!("node {nid}"),
                jobs,
                *width,
                jobs.len() as u32,
                sc,
                &budget,
                &|js: &[rm::RunSpec], w: usize| {
                    crate::node_split::execute_split(
                        d,
                        nid,
                        js,
                        w,
                        &spec.cwd,
                        base_ref,
                        &spec.log_dir,
                        &budget,
                        false,
                        stop,
                        &mut |n, b| {
                            budget.note_output(b);
                            let mut f = feed.borrow_mut();
                            f(n, b)
                        },
                    )
                },
            )
            .map(|r| r.outcome)
        }
        (None, _) => crate::node_exec::execute(
            d,
            Some(nid),
            rs,
            &spec.cwd,
            base_ref,
            &spec.log_dir,
            stop,
            live,
        ),
    };
    // The node refused the run or gave it back: its unit goes back before the run waits for
    // anything else (#3887). Not while a job of it may still be out there; a caller that drops
    // the jobs gives the unit back after.
    if matches!(outcome, Err(rm::Fail::Environmental(_)))
        && crate::node_exec::in_flight_node(d, &spec.log_dir, id).is_none()
    {
        if let Some(g) = grant {
            g.give_node();
        }
    }
    // How long the build took here, for the allowance of the next run.
    if let Some(took) = budget.build_elapsed().filter(|_| builds_once) {
        record_build(d, project, &rs.suite, nid, took);
    }
    (outcome, ways)
}

/// The runner label when a check split between a node and GitHub may send shards to GitHub
/// (#2031): the project has a `[remote_runs]` and the suite may run there. `None`: the node takes
/// every shard, as it did before.
fn github_for_split(d: &Arc<Daemon>, spec: &CheckSpec, project: &str) -> Option<String> {
    let (_, ps) = spec.place.as_ref()?;
    if !ps.github {
        return None;
    }
    let r = crate::remote::remote_cfg(d, project)?;
    Some(ps.runs_on.clone().unwrap_or(r.runs_on))
}

/// Shards `shards` (1-based) of a check split `ps.shards` ways, on GitHub, run as the check's own
/// shards of the same split a node would make (#2031). Waits for its runner units in the
/// broker's line as any GitHub check does (the time it waited is added to the check's `budget`),
/// and runs with what is left of the check's limit. `halted` ends the wait and the run.
#[allow(clippy::too_many_arguments)]
fn github_shards(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
    id: &str,
    runs_on: &str,
    open: &crate::node_split::Open,
    budget: &crate::node_split::Budget,
    halted: &(dyn Fn() -> bool + Sync),
    round: u32,
) -> Result<crate::remote::Outcome, crate::remote::Fail> {
    use crate::remote as rm;
    let env = |why: &str| rm::Fail::Environmental(why.to_string());
    let project = rm::project_of(d, &spec.cwd).ok_or_else(|| env("no project for the check"))?;
    let (task, ps) = spec
        .place
        .as_ref()
        .ok_or_else(|| env("the check has no suite to split"))?;
    let sc = ps
        .dev_shard_command
        .as_deref()
        .filter(|c| !crate::remote::unfilled(c))
        .or(ps.shard_command.as_deref())
        .ok_or_else(|| env("the suite has no shard command"))?;
    let stopped = || {
        halted()
            || cancel_requests()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(id)
            || spec.stop.as_ref().is_some_and(|f| f().is_some())
    };
    // The runner units, at the check's place in the GitHub line. Until they are granted the node
    // may take the shards back (#2596); when every one is taken the request is withdrawn.
    let units = rm::units_for(runs_on, open.len() as u32);
    let shards_waiting = open.len();
    let owner = check_owner(id).map(|(t, _)| mason_core::TaskId(t));
    let label = format!("{} ({shards_waiting} shards on GitHub)", spec.label);
    let waited = std::time::Instant::now();
    let lease = rm::fallback_lease_under(
        d,
        &project,
        owner,
        &units,
        &label,
        &rm::Grant::attached(),
        &|| stopped() || open.is_empty(),
    );
    budget.add_wait(waited.elapsed());
    if open.is_empty() && !stopped() {
        // The node took every shard back: nothing is left for GitHub.
        return Ok(rm::Outcome::Done(crate::node_split::nothing_ran()));
    }
    let lease = lease.map_err(|e| {
        if stopped() {
            env("stopped while waiting for GitHub runner units")
        } else {
            env(&e)
        }
    })?;
    if stopped() {
        return Ok(rm::Outcome::Stopped(rm::StopWhy::Skipped));
    }
    let grant = lease
        .map(rm::Grant::of)
        .unwrap_or_else(|| rm::Grant::unplumbed("node-split-shards"));
    // Runner granted: what is still open is GitHub's now, and the node can take none of it.
    let shards = open.claim();
    if shards.is_empty() {
        return Ok(rm::Outcome::Done(crate::node_split::nothing_ran()));
    }
    if shards.len() < shards_waiting {
        // The node took some back while the request waited: give the extra units back.
        let held = rm::units_for(runs_on, shards.len() as u32);
        let extra: std::collections::BTreeMap<String, u32> = grant
            .units()
            .into_iter()
            .filter_map(|(k, n)| {
                let keep = held.get(&k).copied().unwrap_or(0);
                (n > keep).then_some((k, n - keep))
            })
            .collect();
        grant.give(&extra);
    }
    let shards = &shards[..];
    let place = Some((*task, &**ps));
    let build = build_choice(place.map(|(_, s)| s), &spec.cmd);
    let build = spec.build.as_deref().or(build);
    let site = rm::site_for_run(
        d,
        &project,
        &spec.cwd,
        task.map(|t| t.0),
        &spec.holds,
        false,
    )
    .ok_or_else(|| env("no GitHub site for the project"))?;
    let site = site.for_suite(Some(ps));
    // No node move for these: they are the shards the node had no room for, and the split
    // itself takes them back when it has (#2031).
    let rs_id = format!("{id}-g{round}");
    let mut rs = rm::with_site_env(
        rm::with_build(check_run_spec(&project, &rs_id, spec, runs_on), build),
        &site,
    );
    with_kept_passes(spec, &mut rs);
    rs.shards = ps.shards;
    rs.shards_wanted = ps.shards;
    rs.shard_command = Some(sc.to_string());
    rs.shard_lists = crate::suites::shard_lists(d, &project, ps, ps.shards);
    rs.partial_lists = crate::suites::lists_partial(ps);
    rs.only = shards.to_vec();
    rs.limit = budget.remaining();
    let _hold = rm::HoldGuard::new(
        &d.cfg.hosts_dir(),
        &rs,
        &rs_id,
        &rs_id,
        shards.len() as u32,
        &spec.log_dir,
        if spec.global || task.is_none() {
            "batch"
        } else {
            "check"
        },
        task.map_or(0, |t| t.0),
    );
    grant.note_hold(&rm::holds_dir(&d.cfg.hosts_dir()), &rs.id);
    let stop = || stopped().then_some(rm::StopWhy::Skipped);
    match rm::run_retrying(&site, &rs, &spec.log_dir, &stop, &|_| {}, &grant) {
        Ok((Some(o), _)) => Ok(o),
        Ok((None, _)) => Err(env("GitHub could not take the shards")),
        Err(e) => Err(match rm::environmental(&e) {
            Some(why) => env(why),
            None => rm::Fail::Error(e),
        }),
    }
}

/// Put the passes kept of this check's tree into `rs`'s environment, when it is an agent's
/// `exit-scripts` check (#1252). Returns what was added (empty: nothing is kept for this run).
fn with_kept_passes(spec: &CheckSpec, rs: &mut crate::remote::RunSpec) -> Vec<(String, String)> {
    let kept = crate::node_split::kept_env(&spec.env, &rs.suite, &spec.tree);
    rs.env.retain(|(k, _)| !kept.iter().any(|(n, _)| n == k));
    rs.env.extend(kept.iter().cloned());
    kept
}

/// The job slots node `nid` has and how many it runs now, as it last reported them.
fn node_jobs(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
    project: &str,
    rs: &crate::remote::RunSpec,
    nid: &str,
) -> (u64, u64) {
    let Some((_, ps)) = spec.place.as_ref() else {
        return (1, 0);
    };
    let cfg = d.nodes.cfg(&d.cfg.config_dir);
    d.nodes
        .usable(&cfg, project, &rs.suite, &rs.command, &ps.needs)
        .iter()
        .find(|r| r.0.nid == nid)
        .map_or((1, 0), |r| {
            (
                r.3["jobs"]["max"].as_u64().unwrap_or(1),
                r.3["jobs"]["running"].as_u64().unwrap_or(0),
            )
        })
}

/// How many runner units GitHub has free for a check on `runs_on` right now (#2596): what the
/// pool's limit leaves after what is in use, and none while other requests already wait for
/// them (those are promised).
fn gha_free(d: &Arc<Daemon>, runs_on: &str) -> u32 {
    if d.broker.waiting_for(mason_scheduler::GHA) > 0 {
        return 0;
    }
    crate::remote::units_for(runs_on, 1)
        .keys()
        .filter_map(|k| Some(d.broker.limit(k)?.saturating_sub(d.broker.used(k))))
        .min()
        .unwrap_or(u32::MAX)
}

/// Where the last build time of a node's share of a suite is kept (decision 2925).
fn build_time_file(d: &Arc<Daemon>, project: &str, suite: &str, nid: &str) -> std::path::PathBuf {
    d.cfg
        .data_dir
        .join("node-build-s")
        .join(format!("{project}-{suite}-{nid}.txt"))
}

fn recorded_build(d: &Arc<Daemon>, project: &str, suite: &str, nid: &str) -> Option<Duration> {
    let t = std::fs::read_to_string(build_time_file(d, project, suite, nid)).ok()?;
    Some(Duration::from_secs(t.trim().parse().ok()?))
}

fn record_build(d: &Arc<Daemon>, project: &str, suite: &str, nid: &str, took: Duration) {
    let f = build_time_file(d, project, suite, nid);
    if let Some(dir) = f.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(f, format!("{}\n", took.as_secs()));
}

/// The jobs a suite with shards is split into on node `nid`, and how many run at once: `None`
/// when the check is not the suite's own sharded command.
fn node_split_plan(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
    project: &str,
    rs: &crate::remote::RunSpec,
    nid: &str,
) -> Option<(Vec<crate::remote::RunSpec>, usize, String)> {
    let (_, ps) = spec.place.as_ref()?;
    if ps.shards <= 1 || spec.cmd != ps.command {
        return None;
    }
    let sc = ps
        .dev_shard_command
        .as_deref()
        .filter(|c| !crate::remote::unfilled(c))
        .or(ps.shard_command.as_deref())?;
    let (max, running) = node_jobs(d, spec, project, rs, nid);
    let jobs = crate::node_split::split(
        rs,
        ps.shards,
        sc,
        crate::suites::shard_lists(d, project, ps, ps.shards),
        crate::suites::lists_partial(ps),
    );
    Some((
        jobs,
        crate::node_split::width(ps.shards, max, running),
        sc.to_string(),
    ))
}

/// What an error from [`run`] starts with when GitHub, not the code, kept the check from running.
pub const OUTAGE_PREFIX: &str = "no result (infrastructure): ";

/// Whether an error from [`run`] is that outage (#772).
pub fn is_outage(e: &str) -> bool {
    e.starts_with(OUTAGE_PREFIX)
}

/// A check's result, naming first the node failure that moved it elsewhere, if one did.
fn with_node_failure(r: Shared, failed: Option<String>) -> Shared {
    let Some(why) = failed else { return r };
    match r {
        Ok(mut o) => {
            o.output = format!("({why})\n{}", o.output);
            Ok(o)
        }
        // After the error: an outage is told by how its text starts.
        Err(e) => Err(format!("{e}\n({why})")),
    }
}

/// May `spec` never run on this Mac when nothing off it takes it? True for a project with a
/// `[remote_runs]` whose mode for this check is `remote` (the task's own, else the project's,
/// else the global one) and whose fallback is not `local`. A project without `[remote_runs]`
/// keeps the way back here that a node gives it.
fn stays_off_this_mac(d: &Arc<Daemon>, spec: &CheckSpec) -> bool {
    if crate::place::coordinator_only(d) {
        return true;
    }
    let Some(project) = crate::remote::project_of(d, &spec.cwd) else {
        return false;
    };
    let task = spec.place.as_ref().and_then(|(t, _)| t.map(|t| t.0));
    let github = spec.place.as_ref().is_none_or(|(_, s)| s.github);
    stays_off_for(d, &project, task, github)
}

/// The rule of [`stays_off_this_mac`] for a run of `project`: `task` is the task that owns it
/// (`None` for a landing batch or a debt, which follow the project's mode).
/// A suite with `github = false` (`github` false) never waits for GitHub: it falls back here
/// (#1993).
pub(crate) fn stays_off_for(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<u64>,
    github: bool,
) -> bool {
    use crate::place::Mode;
    // `[nodes] coordinator_only`: nothing runs here, for any project, mode, pin or fallback.
    if crate::place::coordinator_only(d) {
        return true;
    }
    if !github {
        return false;
    }
    let Some(cfg) = crate::remote::remote_cfg(d, project) else {
        return false;
    };
    !cfg.fallback_local
        && crate::place::task_choice(d, task)
            .unwrap_or_else(|| crate::place::project_effective(d, project).0)
            == Mode::Remote
}

/// A placement wait reports the coordinator's runner pool and the nodes' own job counts.
pub(crate) fn placement_wait_line(d: &Arc<Daemon>, spec: &CheckSpec) -> String {
    let mut pools = Vec::new();
    if let Some(project) = crate::remote::project_of(d, &spec.cwd) {
        let (name, needs) = spec.place.as_ref().map_or(("", &[][..]), |(_, s)| {
            (s.name.as_str(), s.needs.as_slice())
        });
        let cfg = d.nodes.cfg(&d.cfg.config_dir);
        if cfg.enabled && cfg.allows(&project) {
            for (node, _, _, status) in d.nodes.usable(&cfg, &project, name, &spec.cmd, needs) {
                let jobs = &status["jobs"];
                if let (Some(running), Some(max)) = (jobs["running"].as_u64(), jobs["max"].as_u64())
                {
                    let leased = d.broker.used(&crate::nodes::resource(&node.nid));
                    pools.push(format!(
                        "{} {}/{max}",
                        node.name,
                        running.max(u64::from(leased))
                    ));
                }
            }
        }
    }
    let gha = mason_scheduler::GHA;
    if let Some(max) = d.broker.limit(gha) {
        pools.push(format!("GitHub {}/{max}", d.broker.used(gha)));
    }
    let label = if spec.label.is_empty() {
        "check"
    } else {
        &spec.label
    };
    let line = format!("{label}: waiting for a node slot or GitHub runner");
    if pools.is_empty() {
        line
    } else {
        format!("{line} ({})", pools.join(", "))
    }
}

fn placement_interrupted(d: &Daemon, spec: &CheckSpec, id: &str) -> Option<Shared> {
    if d.is_shutting_down() {
        return Some(Err("the daemon is stopping; run the check again".into()));
    }
    let requested = cancel_requests()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .cloned();
    let note = requested.or_else(|| spec.stop.as_ref().and_then(|f| f()))?;
    Some(Ok(CheckOutcome {
        passed: false,
        timed_out: false,
        output: String::new(),
        full: String::new(),
        id: id.to_string(),
        stopped: Some(note),
        phase: None,
        reused: None,
    }))
}

/// Poll the two places with backoff. Each nap is interruptible at the regular node poll, even
/// during the longest backoff. The remaining pickup budget also bounds the runner's next wait.
fn poll_pickup<T>(
    step: Duration,
    remaining: impl Fn() -> Duration,
    mut node: impl FnMut() -> Option<T>,
    mut github: impl FnMut(Duration) -> Option<T>,
    mut interrupt: impl FnMut() -> Option<T>,
    mut waiting: impl FnMut(),
    mut sleep: impl FnMut(Duration),
) -> Option<T> {
    let mut failed = 0u32;
    let mut rest = Duration::ZERO;
    loop {
        if let Some(result) = interrupt() {
            return Some(result);
        }
        let left = remaining();
        if left.is_zero() {
            return None;
        }
        if rest.is_zero() {
            if let Some(result) = node().or_else(|| github(remaining())) {
                return Some(result);
            }
            waiting();
            rest = crate::remote::env_backoff(step, failed);
            failed = failed.saturating_add(1);
        }
        let nap = step.min(rest).min(remaining());
        sleep(nap);
        rest -= nap;
    }
}

fn wait_after_pickup(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
    id: &str,
    progress: Option<&CheckProgress>,
    grant: &crate::remote::Grant,
    waiting: &dyn Fn(&str),
) -> Shared {
    use crate::remote as rm;
    let _waiting = check_owner(id).map(|(t, _)| d.check_trace.wait(t, "a GitHub runner"));
    let project = rm::project_of(d, &spec.cwd).unwrap_or_default();
    let pickup = rm::remote_cfg(d, &project)
        .map_or(spec.limit, |cfg| Duration::from_secs(cfg.pickup_timeout_s));
    let deadline = Instant::now() + spec.limit.min(pickup);
    let suite = spec.place.as_ref().map(|(_, s)| &**s);
    let node = || {
        let nid = crate::nodes::best_room(d, &project, suite)?.nid;
        let mut base_failure = None;
        let result = node_check(d, spec, id, progress, Some(nid), grant, &mut base_failure);
        result.or_else(|| base_failure.map(|why| Err(format!("{OUTAGE_PREFIX}{why}"))))
    };
    let github = |left: Duration| {
        let runs_on = runs_on_github(d, spec)?;
        if left.is_zero() || gha_free(d, &runs_on) == 0 {
            return None;
        }
        // A retired run whose cancellation is pending still owns this record. Let the reaper
        // settle it before dispatching the same check again.
        if rm::cancellation_pending(&spec.log_dir, id) {
            return None;
        }
        let stop = || Instant::now() >= deadline || placement_interrupted(d, spec, id).is_some();
        let units = rm::units_for(&runs_on, 1);
        let own = if grant.giver().is_some() {
            if !grant.ask_again(units, &|| stop().then_some(rm::StopWhy::Gone)) {
                return None;
            }
            None
        } else {
            let task = spec
                .place
                .as_ref()
                .and_then(|(task, _)| *task)
                .or_else(|| check_owner(id).map(|(t, _)| mason_core::TaskId(t)));
            Some(rm::Grant::of(
                rm::fallback_lease_flexible(d, &project, task, &units, &spec.label, grant, &stop)
                    .ok()
                    .flatten()?,
            ))
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        let mut base_failure = None;
        let result = remote_check(
            d,
            spec,
            id,
            progress,
            own.as_ref().unwrap_or(grant),
            Some(left),
            &mut base_failure,
        );
        result.or_else(|| base_failure.map(|why| Err(format!("{OUTAGE_PREFIX}{why}"))))
    };
    let report = || {
        let message = placement_wait_line(d, spec);
        waiting(&message);
        if let Some(p) = progress {
            d.check_edit(p.run, p.check, |c, _| c.current = message.clone());
        }
    };
    report();
    poll_pickup(
        crate::node_exec::poll_interval(),
        || deadline.saturating_duration_since(Instant::now()),
        node,
        github,
        || placement_interrupted(d, spec, id),
        report,
        std::thread::sleep,
    )
    .unwrap_or_else(|| {
        Err(rm::env_err(
            "pickup deadline expired while waiting for a node slot or GitHub runner",
        ))
    })
}

fn collect(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
    id: &str,
    progress: Option<&CheckProgress>,
    grant: &crate::remote::Grant,
    waiting: &dyn Fn(&str),
) -> Shared {
    let mut node_failed = None;
    let r = collect_placed(d, spec, id, progress, grant, &mut node_failed, waiting);
    with_node_failure(r, node_failed)
}

/// How long a check that no node and no GitHub runner can take is waited for before it is an
/// outage (#2792).
const NO_RUNNER_WAIT: Duration = Duration::from_secs(2 * 60 * 60);

pub(crate) fn no_runner_wait_over(waited: Duration) -> bool {
    waited >= NO_RUNNER_WAIT
}

fn collect_placed(
    d: &Arc<Daemon>,
    spec: &CheckSpec,
    id: &str,
    progress: Option<&CheckProgress>,
    grant: &crate::remote::Grant,
    node_failed: &mut Option<String>,
    waiting: &dyn Fn(&str),
) -> Shared {
    // A GitHub run of this tree that was collected and never answered is the answer: nothing is
    // placed, pushed or dispatched (#1244).
    if let Some(f) =
        check_owner(id).and_then(|_| crate::remote::collected(&spec.log_dir, id, &spec.tree))
    {
        return Ok(collected_outcome(spec, id, f));
    }
    let bound_remote = goes_remote(d, spec);
    // Attached to a node job without queueing: if the node gives it back, what the next place
    // needs is asked for then.
    let mut own: Option<crate::remote::Grant> = None;
    // The check left the runner queue for a node's free unit while it waited: that unit is held,
    // so it runs there, whatever placement would say now that its own unit is counted as used.
    let step = crate::node_exec::poll_interval();
    let (mut rest, mut since) = (Duration::ZERO, std::time::Instant::now());
    let mut failed = 0u32;
    let mut no_runner_since: Option<Instant> = None;
    // What the check's watchdog is told (#4812).
    let task_of_check = check_owner(id).map(|(t, _)| t);
    let commanding = || task_of_check.map(|t| d.check_trace.command(t));
    let mut resting = None;
    loop {
        if since.elapsed() >= rest {
            drop(resting.take());
            let out = commanding();
            if let Some(r) = node_check(d, spec, id, progress, grant.node(), grant, node_failed) {
                return r;
            }
            drop(out);
            // Also a check that was never on a node: a run bound for GitHub with no lease behind it
            // asks for its runner units here, before anything is pushed (#3116).
            if own.is_none()
                && grant.units().is_empty()
                && grant.giver().is_none()
                && !out_run_recorded(spec)
            {
                if let (Some(units), Some(project)) =
                    (pool_units(d, spec), crate::remote::project_of(d, &spec.cwd))
                {
                    // Asked for as a flexible request (#1960): it is granted what is free, so
                    // it neither holds back the requests behind it nor waits for all of its
                    // units. While it waits it looks for a node with room and takes that
                    // instead, whichever comes first.
                    let task = check_owner(id).map(|(t, _)| mason_core::TaskId(t));
                    let label = format!("{} (its node gave it back)", spec.label);
                    let hop = node_hop(d, spec);
                    let found: std::cell::RefCell<Option<std::collections::BTreeMap<String, u32>>> =
                        Default::default();
                    let looked: std::cell::Cell<Option<std::time::Instant>> = Default::default();
                    let stop = || spec.stop.as_ref().is_some_and(|f| f().is_some());
                    let leave = || {
                        let Some(hop) = &hop else { return false };
                        if found.borrow().is_some() {
                            return true;
                        }
                        if looked
                            .get()
                            .is_some_and(|t| t.elapsed() < crate::jobs::HOP_EVERY)
                        {
                            return false;
                        }
                        looked.set(Some(std::time::Instant::now()));
                        let units = hop();
                        let some = units.is_some();
                        *found.borrow_mut() = units;
                        some
                    };
                    match crate::remote::fallback_lease_flexible(
                        d,
                        &project,
                        task,
                        &units,
                        &label,
                        grant,
                        &|| stop() || leave(),
                    ) {
                        Ok(lease) => own = lease.map(crate::remote::Grant::of),
                        Err(e) => {
                            let Some(node_units) = found.take() else {
                                return Err(e);
                            };
                            if let Ok(l) = crate::remote::take_node_unit(
                                d,
                                &project,
                                task,
                                &node_units,
                                &label,
                            ) {
                                let g = crate::remote::Grant::of(l);
                                let _out = commanding();
                                if let Some(r) =
                                    node_check(d, spec, id, progress, g.node(), &g, node_failed)
                                {
                                    return r;
                                }
                            }
                            // The node's unit went to another request first: look again.
                            std::thread::sleep(step);
                            continue;
                        }
                    }
                }
            }
            let active_grant = own.as_ref().unwrap_or(grant);
            // No runner units and no lease to ask for them: nothing is pushed. The check waits
            // for a node slot or a GitHub runner like one that GitHub gave back.
            if active_grant.units().is_empty()
                && active_grant.giver().is_none()
                && active_grant.node().is_none()
                && runs_on_github(d, spec).is_some()
                && !out_run_recorded(spec)
            {
                return wait_after_pickup(d, spec, id, progress, active_grant, waiting);
            }
            let out = commanding();
            if let Some(r) = remote_check(d, spec, id, progress, active_grant, None, node_failed) {
                return r;
            }
            drop(out);
            // GitHub gave the check back (it waited too long for a runner): a node with room takes it
            // before this machine does.
            if runs_on_github(d, spec).is_some() {
                let project = crate::remote::project_of(d, &spec.cwd);
                let suite = spec.place.as_ref().map(|(_, s)| &**s);
                if let Some(room) = project.and_then(|p| crate::nodes::best_room(d, &p, suite)) {
                    let _out = commanding();
                    if let Some(r) =
                        node_check(d, spec, id, progress, Some(room.nid), grant, node_failed)
                    {
                        return r;
                    }
                }
            }
            // Nothing took it. Where this project may not run a check here (`remote` mode with a
            // `[remote_runs]`, fallback none), it does not: a node that gave it back is asked
            // again, and an unpicked GitHub run goes back to placement.
            let coordinator = crate::place::coordinator_only(d);
            if !coordinator && (!bound_remote || !stays_off_this_mac(d, spec)) {
                break;
            }
            // A node without the job's base is not waited for in silence (#1197): the check
            // has no result, and says why.
            if let Some(why) = node_failed.take() {
                return Err(format!("{OUTAGE_PREFIX}{why}"));
            }
            if runs_on_github(d, spec).is_some() {
                return wait_after_pickup(d, spec, id, progress, active_grant, waiting);
            }
            if node_for(d, spec).is_none() {
                if coordinator {
                    // No node has room and GitHub gave the check back: wait for either, with the
                    // node-gave-back backoff, up to a bound. Only then is it an outage (#2792).
                    let began = *no_runner_since.get_or_insert_with(Instant::now);
                    if no_runner_wait_over(began.elapsed()) {
                        return Err(crate::remote::env_err(&format!(
                            "no node or GitHub runner can take the check yet: {}",
                            crate::place::COORDINATES
                        )));
                    }
                    waiting("waiting for a node or runner");
                    if let Some(p) = progress {
                        d.check_edit(p.run, p.check, |c, _| {
                            c.current = "waiting for a node or runner".to_string();
                        });
                    }
                    tracing::warn!(check = %id, "no node or GitHub runner can take the check; waiting");
                    rest = crate::remote::env_backoff(step, failed);
                    failed = failed.saturating_add(1);
                    since = Instant::now();
                    continue;
                }
                break;
            }
            no_runner_since = None;
            rest = crate::remote::env_backoff(step, failed);
            failed = failed.saturating_add(1);
            since = Instant::now();
        }
        if let Some(r) = placement_interrupted(d, spec, id) {
            return r;
        }
        if resting.is_none() {
            resting = task_of_check.map(|t| d.check_trace.wait(t, "a node or a GitHub runner"));
        }
        std::thread::sleep(step);
    }
    drop(resting);
    // Meant for GitHub but sent here (`fallback = "local"`): it skipped this machine's queue,
    // so it takes the slots it holds when placed here before it starts, under the same limits
    // and CPU and thermal holds as any local run. What the caller's lease already holds is not
    // asked for again (#1149). Held until the command ends.
    let _fallback = if bound_remote && !dir_has_host(d, id) {
        match crate::remote::project_of(d, &spec.cwd) {
            Some(project) => match crate::remote::fallback_lease_under(
                d,
                &project,
                spec.place
                    .as_ref()
                    .and_then(|(t, _)| *t)
                    .or_else(|| check_owner(id).map(|(t, _)| mason_core::TaskId(t))),
                &spec.holds,
                &format!("{} (no GitHub runner, run here)", spec.label),
                grant,
                // A skip ends the wait for this machine's slots too (#873).
                &|| spec.stop.as_ref().is_some_and(|f| f().is_some()),
            ) {
                Ok(l) => l,
                Err(e) => {
                    return match spec.stop.as_ref().and_then(|f| f()) {
                        Some(note) => Ok(CheckOutcome {
                            passed: false,
                            timed_out: false,
                            output: String::new(),
                            full: String::new(),
                            id: id.to_string(),
                            stopped: Some(note),
                            phase: None,
                            reused: None,
                        }),
                        None => Err(e),
                    }
                }
            },
            None => None,
        }
    } else {
        None
    };
    let hosts = d.cfg.hosts_dir();
    let dir = host_dir_of(&hosts, id);
    // The project's sandbox (s3934); its proxy is held until the command ends.
    let project = crate::sandboxing::project_at(d, &spec.cwd);
    let task = spec
        .place
        .as_ref()
        .and_then(|(t, _)| t.map(|t| t.0))
        .or_else(|| check_owner(id).map(|(t, _)| t));
    let egress = project
        .as_ref()
        .map(|p| crate::sandboxing::command_egress(d, p, task, id, &spec.log_dir));
    if !dir.join("host.kv").exists() {
        let mut env = crate::suites::with_memory_limit(
            spec.env.clone(),
            spec.place.as_ref().map(|(_, s)| &**s),
        );
        crate::exitcov::provide(&spec.cmd, &spec.cwd, id, &mut env);
        let env = crate::testrun::named(env, id);
        let argv = vec![
            "sh".into(),
            "-c".into(),
            // A build that was folded into this check and fell back to this Mac: run it
            // first, in a subshell so that its `cd` does not leak into the command.
            match &spec.build {
                Some(b) => format!("({b}) && ({})", spec.cmd),
                None => spec.cmd.clone(),
            },
        ];
        // Built from an allow-list: the daemon's own secrets stay out of the command (s2923).
        let mut env = crate::jobs::with_run_budget(
            crate::runenv::from_process(
                &env,
                &crate::runenv::needs_of_suites(spec.place.iter().map(|(_, s)| &**s)),
            ),
            spec.limit,
        );
        let argv = crate::sandboxing::confine(
            d,
            project.as_ref(),
            &spec.cwd,
            argv,
            &mut env,
            egress.as_ref(),
        )?;
        let o = SpawnOptions {
            host_bin: d.cfg.host_bin.clone(),
            root: hosts.clone(),
            id: id.to_string(),
            cmd: argv,
            cwd: Some(spec.cwd.clone()),
            env,
            clear_env: true,
            stdin: None,
            linger: Duration::from_secs(600),
            heartbeat: d.cfg.heartbeat,
            agent: false,
        };
        crate::taskcache::spawn_in_build_dir(d, project.as_ref(), &spec.cwd, &dir, || {
            spawn_host(&o)
        })
        .map_err(|e| format!("cannot start the command: {e}"))?;
        write_holds(&dir, spec);
    }
    let started = HostInfo::read(&dir).map_or_else(|_| now_ms(), |i| i.started_ms);
    // Listed as running here until this returns (#1155).
    let _running = crate::running::start(&hosts, local_run(d, spec, id, started));
    let _out = check_owner(id).map(|(t, _)| d.check_trace.command(t));
    let deadline = started.saturating_add(spec.limit.as_millis() as u64);
    // Stop it when the limit, counted from the host's start, has passed.
    let done = Arc::new(AtomicBool::new(false));
    let fired = Arc::new(AtomicBool::new(false));
    let stopped: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    {
        let (done, fired, hdir) = (done.clone(), fired.clone(), dir.clone());
        let (stop, stopped) = (spec.stop.clone(), stopped.clone());
        std::thread::spawn(move || loop {
            if done.load(Ordering::SeqCst) {
                return;
            }
            if let Some(note) = stop.as_ref().and_then(|f| f()) {
                *stopped.lock().unwrap_or_else(|e| e.into_inner()) = Some(note);
                mason_step_host::client::stop_or_reap(&hdir, 1000, "daemon");
                return;
            }
            // Time the shed held the check stopped for heat moves the deadline out.
            if now_ms() >= deadline
                && now_ms() >= deadline + mason_step_host::registry::paused_ms(&hdir)
            {
                fired.store(true, Ordering::SeqCst);
                mason_step_host::client::stop_or_reap(&hdir, 1000, "daemon");
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        });
    }
    let log = spec.log_dir.join(format!("{id}.log"));
    let exit = spec.log_dir.join(format!("{id}.exit"));
    // Before the progress feeder reads it.
    crate::jobs::drop_foreign_log(&dir, &log, &exit);
    let rec = match progress {
        None => collect_to_file_until(
            &dir,
            &log,
            &exit,
            &mut |_, _| {},
            Some(&|| d.is_shutting_down()),
        ),
        Some(pr) => {
            let mut feed = pr.feeder(d);
            // After a restart the log is read again from its start, so the counts are exact.
            if let Ok(old) = std::fs::read(&log) {
                feed(&old);
            }
            collect_to_file_until(
                &dir,
                &log,
                &exit,
                &mut |_, b| feed(b),
                Some(&|| d.is_shutting_down()),
            )
        }
    };
    done.store(true, Ordering::SeqCst);
    let rec = match rec {
        Ok(r) => r,
        Err(ClientError::HostLost { .. }) => {
            crate::jobs::reap_lost(&dir);
            return Err("the check was lost (its host died); run it again".into());
        }
        Err(e) => return Err(format!("cannot collect the check's result: {e}")),
    };
    if let Some(stop) = mason_step_host::memory::Stop::of_step(&dir) {
        return Err(format!("the check was {}", stop.text()));
    }
    let stopped = stopped.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let deadline = deadline + mason_step_host::registry::paused_ms(&dir);
    let timed_out = stopped.is_none()
        && (fired.load(Ordering::SeqCst)
            || (rec.signal != 0 && rec.ended_ms > 0 && rec.ended_ms + 1500 >= deadline));
    let full = std::fs::read_to_string(&log).unwrap_or_default();
    Ok(CheckOutcome {
        passed: stopped.is_none() && rec.code == 0 && rec.signal == 0 && !timed_out,
        timed_out,
        output: crate::jobs::tail(&full, 40),
        full,
        id: id.to_string(),
        stopped,
        phase: None,
        reused: None,
    })
}

/// The check `id` of `spec` as the list of runs shows it while it runs on this Mac.
fn local_run(d: &Arc<Daemon>, spec: &CheckSpec, id: &str, since_ms: u64) -> crate::running::Run {
    use crate::running::Kind;
    let (kind, id_task) = crate::running::classify(id);
    let place = spec.place.as_ref();
    let name = place
        .map(|(_, s)| s.name.clone())
        .or_else(|| suite_of(id))
        .unwrap_or_else(|| id.to_string());
    crate::running::Run {
        id: id.to_string(),
        project: crate::remote::project_of(d, &spec.cwd).unwrap_or_default(),
        task: place.and_then(|(t, _)| *t).map(|t| t.0).or(id_task),
        kind: match kind {
            Kind::Suite => Kind::Check,
            k => k,
        },
        name,
        host: crate::running::Host::Local,
        since_ms,
        url: String::new(),
    }
}

#[cfg(test)]
mod no_room_said_tests {
    use super::new_no_room_reason;

    #[test]
    fn a_waiting_check_says_why_once_and_again_only_when_the_reason_changes() {
        let mut said = None;
        assert!(new_no_room_reason(
            &mut said,
            "node off: marmot not taking work"
        ));
        assert!(!new_no_room_reason(
            &mut said,
            "node off: marmot not taking work"
        ));
        assert!(!new_no_room_reason(
            &mut said,
            "node off: marmot not taking work"
        ));
        assert!(new_no_room_reason(
            &mut said,
            "node full: every job slot is in use"
        ));
        assert!(!new_no_room_reason(
            &mut said,
            "node full: every job slot is in use"
        ));
        // Back to an earlier reason is a change too.
        assert!(new_no_room_reason(
            &mut said,
            "node off: marmot not taking work"
        ));
    }
}

#[cfg(test)]
mod build_choice_tests {
    use super::*;

    fn live(pairs: &[(&str, u64, &str)]) -> HashMap<String, LiveCheck> {
        pairs
            .iter()
            .map(|(i, t, s)| {
                (
                    i.to_string(),
                    LiveCheck {
                        task: *t,
                        suite: s.to_string(),
                        key: String::new(),
                    },
                )
            })
            .collect()
    }

    #[test]
    fn a_new_run_supersedes_the_same_suite_of_the_same_task_only() {
        let l = live(&[
            ("t765r1-check-exit-scripts7", 765, "exit-scripts"),
            ("t765r2-check-exit-scripts8", 765, "exit-scripts"),
            ("t765r2-check-build3", 765, "build"),
            ("t788r1-check-exit-scripts1", 788, "exit-scripts"),
        ]);
        assert_eq!(
            superseded_by(&l, "t765r2-check-exit-scripts9", 765, "exit-scripts"),
            vec!["t765r1-check-exit-scripts7", "t765r2-check-exit-scripts8"]
        );
        assert!(superseded_by(&l, "t765r2-check-exit-scripts8", 765, "build").len() == 1);
    }

    #[test]
    fn the_suite_is_read_from_the_host_id() {
        assert_eq!(
            suite_of("t575r3670-check-cargo-workspace2").as_deref(),
            Some("cargo-workspace")
        );
        assert_eq!(suite_of("b3-retest1"), None);
    }

    fn suite(build: Option<&str>) -> mason_testing::Suite {
        let mut s = mason_testing::Suite::new("t", "c", mason_testing::ParserKind::Junit);
        s.build = build.map(str::to_string);
        s
    }

    #[test]
    fn a_raw_template_is_never_passed_through() {
        let s = suite(Some("{project_test} --no-run"));
        assert_eq!(build_choice(Some(&s), "cargo test --no-run"), None);
    }

    #[test]
    fn an_expanded_build_is_kept_and_none_is_none() {
        let s = suite(Some("cargo build"));
        assert_eq!(build_choice(Some(&s), "cargo test"), Some("cargo build"));
        assert_eq!(build_choice(None, "x"), None);
        assert_eq!(build_choice(Some(&without_build(&s)), "x"), None);
    }

    #[test]
    fn a_retired_host_is_still_the_started_one_and_is_collected_from_done() {
        let d = tempfile::tempdir().unwrap();
        let live = d.path().join("redwatch-x-0");
        let done = d.path().join("done").join("redwatch-x-0");
        std::fs::create_dir_all(&done).unwrap();
        std::fs::write(done.join("host.kv"), "id=redwatch-x-0\n").unwrap();
        assert_eq!(host_dir_of(d.path(), "redwatch-x-0"), done);
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("host.kv"), "id=redwatch-x-0\n").unwrap();
        assert_eq!(host_dir_of(d.path(), "redwatch-x-0"), live);
        assert_eq!(host_dir_of(d.path(), "new-1"), d.path().join("new-1"));
    }

    fn check(place: Option<&str>) -> CheckSpec {
        CheckSpec {
            id_prefix: "t1r1-check".into(),
            log_dir: PathBuf::from("/nonexistent"),
            cmd: "./gradlew build".into(),
            build: None,
            cwd: PathBuf::from("/nonexistent"),
            env: vec![],
            limit: Duration::from_secs(60),
            tree: String::new(),
            stop: None,
            holds: Default::default(),
            label: "#1 check".into(),
            place: place.map(|n| {
                let mut s = mason_testing::Suite::new(n, "x", mason_testing::ParserKind::Junit);
                s.rerun = Some("rerun {tests}".into());
                (Some(mason_core::TaskId(1)), Box::new(s))
            }),
            global: false,
            reuse_delivered: false,
        }
    }

    #[test]
    fn a_check_github_gave_back_waits_then_runs_on_the_node() {
        use std::cell::Cell;
        let elapsed = Cell::new(Duration::ZERO);
        let node_has_room = Cell::new(false);
        let attempts = Cell::new(0);
        let waits = Cell::new(0);
        let result = poll_pickup(
            Duration::from_secs(1),
            || Duration::from_secs(60).saturating_sub(elapsed.get()),
            || node_has_room.get().then_some("node command passed"),
            |_| {
                attempts.set(attempts.get() + 1);
                None
            },
            || None,
            || {
                waits.set(waits.get() + 1);
                node_has_room.set(true);
            },
            |nap| elapsed.set(elapsed.get() + nap),
        );
        assert_eq!(result, Some("node command passed"));
        assert_eq!(waits.get(), 1);
        assert_eq!(
            attempts.get(),
            1,
            "no second GitHub attempt once a node can take it"
        );
    }

    #[test]
    fn a_check_on_github_names_its_suite_so_the_runner_sets_up_its_toolchains() {
        for (suite, want) in [
            ("compose-clients", "java"),
            ("swift-clients", "swift"),
            ("cargo-workspace", "rust"),
        ] {
            let rs = check_run_spec("mason", "t1r1-check0", &check(Some(suite)), "ubuntu-latest");
            assert_eq!(rs.suite, suite);
            assert_eq!(crate::remote::toolchains(&rs.suite), vec![want], "{suite}");
            assert_eq!(
                rs.command, "./gradlew build",
                "the check's own command runs"
            );
            assert_eq!(rs.rerun, None, "the suite's rerun is not taken");
        }
        let rs = check_run_spec("mason", "t1r1-check0", &check(None), "ubuntu-latest");
        assert_eq!(rs.suite, "");
    }

    #[test]
    fn every_suite_of_masons_definition_gets_the_toolchain_its_command_needs() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.mason/mason.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let doc: toml_edit::DocumentMut = text.parse().unwrap();
        let suites = doc["suite"].as_table().unwrap();
        let mut seen = 0;
        for (name, t) in suites.iter() {
            if t.get("runs_on").is_none() {
                continue;
            }
            let Some(cmd) = t.get("command").and_then(|c| c.as_str()) else {
                continue;
            };
            let want = if cmd.contains("gradle") {
                "java"
            } else if cmd.contains("swift ")
                || cmd.contains("xcodebuild")
                || cmd.contains("make ios")
            {
                "swift"
            } else {
                "rust"
            };
            assert!(
                crate::remote::toolchains(name).contains(&want),
                "suite {name} runs `{want}` tools but gets {:?}",
                crate::remote::toolchains(name)
            );
            seen += 1;
        }
        assert!(seen >= 2, "the definition's GitHub suites were not read");
    }
}

#[cfg(test)]
mod no_runner_wait_tests {
    use super::*;

    #[test]
    fn no_runner_wait_is_bounded() {
        assert!(!no_runner_wait_over(Duration::ZERO));
        assert!(no_runner_wait_over(NO_RUNNER_WAIT));
    }
}

#[cfg(test)]
mod panic_guard_tests {
    use super::*;

    #[test]
    fn a_dead_collector_wakes_its_waiters_with_an_error_and_frees_the_slot() {
        let slot = Arc::new(Slot::default());
        let key = PathBuf::from("/nonexistent/panic-guard-test-host");
        inflight()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), slot.clone());
        let waiter = {
            let slot = slot.clone();
            std::thread::spawn(move || {
                let mut g = slot.result.lock().unwrap_or_else(|e| e.into_inner());
                while g.is_none() {
                    g = slot.cv.wait(g).unwrap_or_else(|e| e.into_inner());
                }
                g.clone()
            })
        };
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = CollectorGuard {
                slot: slot.clone(),
                key: key.clone(),
                armed: true,
            };
            panic!("injected collector panic");
        }));
        assert!(r.is_err());
        let got = waiter.join().unwrap();
        assert!(matches!(got, Some(Err(ref e)) if e == "collector died"));
        assert!(!inflight()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&key));
    }
}
