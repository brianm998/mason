// SPDX-License-Identifier: GPL-3.0-or-later

//! A sharded suite on a node (#1252, decision 1233). A node used to take a suite's whole command
//! as one job, so an `exit-scripts` check that GitHub splits four ways ran its scripts one after
//! another there and ran out of time. Here the suite's shards are separate jobs of the same node,
//! as many at once as the node has room for, and their results are merged as the GitHub path
//! merges them ([`crate::shards::merge`]).
//!
//! Every shard runs exactly once: the jobs are taken from one list by a few workers, so fewer
//! free slots than shards only means some shards start later.

use crate::daemon::Daemon;
use crate::remote::{Fail, Finished, Outcome, RunSpec, StopWhy};
use crate::shards::Part;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Where the shards of a split check run (#2031): the first `width` on the node, the others on
/// GitHub at once. Shard numbers are 1-based.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub node: Vec<u32>,
    pub github: Vec<u32>,
}

/// Plan `shards` shards for a node that has room for `width` of them now. `gha_free`: `None`
/// when the suite may not run on GitHub; else how many runner units GitHub has free for this
/// check now (#2596). Only that many of the shards beyond `width` go to GitHub: the others stay
/// with the node, which runs them in turn as it did before #2031, instead of letting them wait
/// for a runner. Without GitHub, or when the node has room for all, every shard is the node's.
pub fn plan(shards: u32, width: usize, gha_free: Option<u32>) -> Plan {
    let w = (width as u32).clamp(1, shards.max(1));
    let to_github = gha_free.map_or(0, |free| free.min(shards.saturating_sub(w)));
    if to_github == 0 {
        return Plan {
            node: (1..=shards).collect(),
            github: vec![],
        };
    }
    let first = shards - to_github;
    Plan {
        node: (1..=first).collect(),
        github: (first + 1..=shards).collect(),
    }
}

/// The GitHub shards of a split check that no runner has been granted yet (#2596). The GitHub
/// part claims what is left of them when its runner units are granted; until then the node may
/// take any of them back. Whoever takes a shard first runs it, so each runs exactly once.
pub struct Open {
    shards: Mutex<Vec<u32>>,
    claimed: Mutex<Vec<u32>>,
}

impl Open {
    pub fn new(shards: Vec<u32>) -> Self {
        Open {
            shards: Mutex::new(shards),
            claimed: Mutex::new(vec![]),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<u32>> {
        self.shards.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The shards no one has taken yet.
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    /// How many are left.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// The node takes back up to `n` of them, the lowest numbers first.
    pub fn take_back(&self, n: usize) -> Vec<u32> {
        let mut g = self.lock();
        let n = n.min(g.len());
        g.drain(..n).collect()
    }

    /// GitHub has a runner: it takes every shard still open and runs those. After this the node
    /// can take none of them.
    pub fn claim(&self) -> Vec<u32> {
        let mut g = self.lock();
        let all: Vec<u32> = std::mem::take(&mut *g);
        self.claimed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend(all.iter().copied());
        all
    }

    /// The shards GitHub claimed.
    pub fn claimed(&self) -> Vec<u32> {
        let mut c = self
            .claimed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        c.sort_unstable();
        c
    }
}

/// What the node part of a split check needs to hold its node unit only while it runs shards
/// (#2596).
pub struct NodeSeat<'a> {
    /// The check's node unit goes back to the broker.
    pub release: &'a dyn Fn(),
    /// Ask for the node unit again, at the check's own rank; the closure is told to give up
    /// waiting when it returns true. `false`: not granted.
    pub regain: &'a dyn Fn(&dyn Fn() -> bool) -> bool,
    /// How many job slots the node has free now.
    pub room: &'a dyn Fn() -> usize,
    /// How many shards the node runs at once, at most.
    pub width: usize,
    /// The wait between looks at the node's room.
    pub pause: Duration,
    /// Says something in the check's progress.
    pub say: &'a dyn Fn(&str),
}

/// The one time limit of a whole split check (#2031): the suite's limit counted from the start of
/// the first shard, and longer by the time shards waited for a runner or a slot.
///
/// A run that builds once (decision 2925) has the build's own allowance beside the limit: the
/// limit counts from the moment the tests start ([`Budget::tests_started`]), and until then only
/// what the build used beyond its allowance counts against it.
pub struct Budget {
    start: Mutex<Instant>,
    /// What the first build of this check took.
    built: Mutex<Option<Duration>>,
    limit: Duration,
    build: Duration,
    waited_ms: AtomicU64,
    tests_at: Mutex<Option<Instant>>,
}

impl Budget {
    pub fn new(limit: Duration) -> Self {
        Self::new_at(Instant::now(), limit, Duration::ZERO)
    }

    /// A budget with an allowance for the build.
    pub fn with_build(limit: Duration, build: Duration) -> Self {
        Self::new_at(Instant::now(), limit, build)
    }

    /// The same, started at `start` (for a test that drives the clock).
    pub fn new_at(start: Instant, limit: Duration, build: Duration) -> Self {
        Budget {
            start: Mutex::new(start),
            built: Mutex::new(None),
            limit,
            build,
            waited_ms: AtomicU64::new(0),
            tests_at: Mutex::new(None),
        }
    }

    /// A shard waited this long for a runner or a slot: the check has that long more.
    pub fn add_wait(&self, d: Duration) {
        self.waited_ms
            .fetch_add(d.as_millis() as u64, Ordering::SeqCst);
    }

    /// The tests have started: the limit counts from now. Only the first call counts.
    pub fn tests_started(&self) {
        self.tests_started_at(Instant::now());
    }

    pub fn tests_started_at(&self, now: Instant) {
        let t = *self
            .tests_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert(now);
        let took = t.saturating_duration_since(self.started());
        self.built
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert(took);
    }

    fn started(&self) -> Instant {
        *self.start.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Shards given back by a share that was cut never had their limit (#3848): they get the
    /// check's limit anew, with the build's allowance if they build again.
    pub fn renew(&self) {
        self.renew_at(Instant::now());
    }

    pub fn renew_at(&self, now: Instant) {
        *self.start.lock().unwrap_or_else(|e| e.into_inner()) = now;
        *self.tests_at.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.waited_ms.store(0, Ordering::SeqCst);
    }

    /// Reads a runner's output for the line that says its tests started ([`TESTS_START`]).
    pub fn note_output_at(&self, now: Instant, bytes: &[u8]) {
        let marker = TESTS_START.as_bytes();
        if bytes.windows(marker.len()).any(|w| w == marker) {
            self.tests_started_at(now);
        }
    }

    pub fn note_output(&self, bytes: &[u8]) {
        self.note_output_at(Instant::now(), bytes);
    }

    /// How long the build took: from the start to the tests starting. `None` before that.
    pub fn build_elapsed(&self) -> Option<Duration> {
        *self.built.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What the build may take on top of the limit; none once the tests have started.
    pub fn build_allowance(&self) -> Duration {
        if self
            .tests_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            Duration::ZERO
        } else {
            self.build
        }
    }

    /// What is left of the limit; zero once it has ended.
    pub fn remaining(&self) -> Duration {
        self.remaining_at(Instant::now())
    }

    pub fn remaining_at(&self, now: Instant) -> Duration {
        let total = self.limit + Duration::from_millis(self.waited_ms.load(Ordering::SeqCst));
        let tests_at = *self.tests_at.lock().unwrap_or_else(|e| e.into_inner());
        let used = match tests_at {
            Some(t) => now.saturating_duration_since(t),
            // Before the tests start, the build's allowance is not the tests' time.
            None => now
                .saturating_duration_since(self.started())
                .saturating_sub(self.build),
        };
        total.saturating_sub(used)
    }
}

/// How many jobs of one check run on a node at once, at most: half the node's job slots (so one
/// check cannot take every slot), never more than the shards it has, and at least one. `free` is
/// what the node says is free now: a check that finds fewer slots free than that starts with what
/// there is and takes the others as its own jobs end.
pub fn width(shards: u32, max_jobs: u64, running: u64) -> usize {
    let free = max_jobs.saturating_sub(running);
    let half = (max_jobs / 2).max(1);
    (shards as u64).min(half).min(free.max(1)).max(1) as usize
}

/// How many shards of a split check may run on the node at once when it holds `units` of the
/// node's units: never more than the units it holds, never more than `width`, at least one.
pub fn units_width(width: usize, units: usize) -> usize {
    width.min(units).max(1)
}

/// `rs` as one run per shard (1-based): each has its own id, runs `shard_command` with
/// `MASON_SHARD` and `MASON_SHARDS` set, and makes only its shard in `.mason/run.json`.
pub fn split(
    rs: &RunSpec,
    shards: u32,
    shard_command: &str,
    lists: Vec<Vec<String>>,
    partial_lists: bool,
) -> Vec<RunSpec> {
    (1..=shards)
        .map(|i| {
            let mut s = rs.clone();
            s.id = format!("{}-j{i}", rs.id);
            s.command = shard_command.to_string();
            s.shards = shards;
            s.only = vec![i];
            s.shard_command = Some(shard_command.to_string());
            s.shard_lists = lists.clone();
            s.partial_lists = partial_lists;
            s.shards_wanted = shards;
            s.env
                .retain(|(k, _)| k != "MASON_SHARD" && k != "MASON_SHARDS");
            s.env.push(("MASON_SHARD".into(), i.to_string()));
            s.env.push(("MASON_SHARDS".into(), shards.to_string()));
            s
        })
        .collect()
}

/// The jobs' results as the one result of the run: outputs in shard order, the worst status,
/// the longest time (they ran side by side), and where and how it was split.
pub fn merge(done: Vec<(usize, Finished)>, width: usize) -> Finished {
    let n = done.len();
    let parts: Vec<Part> = done
        .iter()
        .map(|(i, f)| Part {
            shard: *i as u32 + 1,
            listed: 0,
            // A cut job's part is never a passing one.
            code: if f.timed_out && f.code == 0 && f.signal == 0 {
                1
            } else {
                f.code
            },
            signal: f.signal,
            output: f.output.clone(),
            run_s: f.ran_ms.unwrap_or(0) / 1000,
            build_s: 0,
        })
        .collect();
    let (mut code, signal, output) = crate::shards::merge(&parts);
    let timed_out = done.iter().any(|(_, f)| f.timed_out);
    if timed_out && code == 0 && signal == 0 {
        code = 1;
    }
    let first = done
        .first()
        .map(|(_, f)| f.ran_on.clone())
        .unwrap_or_default();
    Finished {
        code,
        signal,
        output,
        timed_out,
        stop: None,
        ran_ms: done.iter().filter_map(|(_, f)| f.ran_ms).max(),
        phase: None,
        run_s: None,
        timeout_min: None,
        platform: None,
        ran_on: format!("{first}; split {n} ways, {width} at a time"),
        parts,
        missing: vec![],
    }
}

/// The answer of a GitHub part that was left with no shard (the node took them all back, #2596).
pub fn nothing_ran() -> Finished {
    Finished {
        code: 0,
        signal: 0,
        output: String::new(),
        timed_out: false,
        stop: None,
        ran_ms: None,
        phase: None,
        run_s: None,
        timeout_min: None,
        platform: None,
        ran_on: String::new(),
        parts: vec![],
        missing: vec![],
    }
}

/// The result of the shards one host ran.
pub struct HostRun {
    /// "node mac-1", "GitHub".
    pub host: String,
    /// The shards it was given, 1-based.
    pub shards: Vec<u32>,
    pub f: Finished,
}

/// The results of two or more hosts as the one result of the check (#2031): outputs in shard
/// order, the worst status, and an answer that names where each shard ran and for how long.
/// `not_run`: shards no host started because the check's time had ended.
pub fn merge_hosts(runs: Vec<HostRun>, not_run: &[u32]) -> Finished {
    let mut parts: Vec<Part> = vec![];
    let mut where_ran: Vec<(u32, String, u64)> = vec![];
    let (mut timed_out, mut ran_ms, mut phase) = (false, None::<u64>, None);
    for r in &runs {
        timed_out |= r.f.timed_out;
        ran_ms = ran_ms.max(r.f.ran_ms);
        if phase.is_none() {
            phase = r.f.phase.clone();
        }
        let mine: Vec<Part> = if r.f.parts.is_empty() {
            // A host that gave one result for all of its shards.
            vec![Part {
                shard: r.shards.first().copied().unwrap_or(1),
                listed: 0,
                code: r.f.code,
                signal: r.f.signal,
                output: r.f.output.clone(),
                run_s: r.f.ran_ms.unwrap_or(0) / 1000,
                build_s: 0,
            }]
        } else {
            r.f.parts.clone()
        };
        for p in mine {
            where_ran.push((p.shard, r.host.clone(), p.run_s));
            parts.push(p);
        }
    }
    parts.sort_by_key(|p| p.shard);
    where_ran.sort();
    let (mut code, signal, output) = crate::shards::merge(&parts);
    if timed_out && code == 0 && signal == 0 {
        code = 1;
    }
    let list: Vec<String> = where_ran
        .iter()
        .map(|(n, h, s)| format!("shard {n} on {h}, {s} s"))
        .collect();
    let mut f = Finished {
        code,
        signal,
        output,
        timed_out,
        stop: None,
        ran_ms,
        phase,
        run_s: None,
        timeout_min: None,
        platform: None,
        ran_on: format!(
            "split {} ways: {}",
            parts.len() + not_run.len(),
            list.join("; ")
        ),
        parts,
        missing: vec![],
    };
    mark_not_run(&mut f, not_run);
    f
}

/// The shards the hosts' own results say they never started.
fn not_run(runs: &[HostRun]) -> Vec<u32> {
    let mut v: Vec<u32> = runs
        .iter()
        .flat_map(|r| r.f.missing.iter().copied())
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

type Pending = Result<(), Result<Outcome, Fail>>;

/// Add GitHub's answer for `shards` to `runs`, or make it the check's answer if it is a stop or a
/// failure and nothing else has been yet.
fn take(runs: &mut Vec<HostRun>, result: &mut Pending, shards: &[u32], r: Result<Outcome, Fail>) {
    match r {
        Ok(Outcome::Done(f)) => runs.push(HostRun {
            host: "GitHub".into(),
            shards: shards.to_vec(),
            f,
        }),
        Ok(stopped) => {
            if result.is_ok() {
                *result = Err(Ok(stopped));
            }
        }
        Err(e) => {
            if result.is_ok() {
                *result = Err(Err(e));
            }
        }
    }
}

/// What the node's part of a planned check gave.
pub type NodePart<'a> = dyn Fn(&[u32]) -> Result<SplitRun, Fail> + 'a;
/// What the GitHub part gave; told to stop when it returns true.
pub type GithubPart<'a> =
    dyn Fn(&Open, &(dyn Fn() -> bool + Sync)) -> Result<Outcome, Fail> + Sync + 'a;

/// Run a planned check: `plan.node` through `node`, `plan.github` through `github` at the same
/// time, and the shards the node did not start (it had no result, #2028) through `github` after.
/// The answer is both hosts' results merged ([`merge_hosts`]). A stop of either is the check's;
/// a failure of either is the check's failure, and the other part is told to stop.
///
/// The check's node unit lasts as long as the node part runs shards (#2596). When the node has
/// finished its own and GitHub shards still wait for a runner, the node takes them back as soon
/// as it has a free job slot (`seat.room`) and runs them; between those looks it holds no node
/// unit (`seat.release`) and takes one again before it runs ([`NodeSeat::regain`]). A shard
/// GitHub has been granted a runner for is never taken back. With `seat` `None` the node unit is
/// not managed and nothing moves back.
pub fn run_planned(
    plan: &Plan,
    node_host: &str,
    node: &NodePart<'_>,
    github: &GithubPart<'_>,
    seat: Option<&NodeSeat<'_>>,
) -> Result<Outcome, Fail> {
    let abort = AtomicBool::new(false);
    let should_stop = || abort.load(Ordering::SeqCst);
    let open = Open::new(plan.github.clone());
    let begun = Instant::now();
    std::thread::scope(|sc| {
        let gh = (!plan.github.is_empty()).then(|| sc.spawn(|| github(&open, &should_stop)));
        let n = node(&plan.node);
        let mut runs: Vec<HostRun> = vec![];
        let mut result: Pending = Ok(());
        let mut unstarted: Vec<u32> = vec![];
        match n {
            Ok(SplitRun {
                outcome: Outcome::Done(f),
                unstarted: u,
            }) => {
                unstarted = u;
                runs.push(HostRun {
                    host: node_host.to_string(),
                    shards: plan.node.clone(),
                    f,
                });
            }
            Ok(SplitRun { outcome, .. }) => result = Err(Ok(outcome)),
            Err(e) => result = Err(Err(e)),
        }
        if result.is_err() {
            abort.store(true, Ordering::SeqCst);
        }
        // The node's own shards are done: take back what GitHub has not started, holding the
        // node unit only while shards run.
        if let (Some(seat), true) = (seat, gh.is_some()) {
            let mut held = true;
            while result.is_ok() && !open.is_empty() && !should_stop() {
                let room = (seat.room)().min(seat.width.max(1));
                if room == 0 {
                    if held {
                        (seat.release)();
                        held = false;
                    }
                    std::thread::sleep(seat.pause);
                    continue;
                }
                if !held {
                    let give_up = || open.is_empty() || should_stop();
                    if !(seat.regain)(&give_up) {
                        continue;
                    }
                    held = true;
                }
                let mine = open.take_back(room);
                if mine.is_empty() {
                    break;
                }
                let waited = begun.elapsed().as_secs() / 60;
                (seat.say)(&format!(
                    "shards {mine:?} moved from the GitHub line to {node_host}: it had room after {waited} min\n"
                ));
                tracing::info!(shards = ?mine, node = %node_host, "split check: shards moved from the GitHub line to the node: it had room after {waited} min");
                match node(&mine) {
                    Ok(SplitRun {
                        outcome: Outcome::Done(f),
                        unstarted: u,
                    }) => {
                        unstarted.extend(u);
                        runs.push(HostRun {
                            host: format!("{node_host} (moved from the GitHub line)"),
                            shards: mine,
                            f,
                        });
                    }
                    Ok(SplitRun { outcome, .. }) => result = Err(Ok(outcome)),
                    Err(e) => result = Err(Err(e)),
                }
                if result.is_err() {
                    abort.store(true, Ordering::SeqCst);
                }
            }
            if held {
                (seat.release)();
            }
        }
        if let Some(h) = gh {
            let r = h
                .join()
                .unwrap_or_else(|_| Err(Fail::Error("the GitHub part panicked".into())));
            let claimed = open.claimed();
            if !claimed.is_empty() || r.is_err() || !matches!(r, Ok(Outcome::Done(_))) {
                take(&mut runs, &mut result, &claimed, r);
            }
        }
        if result.is_ok() && !unstarted.is_empty() {
            let rest = Open::new(unstarted);
            let r = github(&rest, &should_stop);
            let claimed = rest.claimed();
            take(&mut runs, &mut result, &claimed, r);
        }
        match result {
            Ok(()) => {
                let not_run = not_run(&runs);
                Ok(Outcome::Done(merge_hosts(runs, &not_run)))
            }
            Err(r) => r,
        }
    })
}

/// Polls a job that found no room waits before asking the node again, at most this many times.
fn room_tries() -> u32 {
    std::env::var("MASON_NODE_SHARD_ROOM_TRIES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(900)
}

/// How long after one of this run's jobs ended on the node a job that finds no room keeps
/// waiting: the node frees a slot only after it has cleaned up the job's leftovers.
const SLOT_RELEASE_GRACE: Duration = Duration::from_secs(30);

/// Does a job of a split run that no node took, for the reason `why`, ask again? A full node
/// is waited for while another job of the run is out (`out`), or one ended a moment ago
/// (`freeing`). A node that only looks unavailable (a missed or old status poll, a reading over
/// a limit) is waited for only just after a job of the run ended on it (#3955): it was taking
/// work then, and the wait is bounded. [`execute_split`] asks such a node for its status itself
/// before it asks for a place again (#4105), so an old view does not last out the wait.
fn waits_for_slot(why: &str, out: usize, freeing: bool) -> bool {
    let full = why.starts_with("no node had room");
    (full && (out > 0 || freeing)) || (why.starts_with(crate::node_exec::NOT_TAKING) && freeing)
}

/// Run `jobs` on node `nid`, `width` at a time, and give the merged result. A job that finds the
/// node full waits for room while one of this run's own jobs is out, and one that finds no node
/// taking work waits only just after a job of the run ended ([`waits_for_slot`]) (a node with no
/// room for the first is [`Fail::Environmental`], as for an unsplit run, so the caller takes the next
/// place). Any job that cannot be had, or a stop, cancels the others.
///
/// The check has one limit, `budget` (#2031): a job that starts gets what is left of it as its own
/// limit, and a job that would start after it has ended is not run (the answer says so). With
/// `hand_back`, once a job ends with no result (#2028) no further job starts on this node: the
/// shards not started are given back in [`SplitRun::unstarted`] for another place to run.
#[allow(clippy::too_many_arguments)]
pub fn execute_split(
    d: &Arc<Daemon>,
    nid: &str,
    jobs: &[RunSpec],
    width: usize,
    cwd: &Path,
    base_ref: &str,
    dir: &Path,
    budget: &Budget,
    hand_back: bool,
    stop: &(dyn Fn() -> Option<StopWhy> + Sync),
    live: &mut dyn FnMut(u64, &[u8]),
) -> Result<SplitRun, Fail> {
    // Jobs a node already has, or whose result is kept, go first (a replay after a takeover):
    // a new one that finds the node full of them is then not taken for a node with no room.
    let mut order: Vec<usize> = (0..jobs.len()).collect();
    order.sort_by_key(|i| !crate::node_exec::is_sent(dir, &jobs[*i].id));
    let order = &order;
    let next = AtomicUsize::new(0);
    let out_now = AtomicUsize::new(0);
    // When a job of this run last ended on the node (its slot may still be being freed).
    let last_end: Mutex<Option<Instant>> = Mutex::new(None);
    let last_end = &last_end;
    let abort = AtomicBool::new(false);
    // Set once any job of this run has been placed. The other workers begin only then, so a node
    // with no room for the first job gives the run back, and a later job that finds the node full
    // knows that one of this run's own jobs is out (#1252).
    let placed = AtomicBool::new(false);
    // A job ended with no result and `hand_back`: nothing more starts on this node.
    let halted = AtomicBool::new(false);
    let unstarted: Mutex<Vec<usize>> = Mutex::new(vec![]);
    let late: Mutex<Vec<usize>> = Mutex::new(vec![]);
    let done: Mutex<Vec<(usize, Finished)>> = Mutex::new(vec![]);
    let failed: Mutex<Option<Fail>> = Mutex::new(None);
    let stopped: Mutex<Option<StopWhy>> = Mutex::new(None);
    let (tx, rx) = mpsc::channel::<(usize, Vec<u8>)>();
    let stop_all = || {
        if abort.load(Ordering::SeqCst) {
            Some(StopWhy::Skipped)
        } else {
            stop()
        }
    };
    let tries = room_tries();
    let pause = crate::node_exec::poll_interval() * 2;
    std::thread::scope(|sc| {
        for worker in 0..width.clamp(1, jobs.len().max(1)) {
            let tx = tx.clone();
            let (next, out_now, abort, done, failed, stopped, stop_all, placed) = (
                &next, &out_now, &abort, &done, &failed, &stopped, &stop_all, &placed,
            );
            let (halted, unstarted, late) = (&halted, &unstarted, &late);
            sc.spawn(move || {
                while worker > 0 && !placed.load(Ordering::SeqCst) {
                    if abort.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Some(w) = stop_all() {
                        if !abort.swap(true, Ordering::SeqCst) {
                            *stopped.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
                        }
                        return;
                    }
                    std::thread::sleep(pause);
                }
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= jobs.len() || abort.load(Ordering::SeqCst) {
                        break;
                    }
                    let i = order[i];
                    if halted.load(Ordering::SeqCst) {
                        unstarted
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .push(i);
                        continue;
                    }
                    let left = budget.remaining();
                    if left.is_zero() {
                        late.lock().unwrap_or_else(|e| e.into_inner()).push(i);
                        continue;
                    }
                    let mut job = jobs[i].clone();
                    job.limit = job.limit.min(left + budget.build_allowance());
                    let mut waited = 0u32;
                    let r = loop {
                        let started = std::cell::Cell::new(false);
                        let r = crate::node_exec::attempt_noting(
                            d,
                            Some(nid),
                            &job,
                            cwd,
                            base_ref,
                            dir,
                            stop_all,
                            &mut |_, b| {
                                let _ = tx.send((i, b.to_vec()));
                            },
                            &|| {
                                started.set(true);
                                placed.store(true, Ordering::SeqCst);
                                out_now.fetch_add(1, Ordering::SeqCst);
                            },
                        );
                        if started.get() {
                            out_now.fetch_sub(1, Ordering::SeqCst);
                            *last_end.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(Instant::now());
                        }
                        // A job of this run ended a moment ago: its slot may still be being freed.
                        let freeing = last_end
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .is_some_and(|t| t.elapsed() < SLOT_RELEASE_GRACE);
                        let wait = matches!(&r, Err(Fail::Environmental(w))
                            if waits_for_slot(w, out_now.load(Ordering::SeqCst), freeing));
                        if wait && waited < tries
                        {
                            waited += 1;
                            if let Some(w) = stop_all() {
                                break Ok(Outcome::Stopped(w));
                            }
                            let t = Instant::now();
                            std::thread::sleep(pause);
                            if matches!(&r, Err(Fail::Environmental(w))
                                if w.starts_with(crate::node_exec::NOT_TAKING))
                            {
                                crate::nodes::poll_now(d, nid);
                            }
                            budget.add_wait(t.elapsed());
                            continue;
                        }
                        break r;
                    };
                    match r {
                        Ok(Outcome::Done(f)) => {
                            if hand_back && crate::node_exec::is_no_result(f.timed_out, &f.output) {
                                halted.store(true, Ordering::SeqCst);
                            }
                            done.lock().unwrap_or_else(|e| e.into_inner()).push((i, f));
                        }
                        Ok(Outcome::Stopped(w)) => {
                            if !abort.swap(true, Ordering::SeqCst) {
                                *stopped.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
                            }
                        }
                        Err(e) => {
                            // The check goes to its next place: say which answer sent it.
                            if let Fail::Environmental(why) = &e {
                                let lost_after = d.nodes.cfg(&d.cfg.config_dir).lost_after_polls;
                                let state = d.nodes.view(nid).map_or_else(
                                    || "not polled".to_string(),
                                    |v| crate::nodes::state_of(&v, lost_after).text(),
                                );
                                tracing::info!(job = %job.id, node = %nid, state = %state, "a shard falls back: {why}");
                            }
                            if !abort.swap(true, Ordering::SeqCst) {
                                *failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
                            }
                        }
                    }
                }
            });
        }
        drop(tx);
        // Progress is told whole lines, one job's at a time.
        let mut bufs: Vec<Vec<u8>> = vec![vec![]; jobs.len()];
        let mut off = 0u64;
        while let Ok((i, b)) = rx.recv() {
            bufs[i].extend_from_slice(&b);
            if let Some(end) = bufs[i].iter().rposition(|c| *c == b'\n') {
                let whole: Vec<u8> = bufs[i].drain(..=end).collect();
                live(off, &whole);
                off += whole.len() as u64;
            }
        }
        for b in bufs.iter().filter(|b| !b.is_empty()) {
            live(off, b);
            off += b.len() as u64;
        }
    });
    if let Some(w) = stopped.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Ok(SplitRun {
            outcome: Outcome::Stopped(w),
            unstarted: vec![],
        });
    }
    let shard_of = |i: usize| jobs[i].only.first().copied().unwrap_or(i as u32 + 1);
    let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
    done.sort_by_key(|(i, _)| *i);
    let mut late_now: Vec<u32> = late
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|i| shard_of(*i))
        .collect();
    late_now.sort_unstable();
    let mut extra_line: Option<String> = None;
    let mut handed: Option<Vec<u32>> = None;
    if let Some(e) = failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
        match &e {
            Fail::Environmental(why) if hand_back && !done.is_empty() => {
                // Keep what finished; the rest (failed, cut by the abort, never started) goes
                // to the other host.
                let all: Vec<u32> = (0..jobs.len()).map(shard_of).collect();
                let finished: Vec<u32> = done.iter().map(|(i, _)| shard_of(*i)).collect();
                let rest = hand_over(&all, &finished, &late_now);
                extra_line = Some(format!(
                    "shards {rest:?} failed on {nid} ({why}); they ran on GitHub\n"
                ));
                handed = Some(rest);
            }
            _ => return Err(e),
        }
    }
    let mut unstarted: Vec<u32> = unstarted
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .map(shard_of)
        .collect();
    unstarted.sort_unstable();
    if let Some(rest) = handed {
        unstarted = rest;
    }
    let mut late: Vec<u32> = late
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .map(shard_of)
        .collect();
    late.sort_unstable();
    // Parts are numbered by the job's place in `jobs`; the shard is what the answer names.
    let mut f = merge(done, width);
    for p in &mut f.parts {
        p.shard = shard_of(p.shard as usize - 1);
    }
    f.parts.sort_by_key(|p| p.shard);
    mark_not_run(&mut f, &late);
    if let Some(l) = extra_line {
        if !f.output.is_empty() && !f.output.ends_with('\n') {
            f.output.push('\n');
        }
        f.output.push_str(&l);
    }
    Ok(SplitRun {
        outcome: Outcome::Done(f),
        unstarted,
    })
}

/// The shards to give to another host after a node part failed: every shard that is neither
/// finished nor late, sorted.
pub fn hand_over(all: &[u32], done: &[u32], late: &[u32]) -> Vec<u32> {
    let mut v: Vec<u32> = all
        .iter()
        .copied()
        .filter(|s| !done.contains(s) && !late.contains(s))
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// What a node's jobs gave: their merged result, and the shards it did not start.
pub struct SplitRun {
    pub outcome: Outcome,
    pub unstarted: Vec<u32>,
}

/// Shards that were not run because the check's time had ended: the result is timed out, with a
/// line saying which.
pub fn mark_not_run(f: &mut Finished, shards: &[u32]) {
    if shards.is_empty() {
        return;
    }
    f.timed_out = true;
    if f.code == 0 && f.signal == 0 {
        f.code = 1;
    }
    f.missing.extend_from_slice(shards);
    f.missing.sort_unstable();
    f.missing.dedup();
    if !f.output.is_empty() && !f.output.ends_with('\n') {
        f.output.push('\n');
    }
    f.output.push_str(&format!(
        "shards {shards:?} not run: the check's time limit ended before they could start\n"
    ));
    // Every shard that ran passed and no test failed: only the time ran out (#3848).
    if !f.parts.is_empty()
        && f.parts.iter().all(|p| p.code == 0 && p.signal == 0)
        && crate::rerun::failing_names(&f.output).is_empty()
    {
        f.output.push_str(ONLY_TIME_RAN_OUT);
        f.output.push('\n');
    }
}

/// The line of a split run that was cut between shards with nothing failed: no result (#3848).
pub const ONLY_TIME_RAN_OUT: &str = "mason-share: only time ran out, no result";

/// Whether this output carries [`ONLY_TIME_RAN_OUT`].
pub fn only_time_ran_out(output: &str) -> bool {
    output.lines().any(|l| l == ONLY_TIME_RAN_OUT)
}

/// The shards of a share job's output that finished by themselves: they printed their end line,
/// and not as killed by a signal.
pub fn finished_shards(output: &str) -> Vec<u32> {
    output
        .lines()
        .filter_map(|l| {
            let rest = l.trim_end().strip_prefix("mason-share: shard ")?;
            let mut w = rest.split_whitespace();
            let n = w.next()?.parse::<u32>().ok()?;
            let code = (w.next()? == "end")
                .then(|| w.next())??
                .parse::<i32>()
                .ok()?;
            (code < 128).then_some(n)
        })
        .collect()
}

/// A share job of `shards` (its parts in `f.parts`) that was cut at the time limit (#3848). When
/// some shard finished by itself, the others are given back: their parts are dropped (a cut
/// shard proves nothing) and they are returned to run elsewhere. A cut shard that already named
/// a failing test keeps its red and is not run again. With nothing finished, the shards that
/// never began are only marked not run: one shard had the whole limit and did not end.
fn give_back(f: &mut Finished, shards: &[u32]) -> Vec<u32> {
    let done = finished_shards(&f.output);
    let parts = std::mem::take(&mut f.parts);
    if done.is_empty() {
        let late: Vec<u32> = shards
            .iter()
            .copied()
            .filter(|s| !parts.iter().any(|p| p.shard == *s))
            .collect();
        f.parts = parts;
        mark_not_run(f, &late);
        return vec![];
    }
    let (kept, cut): (Vec<Part>, Vec<Part>) = parts.into_iter().partition(|p| {
        done.contains(&p.shard) || !crate::rerun::failing_names(&p.output).is_empty()
    });
    drop(cut);
    let back: Vec<u32> = shards
        .iter()
        .copied()
        .filter(|s| !kept.iter().any(|p| p.shard == *s))
        .collect();
    f.timed_out = kept.iter().any(|p| !done.contains(&p.shard));
    (f.code, f.signal, f.output) = crate::shards::merge(&kept);
    f.parts = kept;
    back
}

/// A node's share when no other host may take shards (#3848): [`run_node_share`], and a new node
/// job for what a cut job gave back, until nothing is left. Each job that gives shards back has
/// finished at least one, so this ends.
pub fn run_node_alone(
    host: &str,
    jobs: &[RunSpec],
    width: usize,
    total: u32,
    shard_command: &str,
    budget: &Budget,
    exec: &Exec<'_>,
) -> Result<SplitRun, Fail> {
    let mut run = run_node_share(jobs, width, total, shard_command, budget, exec)?;
    let mut runs: Vec<HostRun> = vec![];
    let mut shards: Vec<u32> = jobs
        .iter()
        .filter_map(|j| j.only.first().copied())
        .collect();
    loop {
        let back = std::mem::take(&mut run.unstarted);
        let f = match run.outcome {
            Outcome::Done(f) => f,
            outcome => {
                return Ok(SplitRun {
                    outcome,
                    unstarted: vec![],
                })
            }
        };
        if back.is_empty() && runs.is_empty() {
            return Ok(SplitRun {
                outcome: Outcome::Done(f),
                unstarted: vec![],
            });
        }
        runs.push(HostRun {
            host: host.to_string(),
            shards: std::mem::replace(&mut shards, back.clone()),
            f,
        });
        if back.is_empty() {
            break;
        }
        let rest: Vec<RunSpec> = jobs
            .iter()
            .filter(|j| j.only.first().is_some_and(|n| back.contains(n)))
            .cloned()
            .collect();
        run = run_node_share(&rest, width, total, shard_command, budget, exec)?;
    }
    let not_run = not_run(&runs);
    Ok(SplitRun {
        outcome: Outcome::Done(merge_hosts(runs, &not_run)),
        unstarted: vec![],
    })
}

// ---- a node's share built once (decision 2925) ---------------------------------------------

/// The line a node job prints when its build is over and the first shard's tests start. The
/// check's limit counts from it ([`Budget::tests_started`]).
pub const TESTS_START: &str = "mason-share: tests start";

/// Where the node's shared build is kept for shards that run in different slots: a directory of
/// the node, named by the run. The build job prunes what is older than a day.
const SHARED_ROOT: &str = "${MASON_NODE_PREBUILT_ROOT:-$HOME/.cache/mason-prebuilt}";

/// Whether a suite's shard command can build once: only `scripts/test-shard.py` takes a
/// manifest (`MASON_EMIT_MANIFEST`) and a prebuilt directory (`MASON_PREBUILT`).
pub fn builds_once(shard_command: &str) -> bool {
    shard_command.contains("test-shard.py")
}

/// What a node's build may take, on top of the check's limit, from what the last build of the
/// suite took there: twice that, between 5 and 40 minutes; 20 minutes with no record.
pub fn build_allowance(recorded: Option<Duration>) -> Duration {
    match recorded {
        Some(r) => (r * 2).clamp(Duration::from_secs(300), Duration::from_secs(2400)),
        None => Duration::from_secs(1200),
    }
}

/// `shard_command` with `MASON_EMIT_MANIFEST` set: it builds, copies the executables to `dir`
/// and exits.
fn emit_command(shard_command: &str, dir: &str) -> String {
    format!("MASON_EMIT_MANIFEST=\"{dir}\" {shard_command}")
}

/// One job's command that runs shards `shards` of `total` in turn from the build in `dir`, each
/// between marker lines [`parts_of`] reads.
fn loop_command(shard_command: &str, shards: &[u32], total: u32, dir: &str) -> String {
    let list: Vec<String> = shards.iter().map(u32::to_string).collect();
    format!(
        "rc=0\necho '{TESTS_START}'\nfor k in {}; do\n  echo \"mason-share: shard $k begin\"\n  \
         ( MASON_SHARD=$k MASON_SHARDS={total} MASON_PREBUILT=\"{dir}\" {shard_command} )\n  \
         c=$?\n  echo \"mason-share: shard $k end $c\"\n  [ $c -eq 0 ] || rc=1\ndone\nexit $rc\n",
        list.join(" ")
    )
}

/// The shards' results out of the output of a job made by [`run_node_share`]: one part for each
/// shard that began, with its own output and exit status (a shard that did not end has code 1).
pub fn parts_of(output: &str) -> Vec<Part> {
    let mut parts: Vec<Part> = vec![];
    let mut open: Option<usize> = None;
    for line in output.split_inclusive('\n') {
        let t = line.trim_end();
        if let Some(rest) = t.strip_prefix("mason-share: shard ") {
            let mut w = rest.split_whitespace();
            if let (Some(n), Some(what)) = (w.next().and_then(|n| n.parse::<u32>().ok()), w.next())
            {
                match what {
                    "begin" => {
                        parts.push(Part {
                            shard: n,
                            listed: 0,
                            code: 1,
                            signal: 0,
                            output: String::new(),
                            run_s: 0,
                            build_s: 0,
                        });
                        open = Some(parts.len() - 1);
                        continue;
                    }
                    "end" => {
                        if let (Some(i), Some(c)) =
                            (open.take(), w.next().and_then(|c| c.parse::<i32>().ok()))
                        {
                            parts[i].code = c;
                        }
                        continue;
                    }
                    _ => {}
                }
            }
        }
        if t == TESTS_START {
            continue;
        }
        if let Some(i) = open {
            parts[i].output.push_str(line);
        }
    }
    parts
}

/// What runs jobs on the node: [`execute_split`], or a fake.
pub type Exec<'a> = dyn Fn(&[RunSpec], usize) -> Result<SplitRun, Fail> + 'a;

/// A node's share of a split check (`mine`: its shard jobs from [`split`]) as builds-once work
/// (decision 2925), run through `exec` (the real one is [`execute_split`]):
///
/// - with room for one job (`width` 1) the whole share is one job in one slot: it builds once,
///   then runs each shard from that build and reports each between markers;
/// - with room for more, one job builds once into a directory of the node and the shards run as
///   jobs from it, so no shard builds;
/// - a share of one shard, or a command that is not `test-shard.py`, runs as it did.
///
/// The build has its own allowance in `budget`: the tests' limit counts from when they start.
pub fn run_node_share(
    mine: &[RunSpec],
    width: usize,
    total: u32,
    shard_command: &str,
    budget: &Budget,
    exec: &Exec<'_>,
) -> Result<SplitRun, Fail> {
    if mine.len() < 2 || !builds_once(shard_command) {
        return exec(mine, width);
    }
    let shards: Vec<u32> = mine
        .iter()
        .enumerate()
        .map(|(i, j)| j.only.first().copied().unwrap_or(i as u32 + 1))
        .collect();
    let prefix = mine[0]
        .id
        .rsplit_once("-j")
        .map_or(mine[0].id.as_str(), |(p, _)| p)
        .to_string();
    let allowance = budget.build_allowance();
    if width <= 1 {
        let dir = "$PWD/.mason/prebuilt";
        let mut job = mine[0].clone();
        job.id = format!("{prefix}-s{}", shards[0]);
        job.only = shards.clone();
        job.build = Some(emit_command(shard_command, dir));
        job.command = loop_command(shard_command, &shards, total, dir);
        job.limit += allowance;
        let mut run = exec(&[job], 1)?;
        if let Outcome::Done(f) = &mut run.outcome {
            let parts = parts_of(&f.output);
            if !parts.is_empty() {
                if f.code == 0 && parts.iter().any(|p| p.code != 0) {
                    f.code = 1;
                }
                f.parts = parts;
                f.ran_on = format!("{}; built once", f.ran_on);
                if f.timed_out {
                    let back = give_back(f, &shards);
                    if !back.is_empty() {
                        budget.renew();
                        run.unstarted.extend(back);
                    }
                }
            }
        }
        return Ok(run);
    }
    let dir = format!("{SHARED_ROOT}/{prefix}");
    let mut build = mine[0].clone();
    build.id = format!("{prefix}-b{}", shards[0]);
    build.build = None;
    build.command = format!(
        "find \"{SHARED_ROOT}\" -mindepth 1 -maxdepth 1 -mtime +1 -exec rm -rf {{}} + 2>/dev/null; {}",
        emit_command(shard_command, &dir)
    );
    build.limit += allowance;
    let built = exec(&[build], 1)?;
    match built.outcome {
        Outcome::Done(f) if f.code == 0 && f.signal == 0 && !f.timed_out => {
            budget.tests_started();
        }
        // A build that did not finish is the whole share's result: no shard ran.
        Outcome::Done(mut f) => {
            f.parts = vec![];
            return Ok(SplitRun {
                outcome: Outcome::Done(f),
                unstarted: vec![],
            });
        }
        other => {
            return Ok(SplitRun {
                outcome: other,
                unstarted: vec![],
            })
        }
    }
    let jobs: Vec<RunSpec> = mine
        .iter()
        .map(|j| {
            let mut j = j.clone();
            j.command = format!("MASON_PREBUILT=\"{dir}\" {shard_command}");
            j
        })
        .collect();
    exec(&jobs, width)
}

// ---- passes kept by the coordinator (#1252) ------------------------------------------------

/// The directory under the task's cache where passes of runs off this Mac are kept.
const KEPT: &str = "exit-scripts-pass-remote";

/// The lines a runner prints for each pass, which the coordinator reads and removes.
const KEY_LINE: &str = "MASON-EXIT-KEY ";

fn is_key(k: &str) -> bool {
    k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The environment of a run's `exit-scripts` job that lets a runner skip what already passed:
/// only for an agent's check (`MASON_EXIT_CACHE=1`) with a task cache directory, in a suite named
/// `exit-scripts`. `tree` is the key of the tree it is sent. Empty when nothing is kept.
pub fn kept_env(env: &[(String, String)], suite: &str, tree: &str) -> Vec<(String, String)> {
    let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    if get("MASON_EXIT_CACHE") != Some("1") || suite != "exit-scripts" || tree.is_empty() {
        return vec![];
    }
    let Some(cache) = get("MASON_TASK_CACHE").filter(|c| Path::new(c).is_dir()) else {
        return vec![];
    };
    let mut keys: Vec<String> = std::fs::read_dir(Path::new(cache).join(KEPT))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|k| is_key(k))
        .collect();
    keys.sort();
    vec![
        ("MASON_EXIT_TREE_KEY".into(), tree.to_string()),
        ("MASON_EXIT_PASSES".into(), keys.join(" ")),
    ]
}

/// Keep the passes a run reported (its `MASON-EXIT-KEY` lines) under the task's cache, and give
/// the output back without those lines. Output of a run that sent no `MASON_EXIT_TREE_KEY` is
/// returned as it is.
pub fn keep_passes(env: &[(String, String)], sent: &[(String, String)], output: &str) -> String {
    if !sent.iter().any(|(k, _)| k == "MASON_EXIT_TREE_KEY") {
        return output.to_string();
    }
    let cache = env
        .iter()
        .find(|(k, _)| k == "MASON_TASK_CACHE")
        .map(|(_, v)| Path::new(v).join(KEPT));
    let mut out = String::with_capacity(output.len());
    for line in output.split_inclusive('\n') {
        match line.trim_end().strip_prefix(KEY_LINE) {
            Some(k) => {
                if let (Some(dir), true) = (cache.as_ref(), is_key(k.trim())) {
                    let _ = std::fs::create_dir_all(dir);
                    let _ = std::fs::write(dir.join(k.trim()), b"");
                }
            }
            None => out.push_str(line),
        }
    }
    out
}

/// A line for a result in which exit scripts were `not run: out of time`: how many ran, how long
/// the run took, how many ways it was split, and whether a rerun goes on from kept passes, so an
/// agent does not rerun blindly. `None` when every selected script was run.
pub fn out_of_time_note(
    output: &str,
    secs: u64,
    ways: u32,
    wanted: u32,
    kept: bool,
) -> Option<String> {
    let (mut ran, mut cached, mut not_run) = (0u32, 0u32, 0u32);
    for l in output.lines() {
        if l.starts_with("FAIL ") && l.contains("(not run: out of time") {
            not_run += 1;
        } else if l.starts_with("PASS ") && l.ends_with("(cached)") {
            cached += 1;
        } else if (l.starts_with("PASS ") && !l.starts_with("PASS none")) || l.starts_with("FAIL ")
        {
            ran += 1;
        }
    }
    if not_run == 0 {
        return None;
    }
    let split = match (ways, wanted) {
        (w, n) if n > 1 && w < n => {
            format!("split {w} ways, fewer than the {n} the suite asks for")
        }
        (w, _) if w > 1 => format!("split {w} ways"),
        _ => "not split".to_string(),
    };
    let advice = match (kept, ran) {
        (true, 0) => "no script finished in the time given, so another run starts at the same place: do not run it again unchanged",
        (true, _) => "run the check again: the scripts that passed are kept and it goes on with the rest",
        (false, _) => "the passes of this run are not kept, so another run starts again from the first script",
    };
    Some(format!(
        "exit-scripts ran out of time: {ran} ran and {cached} were already passed, {not_run} not run, in {} min, {split}; {advice}",
        secs.div_ceil(60)
    ))
}

#[cfg(test)]
mod tests {
    /// Which refusals a split run waits out between its shards (#3955).
    #[test]
    fn a_job_no_node_took_waits_for_the_node_of_the_run() {
        use super::waits_for_slot as waits;
        let full = "no node had room, a node is full: node b: all slots busy";
        let away = crate::node_exec::NOT_TAKING;
        assert!(waits(full, 1, false) && waits(full, 0, true));
        assert!(waits(away, 0, true), "just after a shard ended");
        assert!(waits(&format!("{away} (b: lost)"), 0, true));
        // The first job, or long after the last one: the run goes to the next place.
        assert!(!waits(full, 0, false) && !waits(away, 0, false));
        assert!(!waits(away, 1, false));
        assert!(!waits("node b no longer has the job", 1, true));
    }

    #[test]
    fn hand_over_gives_the_unfinished_shards() {
        let all: Vec<u32> = (1..=8).collect();
        assert_eq!(super::hand_over(&all, &[1, 2, 3, 4, 5], &[7]), vec![6, 8]);
        assert!(super::hand_over(&all, &all, &[]).is_empty());
        assert_eq!(super::hand_over(&all, &[], &[7]), vec![1, 2, 3, 4, 5, 6, 8]);
    }

    use super::*;

    fn rs() -> RunSpec {
        crate::remote::spec_for(
            "p",
            "t1-check",
            None,
            "bash all.sh",
            std::time::Duration::from_secs(60),
            &[],
            "node",
            "tree",
        )
    }

    #[test]
    fn a_check_takes_at_most_half_the_slots_and_at_least_one() {
        assert_eq!(width(4, 12, 0), 4);
        assert_eq!(width(8, 12, 0), 6);
        assert_eq!(width(8, 12, 10), 2);
        assert_eq!(width(4, 12, 12), 1);
        assert_eq!(width(4, 1, 0), 1);
        assert_eq!(width(1, 12, 0), 1);
    }

    #[test]
    fn each_shard_is_one_job_with_its_own_number() {
        let jobs = split(&rs(), 3, "bash shard.sh", vec![], false);
        assert_eq!(jobs.len(), 3);
        for (i, j) in jobs.iter().enumerate() {
            let n = (i + 1).to_string();
            assert_eq!(j.command, "bash shard.sh");
            assert_eq!(j.only, vec![i as u32 + 1]);
            assert!(j.env.contains(&("MASON_SHARD".into(), n)));
            assert!(j.env.contains(&("MASON_SHARDS".into(), "3".into())));
        }
        let ids: std::collections::BTreeSet<_> = jobs.iter().map(|j| j.id.clone()).collect();
        assert_eq!(ids.len(), 3);
    }

    fn fin(code: i32, out: &str) -> Finished {
        Finished {
            code,
            signal: 0,
            output: out.into(),
            timed_out: false,
            stop: None,
            ran_ms: Some(2000),
            phase: None,
            run_s: None,
            timeout_min: None,
            platform: None,
            ran_on: "ran on node b".into(),
            parts: vec![],
            missing: vec![],
        }
    }

    #[test]
    fn one_red_job_makes_the_merge_red_and_keeps_every_script() {
        let m = merge(
            vec![
                (1, fin(1, "FAIL s2\n")),
                (0, fin(0, "PASS s1\n")),
                (2, fin(0, "PASS s3")),
            ],
            2,
        );
        assert_eq!(m.code, 1);
        assert_eq!(m.output, "PASS s1\nFAIL s2\nPASS s3\n");
        assert!(m.ran_on.contains("split 3 ways, 2 at a time"));
    }

    #[test]
    fn a_split_check_runs_as_many_shards_at_once_as_it_holds_node_units() {
        // Three units free of the four the width asked for: three shards at once.
        assert_eq!(units_width(4, 3), 3);
        assert_eq!(units_width(4, 1), 1);
        assert_eq!(units_width(4, 9), 4);
        assert_eq!(units_width(4, 0), 1);
    }

    #[test]
    fn the_plan_gives_the_node_its_width_and_github_the_rest() {
        let p = plan(8, 3, Some(100));
        assert_eq!(p.node, vec![1, 2, 3]);
        assert_eq!(p.github, vec![4, 5, 6, 7, 8]);
        // GitHub may not take the suite: the node has every shard, as before.
        let p = plan(8, 3, None);
        assert_eq!(p.node.len(), 8);
        assert!(p.github.is_empty());
        // A node with room for all takes all, with or without GitHub.
        for w in [8, 12] {
            let p = plan(8, w, Some(100));
            assert_eq!(p.node.len(), 8);
            assert!(p.github.is_empty());
        }
        // At least one shard is the node's.
        assert_eq!(plan(4, 0, Some(100)).node, vec![1]);
        // GitHub has room for only some of the rest: the node keeps the others (#2596).
        let p = plan(8, 3, Some(2));
        assert_eq!(p.node, vec![1, 2, 3, 4, 5, 6]);
        assert_eq!(p.github, vec![7, 8]);
        // GitHub full: every shard is the node's.
        let p = plan(8, 3, Some(0));
        assert_eq!(p.node.len(), 8);
        assert!(p.github.is_empty());
    }

    fn part(shard: u32, code: i32, out: &str, run_s: u64) -> Part {
        Part {
            shard,
            listed: 0,
            code,
            signal: 0,
            output: out.into(),
            run_s,
            build_s: 0,
        }
    }

    fn host(name: &str, shards: &[u32], parts: Vec<Part>) -> HostRun {
        let mut f = fin(0, "");
        f.parts = parts;
        HostRun {
            host: name.into(),
            shards: shards.to_vec(),
            f,
        }
    }

    #[test]
    fn two_hosts_merge_in_shard_order_with_the_worst_status_and_say_where_each_ran() {
        let f = merge_hosts(
            vec![
                host(
                    "GitHub",
                    &[2, 4],
                    vec![part(2, 1, "FAIL b\n", 30), part(4, 0, "PASS d\n", 20)],
                ),
                host(
                    "node n1",
                    &[1, 3],
                    vec![part(1, 0, "PASS a\n", 10), part(3, 0, "PASS c\n", 12)],
                ),
            ],
            &[],
        );
        assert_eq!(f.code, 1);
        assert_eq!(f.output, "PASS a\nFAIL b\nPASS c\nPASS d\n");
        assert_eq!(
            f.ran_on,
            "split 4 ways: shard 1 on node n1, 10 s; shard 2 on GitHub, 30 s; shard 3 on node n1, 12 s; shard 4 on GitHub, 20 s"
        );
        assert!(!f.timed_out);
    }

    #[test]
    fn shards_never_started_make_the_merge_timed_out_and_are_named() {
        let f = merge_hosts(
            vec![host("node n1", &[1], vec![part(1, 0, "PASS a\n", 1)])],
            &[2, 3],
        );
        assert!(f.timed_out);
        assert_eq!(f.code, 1);
        assert!(f.output.contains("shards [2, 3] not run"));
        assert!(f.ran_on.starts_with("split 3 ways"));
    }

    #[test]
    fn the_budget_runs_out_and_a_wait_extends_it() {
        let b = Budget::new(Duration::from_secs(0));
        assert!(b.remaining().is_zero());
        b.add_wait(Duration::from_secs(3600));
        assert!(!b.remaining().is_zero());
    }

    #[test]
    fn passes_are_kept_from_the_output_and_sent_back_with_the_next_run() {
        let cache = tempfile::tempdir().unwrap();
        let key = "a".repeat(64);
        let env = vec![
            ("MASON_EXIT_CACHE".to_string(), "1".to_string()),
            (
                "MASON_TASK_CACHE".to_string(),
                cache.path().to_string_lossy().into_owned(),
            ),
        ];
        let first = kept_env(&env, "exit-scripts", "tree1");
        assert_eq!(first.len(), 2);
        assert_eq!(first[1].1, "");
        let text = format!("PASS s1\n{KEY_LINE}{key}\nMASON-EXIT-KEY ../escape\nFAIL s2\n");
        let shown = keep_passes(&env, &first, &text);
        assert_eq!(shown, "PASS s1\nFAIL s2\n");
        let second = kept_env(&env, "exit-scripts", "tree1");
        assert_eq!(second[1].1, key);
        // A test step or a landing run has no MASON_EXIT_CACHE: nothing is kept or sent.
        assert!(kept_env(&env[1..], "exit-scripts", "tree1").is_empty());
        assert!(kept_env(&env, "exit-scripts-landing", "tree1").is_empty());
        assert_eq!(keep_passes(&env[1..], &[], &text), text);
    }

    #[test]
    fn a_run_out_of_time_says_what_ran_and_whether_a_rerun_helps() {
        let out = "PASS s1\nPASS s2 (cached)\nFAIL s3 (not run: out of time; run the check again to continue)\n";
        let n = out_of_time_note(out, 5400, 4, 4, true).unwrap();
        assert!(
            n.contains("1 ran and 1 were already passed, 1 not run, in 90 min, split 4 ways"),
            "{n}"
        );
        assert!(n.contains("kept"));
        let none = "FAIL s3 (not run: out of time; run the check again to continue)\n";
        assert!(out_of_time_note(none, 60, 1, 4, true)
            .unwrap()
            .contains("do not run it again"));
        assert!(out_of_time_note("PASS s1\n", 60, 1, 4, true).is_none());
    }
}
