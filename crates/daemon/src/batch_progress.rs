// SPDX-License-Identifier: GPL-3.0-or-later

//! What a landing batch's runs are doing now, for the batch header and `mason landing` (s1444):
//! each suite in flight with where it runs, what it is doing and how far it is, and when the run
//! last reported anything.
//!
//! Everything is read from what the runs already leave: the members' progress records, the
//! in-flight list ([`crate::running`]), the GitHub and node registry ([`crate::remote_runs`]),
//! node and slot waits. What is written: [`github_beat`] (a GitHub-placed batch suite has no
//! output on this machine, so each answered poll of its run names the step on the members'
//! progress and restarts their quiet clock), and, in the store's `meta` table, how landing runs
//! each batch suite with the total it expects ([`note_run`]) and each test executable's size
//! ([`record_target_counts`]), so a narrowed batch reads "N of ~M" and a count past the whole
//! suite is warned about (#2258). Display only: nothing here decides a verdict.

use crate::daemon::Daemon;
use crate::remote_runs::{Job, Seen};
use crate::running::{Host, Run};
use mason_core::progress::{Change, Progress, Source};
use mason_core::TaskId;
use mason_protocol::BatchSuiteProgress;
use std::sync::Arc;

/// A run that has reported nothing for this long (or for the record's own usual quiet time, if
/// that is longer) counts as stuck.
pub const QUIET_LIMIT_MS: u64 = 10 * 60_000;

/// What a batch's runs say now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Live {
    pub suites: Vec<BatchSuiteProgress>,
    /// When anything was last reported (a sub-count, a message, output or a heartbeat); never
    /// before the phase began.
    pub last_progress_ms: u64,
    /// How long the runs may be quiet before the batch counts as stuck.
    pub limit_ms: u64,
    /// The batch waits for a slot or a node: it is not running, and not stuck.
    pub waiting: Option<String>,
    /// The latest thing seen, for the stuck reason.
    pub last_seen: String,
    /// What a promoting batch is doing about the moving base; `None` in other phases.
    pub promote: Option<Promote>,
    /// Counts that look wrong: a run past the whole suite's size or well past what its
    /// selection should run (#2258). Each raises the batch to `warn`.
    pub warnings: Vec<String>,
}

/// Where a promoting batch is: merging the base in, re-checking after it moved, or pushing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Promote {
    /// "merging", "re-checking" or "pushing".
    pub step: String,
    /// The fold round the batch is in: 0 before the base has moved.
    pub fold: u32,
    /// Newest first: short SHA and subject of the commits the batch is chasing.
    pub commits: Vec<String>,
    /// How many commits moved in all (`commits` is capped).
    pub moved: u32,
    /// Moves that touched a file of the batch, and moves that touched none.
    pub counted: u32,
    pub uncounted: u32,
    /// When this was last written (ms).
    pub at_ms: u64,
}

/// The latest [`Promote`] of each batch that is promoting. Kept short.
static PROMOTE: std::sync::Mutex<Vec<(u64, Promote)>> = std::sync::Mutex::new(Vec::new());

/// Re-check times survive clear_promote so the stuck judge can identify finished
/// stays even when the fold incurred no suite debt. Bound this like PROMOTE.
static FOLD_TIMES: std::sync::Mutex<Vec<(u64, u64)>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn fold_times() -> Vec<(u64, u64)> {
    FOLD_TIMES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Write batch `batch`'s promote state.
pub fn set_promote(batch: u64, p: Promote) {
    if p.step == "re-checking" && p.fold > 0 {
        let mut times = FOLD_TIMES.lock().unwrap_or_else(|e| e.into_inner());
        times.push((batch, p.at_ms));
        let over = times.len().saturating_sub(128);
        times.drain(..over);
    }
    let mut w = PROMOTE.lock().unwrap_or_else(|e| e.into_inner());
    w.retain(|(b, _)| *b != batch);
    w.push((batch, p));
    let over = w.len().saturating_sub(64);
    w.drain(..over);
}

/// Batch `batch`'s promote state, if landing wrote one.
pub fn promote_of(batch: u64) -> Option<Promote> {
    PROMOTE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(b, _)| *b == batch)
        .map(|(_, p)| p.clone())
}

/// Forget batch `batch`'s promote state.
pub fn clear_promote(batch: u64) {
    PROMOTE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(b, _)| *b != batch);
    APPLIED
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(b, _)| *b != batch);
    BEATS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(b, _, _)| *b != batch);
}

/// What landing says about the step a batch is in (#2658): a line of detail, a figure it counts
/// itself (members merged, split runs, CI jobs) and the suites it planned for the step. Display
/// only: no verdict, order or slot decision reads it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StepNote {
    /// The step's id this note is for; a note for a step the batch has left is not shown.
    pub step: String,
    pub detail: String,
    /// `(done, total, unit, approximate)`.
    pub figure: Option<(u64, u64, String, bool)>,
    /// The suites the step runs, with their tier, in run order.
    pub planned: Vec<(String, String)>,
    /// Planned suites seen running at some time; one seen and gone has finished.
    pub seen: std::collections::BTreeSet<String>,
}

static NOTES: std::sync::Mutex<Vec<(u64, StepNote)>> = std::sync::Mutex::new(Vec::new());

fn with_note(batch: u64, step: &str, f: impl FnOnce(&mut StepNote)) {
    let mut w = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    let at = match w.iter().position(|(b, _)| *b == batch) {
        Some(i) => i,
        None => {
            w.push((batch, StepNote::default()));
            let over = w.len().saturating_sub(64);
            w.drain(..over);
            w.len() - 1
        }
    };
    let n = &mut w[at].1;
    if n.step != step {
        *n = StepNote {
            step: step.to_string(),
            ..Default::default()
        };
    }
    f(n);
}

/// Say what batch `batch` is doing in step `step`: a line, and a figure when landing counts one.
pub fn set_note(batch: u64, step: &str, detail: &str, figure: Option<(u64, u64, &str, bool)>) {
    with_note(batch, step, |n| {
        n.detail = detail.to_string();
        n.figure = figure.map(|(d, t, u, a)| (d, t, u.to_string(), a));
    });
}

/// Say the suites step `step` runs, with their tiers. A later call of the same step adds to them.
pub fn plan_suites(batch: u64, step: &str, planned: &[(String, String)]) {
    with_note(batch, step, |n| {
        for p in planned {
            if !n.planned.iter().any(|x| x.0 == p.0) {
                n.planned.push(p.clone());
            }
        }
    });
}

/// Batch `batch` entered step `step`: what was said of an earlier step goes.
pub fn enter_note(batch: u64, step: &str) {
    with_note(batch, step, |_| {});
}

/// Batch `batch`'s note, if landing wrote one.
pub fn note_of(batch: u64) -> Option<StepNote> {
    NOTES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(b, _)| *b == batch)
        .map(|(_, n)| n.clone())
}

/// The suites of the batch's planned step that now run (seen) and the ones among them that have
/// finished: seen once and gone since.
fn observe(batch: u64, live: &[BatchSuiteProgress]) {
    let mut w = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, n)) = w.iter_mut().find(|(b, _)| *b == batch) {
        for s in live {
            if n.planned.iter().any(|p| p.0 == s.name) && s.waiting.is_empty() {
                n.seen.insert(s.name.clone());
            }
        }
    }
}

/// The figure and the waiting words of a step with planned suites, from what runs now: "suite 2
/// of 5", the running suite's tests, and "2 of 5 suites waiting for a node (marmot busy)".
pub fn suites_report(
    note: &StepNote,
    live: &[BatchSuiteProgress],
) -> (mason_protocol::BatchProgress, String, String) {
    let n = note.planned.len() as u64;
    let finished = note
        .planned
        .iter()
        .filter(|p| note.seen.contains(&p.0) && !live.iter().any(|s| s.name == p.0))
        .count() as u64;
    let running: Vec<&BatchSuiteProgress> = live
        .iter()
        .filter(|s| s.waiting.is_empty() && note.planned.iter().any(|p| p.0 == s.name))
        .collect();
    let waiting: Vec<&BatchSuiteProgress> = live
        .iter()
        .filter(|s| !s.waiting.is_empty() && note.planned.iter().any(|p| p.0 == s.name))
        .collect();
    let mut detail = format!("suite {} of {n}", (finished + 1).min(n));
    if let Some(r) = running.first() {
        detail.push_str(&format!(": {}", r.name));
        let c = count_text(r);
        if !c.is_empty() {
            detail.push_str(&format!(", {c}"));
        }
    }
    let wait = match waiting.first() {
        Some(w) => format!("{} of {n} suites waiting for {}", waiting.len(), w.waiting),
        None => String::new(),
    };
    (
        mason_protocol::BatchProgress {
            done: finished,
            total: n,
            unit: "suites".into(),
            approximate: false,
        },
        detail,
        wait,
    )
}

/// The merging step's figure and line from the landing crate's assembly progress (#2658):
/// "member 2 of 3 (#41)", or while a resolver works, "resolving conflicts in #41 (a.rs), up to
/// 60 min". `ids` are the members in merge order.
pub fn merging_note(
    a: &mason_landing::batch::AsmProgress,
    ids: &[u64],
    resolver_minutes: u64,
) -> (u64, u64, String) {
    let (done, total) = (a.done as u64, a.total as u64);
    let detail = match a.running.first() {
        Some((task, files)) => {
            let more = if a.running.len() > 1 {
                format!(" and {} more", a.running.len() - 1)
            } else {
                String::new()
            };
            format!("resolving conflicts in #{task} ({files}){more}, up to {resolver_minutes} min")
        }
        None => {
            let k = (done + 1).min(total.max(1));
            match ids.get(done as usize) {
                Some(id) => format!("member {k} of {total} (#{id})"),
                None => format!("member {k} of {total}"),
            }
        }
    };
    (done, total, detail)
}

/// "waiting for batch #7 (step suites)": what a stacked batch waits on (#2658).
pub fn ahead_text(ahead: u64, step: Option<&str>) -> String {
    match step {
        Some(name) => format!("waiting for batch #{ahead} (step {name})"),
        None => format!("waiting for batch #{ahead}"),
    }
}

/// What landing says of a batch's rounds (#2658).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rounds {
    /// The most verification rounds the batch may take; 0 when not known.
    pub limit: u32,
    /// A split search has started.
    pub split: bool,
    /// Split runs finished of about this many, in the latest search.
    pub split_done: u64,
    pub split_total: u64,
}

static ROUNDS: std::sync::Mutex<Vec<(u64, Rounds)>> = std::sync::Mutex::new(Vec::new());

fn with_rounds(batch: u64, f: impl FnOnce(&mut Rounds)) {
    let mut w = ROUNDS.lock().unwrap_or_else(|e| e.into_inner());
    let at = match w.iter().position(|r| r.0 == batch) {
        Some(i) => i,
        None => {
            w.push((batch, Rounds::default()));
            let over = w.len().saturating_sub(64);
            w.drain(..over);
            w.len() - 1
        }
    };
    f(&mut w[at].1);
}

/// Batch `batch` starts its first round: nothing recorded under that id is its own. The ids come
/// from one store per daemon and a process can run several daemons, so an earlier daemon's batch
/// of the same id would otherwise read as a split that started here.
pub fn start_rounds(batch: u64) {
    let mut w = ROUNDS.lock().unwrap_or_else(|e| e.into_inner());
    w.retain(|r| r.0 != batch);
}

/// The most verification rounds batch `batch` may take (#2658).
pub fn set_round_limit(batch: u64, limit: u32) {
    with_rounds(batch, |r| r.limit = limit);
}

/// A split search of batch `batch` has started, expecting about `total` runs.
pub fn mark_split(batch: u64, total: u64) {
    with_rounds(batch, |r| {
        r.split = true;
        r.split_done = 0;
        r.split_total = total;
    });
}

/// A split run of batch `batch` finished: `done` runs of about `total`.
pub fn split_run(batch: u64, done: u64, total: u64) {
    with_rounds(batch, |r| {
        r.split_done = done;
        r.split_total = total;
    });
}

/// What landing says of batch `batch`'s rounds.
pub fn rounds_of(batch: u64) -> Rounds {
    ROUNDS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|r| r.0 == batch)
        .map(|r| r.1)
        .unwrap_or_default()
}

pub fn round_limit(batch: u64) -> u32 {
    rounds_of(batch).limit
}

pub fn split_started(batch: u64) -> bool {
    rounds_of(batch).split
}

/// The promote state last written on each batch's members' records ([`promote_tick`]).
static APPLIED: std::sync::Mutex<Vec<(u64, Promote)>> = std::sync::Mutex::new(Vec::new());

/// The last answered GitHub poll of each live batch's runs: what it said
/// (`cargo-workspace on GitHub: step 4 of 7 (cargo test)`) and when (ms). Kept short.
static BEATS: std::sync::Mutex<Vec<(u64, String, u64)>> = std::sync::Mutex::new(Vec::new());

fn note_beat(batch: u64, text: &str, at_ms: u64) {
    let mut w = BEATS.lock().unwrap_or_else(|e| e.into_inner());
    w.retain(|(b, _, _)| *b != batch);
    w.push((batch, text.to_string(), at_ms));
    let over = w.len().saturating_sub(64);
    w.drain(..over);
}

fn beat_of(batch: u64) -> Option<(String, u64)> {
    BEATS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .find(|(b, _, _)| *b == batch)
        .map(|(_, t, at)| (t.clone(), *at))
}

/// What a promoting batch's members say (#2183): the promote's sub-step, and while it re-checks
/// after develop moved, what that run is doing (`beat`, as [`task_beat_message`] words it):
/// `batch: develop moved (2 commits; fold 1); re-checking: cargo-workspace on GitHub: step 4 of
/// 7 (cargo test)`. `pushing` only once the re-check is over. Outside a promote it is the beat
/// alone (`batch: cargo-workspace on GitHub: ...`); `None` when there is nothing to say.
pub fn member_message(promote: Option<&Promote>, beat: Option<&str>) -> Option<String> {
    match promote {
        None => beat.map(|b| format!("batch: {b}")),
        Some(p) if p.step == "pushing" => Some("batch: pushing".into()),
        Some(p) if p.fold > 0 => {
            let mut s = format!("batch: {}", p.short());
            if let Some(b) = beat.filter(|_| p.step == "re-checking") {
                s.push_str(&format!(": {b}"));
            }
            Some(s)
        }
        Some(_) => Some(match beat {
            Some(b) => format!("batch: {b}"),
            None => "batch: merging onto develop".into(),
        }),
    }
}

/// Why a stall may be a promoting batch's doing, for the stall alert's "Likely:" list (#2183):
/// `batch #1348 re-checking after develop moved (GitHub run in progress, last answered 40 s
/// ago)`. `beats` are [`BEATS`]' entries. Pure: the clock is an argument.
pub fn promote_reasons(
    promotes: &[(u64, Promote)],
    beats: &[(u64, String, u64)],
    now_ms: u64,
) -> Vec<String> {
    promotes
        .iter()
        .map(|(batch, p)| {
            let beat = beats
                .iter()
                .find(|(b, _, at)| b == batch && *at >= p.at_ms)
                .map(|(_, _, at)| *at);
            match (p.step.as_str(), p.fold) {
                ("re-checking", f) if f > 0 => match beat {
                    Some(at) => format!(
                        "batch #{batch} re-checking after develop moved (GitHub run in progress, last answered {} ago)",
                        ago(now_ms.saturating_sub(at))
                    ),
                    None => format!(
                        "batch #{batch} re-checking after develop moved (for {}; no GitHub poll answered yet)",
                        ago(now_ms.saturating_sub(p.at_ms))
                    ),
                },
                ("pushing", _) => format!("batch #{batch} pushing"),
                (_, f) if f > 0 => {
                    format!("batch #{batch} merging after develop moved (fold {f})")
                }
                _ => format!("batch #{batch} merging onto develop"),
            }
        })
        .collect()
}

fn ago(ms: u64) -> String {
    if ms < 120_000 {
        format!("{} s", ms / 1000)
    } else {
        format!("{} min", ms / 60_000)
    }
}

/// [`promote_reasons`] of the batches promoting now.
pub fn stall_reasons(now_ms: u64) -> Vec<String> {
    let promotes = PROMOTE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let beats = BEATS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    promote_reasons(&promotes, &beats, now_ms)
}

/// The live records of batch `batch`'s members still in it (not landed early, not parked); empty
/// when it is not a running batch.
fn member_runs(d: &Daemon, batch: u64) -> Vec<mason_core::StepRunId> {
    let Some(row) = d
        .store
        .batches(None, 200)
        .unwrap_or_default()
        .into_iter()
        .find(|b| b.id == batch && b.finished_at.is_none())
    else {
        return vec![];
    };
    let ids = |s: &str| -> Vec<u64> { s.split(',').filter_map(|x| x.parse().ok()).collect() };
    let out: Vec<u64> = ids(&row.landed)
        .into_iter()
        .chain(ids(&row.parked))
        .collect();
    ids(&row.tasks)
        .into_iter()
        .filter(|t| !out.contains(t))
        .flat_map(|t| d.progress_of_task(TaskId(t)))
        .map(|p| mason_core::StepRunId(p.run))
        .collect()
}

/// The running batch whose member's landing record `run` is, if it is one. A batch's suite runs
/// show on its first member's record (the "sink"), which is an open run of that task, so a
/// suite's run cannot tell by its task alone (#2183).
fn batch_of_member(d: &Daemon, run: mason_core::StepRunId) -> Option<u64> {
    // A landing record counts phases; any other step's record is not a batch member's.
    if d.progress_of(run.0).is_none_or(|p| p.unit != "phases") {
        return None;
    }
    let task = d.progress_task_of(run.0)?.0;
    let ids = |s: &str| -> Vec<u64> { s.split(',').filter_map(|x| x.parse().ok()).collect() };
    d.store
        .batches(None, 200)
        .unwrap_or_default()
        .into_iter()
        .find(|b| {
            b.finished_at.is_none()
                && ids(&b.tasks).contains(&task)
                && !ids(&b.landed).contains(&task)
                && !ids(&b.parked).contains(&task)
        })
        .map(|b| b.id)
}

/// Write each promoting batch's sub-step on its members' records when it changed: `re-checking`
/// after develop moved (with the latest answer of the re-check's run, once there is one), then
/// `pushing`. Called from the progress ticker; reads the store only when a promote changed.
pub fn promote_tick(d: &Daemon) {
    let due: Vec<(u64, Promote)> = {
        let promotes = PROMOTE.lock().unwrap_or_else(|e| e.into_inner());
        let mut applied = APPLIED.lock().unwrap_or_else(|e| e.into_inner());
        let mut due = vec![];
        for (batch, p) in promotes.iter() {
            if applied.iter().any(|(b, q)| b == batch && q == p) {
                continue;
            }
            applied.retain(|(b, _)| b != batch);
            applied.push((*batch, p.clone()));
            due.push((*batch, p.clone()));
        }
        let over = applied.len().saturating_sub(64);
        applied.drain(..over);
        due
    };
    for (batch, p) in due {
        let beat = beat_of(batch)
            .filter(|(_, at)| *at >= p.at_ms)
            .map(|(t, _)| t);
        let Some(msg) = member_message(Some(&p), beat.as_deref()) else {
            continue;
        };
        for run in member_runs(d, batch) {
            d.progress_report(run, |r, now| r.set_message(&msg, now));
        }
    }
}

impl Promote {
    /// The sub-step in words: "develop moved (3 commits, 2 touch the batch): abc1234 subject …".
    pub fn words(&self) -> String {
        match self.step.as_str() {
            "pushing" => "pushing".into(),
            "re-checking" | "merging" if self.fold > 0 => {
                let n = self.moved.max(self.commits.len() as u32);
                let mut s = format!(
                    "develop moved ({n} commit{}; fold {}: {} counted, {} not)",
                    if n == 1 { "" } else { "s" },
                    self.fold,
                    self.counted,
                    self.uncounted
                );
                if !self.commits.is_empty() {
                    s.push_str(&format!(": {}", self.commits.join(", ")));
                }
                if self.step == "re-checking" {
                    s.push_str("; re-checking");
                } else {
                    s.push_str("; merging");
                }
                s
            }
            _ => "merging onto develop".into(),
        }
    }

    /// The sub-step in a few words, for a member's progress line: "develop moved (2 commits;
    /// fold 1); re-checking", "pushing", "merging onto develop".
    pub fn short(&self) -> String {
        match self.step.as_str() {
            "pushing" => "pushing".into(),
            "re-checking" | "merging" if self.fold > 0 => {
                let n = self.moved.max(self.commits.len() as u32);
                format!(
                    "develop moved ({n} commit{}; fold {}); {}",
                    if n == 1 { "" } else { "s" },
                    self.fold,
                    self.step
                )
            }
            _ => "merging onto develop".into(),
        }
    }
}

/// What [`assemble`] reads.
pub struct BatchProgressInputs<'a> {
    /// When the batch entered its phase.
    pub entered_ms: u64,
    /// The progress records of the members still in the batch, in member order.
    pub records: &'a [Progress],
    /// The batch's runs in flight.
    pub runs: &'a [Run],
    /// The batch's runs in the GitHub and node registry.
    pub remote: &'a [Seen],
    /// Suites waiting for a node: `(suite, why)`.
    pub node_waits: &'a [(String, String)],
    /// Why a member's request for a slot waits, if one does.
    pub slot_wait: Option<String>,
    /// What the scheduler says of the batch's own waiting requests: `(label, words)` (#2770).
    pub broker_waits: &'a [(String, String)],
    /// What a suite's run is expected to count: the whole suite's size when the batch runs it
    /// whole, the selection's when it runs narrowed, when one is known.
    pub expected: &'a dyn Fn(&str) -> Option<u64>,
    /// The whole suite's usual size, however the batch runs it: a count past it repeats tests.
    pub whole: &'a dyn Fn(&str) -> Option<u64>,
    /// The group each multi-group run is in: `(run id, k, n)`.
    pub groups: &'a [(String, u32, u32)],
    /// What each lint run says it is doing: `(run id, activity)` (see [`LintFeed`]).
    pub lint: &'a [(String, String)],
    /// The project's GitHub web base (empty: not on GitHub, so no link) and the runner pool's
    /// `(used, limit)`, for the link a suite on GitHub carries (#2663).
    pub web_base: &'a str,
    pub pool: (u32, u32),
}

/// How landing runs one suite of a batch: whole, or narrowed to a selection of about
/// `expected` tests (`None`: not known). Kept in the store, so a restart keeps the totals (#2258).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuitePlan {
    pub suite: String,
    pub whole: bool,
    pub expected: Option<u64>,
}

/// The `meta` key of a batch's [`SuitePlan`]s.
fn plan_key(batch: u64) -> String {
    format!("batch_expected:{batch}")
}

/// The batches more than this far behind the one written are forgotten: only live batches are
/// asked.
const PLANS_KEPT: u64 = 500;

fn read_meta(store: &mason_store::Store, key: String) -> Option<String> {
    store
        .read(|c| {
            c.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| {
                r.get::<_, String>(0)
            })
        })
        .ok()
}

/// Landing is about to run the suites of the run `run_id` (`b<batch>-…`) as `plans` say. A suite
/// this run does not name keeps what an earlier run of the batch said.
pub fn note_run(store: &mason_store::Store, run_id: &str, plans: &[SuitePlan]) {
    let Some(batch) = crate::sweep::parse_batch_host_id(run_id) else {
        return;
    };
    let mut all = plans_of(store, batch);
    all.retain(|p| !plans.iter().any(|n| n.suite == p.suite));
    all.extend(plans.iter().cloned());
    let value: String = all
        .iter()
        .map(|p| {
            format!(
                "{}\t{}\t{}\n",
                p.suite,
                u8::from(p.whole),
                p.expected.map_or("-".to_string(), |n| n.to_string())
            )
        })
        .collect();
    let (key, floor) = (plan_key(batch), batch.saturating_sub(PLANS_KEPT));
    let _ = store.write(move |c| {
        c.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
            [key, value],
        )?;
        c.execute(
            "DELETE FROM meta WHERE key LIKE 'batch_expected:%' \
             AND CAST(substr(key, 16) AS INTEGER) < ?1",
            [floor as i64],
        )
        .map(|_| ())
    });
}

/// What landing said of `batch`'s suites, from the store. Nothing said: empty.
pub fn plans_of(store: &mason_store::Store, batch: u64) -> Vec<SuitePlan> {
    let Some(v) = read_meta(store, plan_key(batch)) else {
        return vec![];
    };
    v.lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            let suite = f.next()?.to_string();
            let whole = f.next()? == "1";
            let expected = f.next()?.parse().ok();
            Some(SuitePlan {
                suite,
                whole,
                expected,
            })
        })
        .collect()
}

/// The `meta` key of a suite's recorded per-target test counts.
fn counts_key(project: &str, suite: &str) -> String {
    format!("target_tests:{project}:{suite}")
}

/// Record how many tests each executable of a finished cargo run holds (#2258), over what was
/// recorded before: what a narrowed batch's expected total is summed from.
pub fn record_target_counts(
    store: &mason_store::Store,
    project: &str,
    suite: &str,
    counts: &[(String, u64)],
) {
    if counts.is_empty() {
        return;
    }
    let mut all = target_counts(store, project, suite);
    for (k, n) in counts {
        all.insert(k.clone(), *n);
    }
    let value: String = all.iter().map(|(k, n)| format!("{k}\t{n}\n")).collect();
    let key = counts_key(project, suite);
    let _ = store.write(move |c| {
        c.execute(
            "INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)",
            [key, value],
        )
        .map(|_| ())
    });
}

/// The recorded test count of each executable of a suite.
pub fn target_counts(
    store: &mason_store::Store,
    project: &str,
    suite: &str,
) -> std::collections::BTreeMap<String, u64> {
    read_meta(store, counts_key(project, suite))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (k, n) = l.split_once('\t')?;
            Some((k.to_string(), n.parse().ok()?))
        })
        .collect()
}

/// About how many tests a narrowed batch run of `suite` executes: see
/// [`crate::targettimes::expected_tests`].
pub fn narrowed_expected(
    store: &mason_store::Store,
    project: &str,
    suite: &str,
    groups: &[String],
) -> Option<u64> {
    if groups.is_empty() {
        return None;
    }
    let counts = target_counts(store, project, suite);
    let names: Vec<String> = store
        .test_medians(project, suite, None)
        .map(|m| m.into_keys().collect())
        .unwrap_or_default();
    crate::targettimes::expected_tests(groups, &counts, &names)
}

/// The groups a narrowed command runs one after another (`mason_narrow_rc=0; ( … ) || …`).
pub fn group_total(cmd: &str) -> u32 {
    cmd.matches(") || mason_narrow_rc=1;").count() as u32
}

/// Which group of a multi-group batch command is running, from its output: each group is one
/// `cargo test`, and each prints one `Finished … target(s) in …` line before it runs. Display
/// only.
#[derive(Debug)]
pub struct GroupFeed {
    id: String,
    total: u32,
    started: u32,
    tail: Vec<u8>,
}

/// The group each batch run is in, by run id: `(id, k, n)`. Kept short. A local run reads its
/// log again from the start after a restart, so this needs no store.
static GROUPS: std::sync::Mutex<Vec<(String, u32, u32)>> = std::sync::Mutex::new(Vec::new());

impl GroupFeed {
    /// A feed for the batch run `id` running `cmd`; `None` for any other run, or a command of
    /// one group.
    pub fn new(id: &str, cmd: &str) -> Option<GroupFeed> {
        crate::sweep::parse_batch_host_id(id)?;
        let total = group_total(cmd);
        (total > 1).then(|| GroupFeed {
            id: id.to_string(),
            total,
            started: 0,
            tail: vec![],
        })
    }

    /// Is `line` cargo's line that ends a build and starts the run?
    fn starts_group(line: &str) -> bool {
        line.contains("Finished") && line.contains("target(s) in")
    }

    /// The group running after `bytes` more output: `(k, n)`, `k` 0 before the first.
    pub fn feed(&mut self, bytes: &[u8]) -> (u32, u32) {
        self.tail.extend_from_slice(bytes);
        let before = self.started;
        while let Some(i) = self.tail.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.tail.drain(..=i).collect();
            if Self::starts_group(&String::from_utf8_lossy(&line)) {
                self.started = (self.started + 1).min(self.total);
            }
        }
        // A long line with no newline yet is kept only as far as the check needs.
        if self.tail.len() > 4096 {
            let over = self.tail.len() - 4096;
            self.tail.drain(..over);
        }
        if self.started != before {
            let mut g = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
            g.retain(|(id, _, _)| *id != self.id);
            g.push((self.id.clone(), self.started, self.total));
            let over = g.len().saturating_sub(64);
            g.drain(..over);
        }
        (self.started, self.total)
    }
}

/// Which check of the lint suite runs, and how far clippy is, read from its output: the suite
/// prints `lint step K of N: name` before each check, and cargo writes `Building [==>] 120/253:
/// crate` lines (`CARGO_TERM_PROGRESS_WHEN=always`), `\r`-separated. Display only: the verdict
/// is the suite's own `pass_regex`/`fail_regex`.
pub type LintStep = (u32, u32, String, Option<(u32, u32)>);

/// The last marker of `log` and the last cargo progress line after it, or `None` before the
/// first marker. Pure; a log that ends mid-line is read as far as it goes.
pub fn lint_progress(log: &str) -> Option<LintStep> {
    let mut step: Option<(u32, u32, String)> = None;
    let mut units: Option<(u32, u32)> = None;
    for line in log.split(['\n', '\r']) {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("lint step ") {
            let parsed = rest.split_once(": ").and_then(|(kn, name)| {
                let (k, n) = kn.split_once(" of ")?;
                Some((k.parse().ok()?, n.parse().ok()?, name.trim().to_string()))
            });
            if parsed.is_some() {
                step = parsed;
                units = None;
            }
        } else if line.contains("Building") {
            let found = line.split_whitespace().find_map(|t| {
                let (a, b) = t.strip_suffix(':')?.split_once('/')?;
                let (a, b) = (a.parse::<u32>().ok()?, b.parse::<u32>().ok()?);
                (b > 0 && a <= b).then_some((a, b))
            });
            if found.is_some() {
                units = found;
            }
        }
    }
    step.map(|(k, n, name)| (k, n, name, units))
}

/// `step 6 of 7 (clippy), 120 of 253 crates`.
pub fn lint_activity(s: &LintStep) -> String {
    match s.3 {
        Some((a, b)) => format!("step {} of {} ({}), {a} of {b} crates", s.0, s.1, s.2),
        None => format!("step {} of {} ({})", s.0, s.1, s.2),
    }
}

/// The activity of each lint run, by run id. Kept short; a local run reads its log again from
/// the start after a restart.
static LINTS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// A feed for a lint run's output (display only).
#[derive(Debug)]
pub struct LintFeed {
    id: String,
    tail: Vec<u8>,
    last: String,
}

impl LintFeed {
    /// A feed for the batch run `id` running `cmd`; `None` for any other run.
    pub fn new(id: &str, cmd: &str) -> Option<LintFeed> {
        crate::sweep::parse_batch_host_id(id)?;
        (suite_of(id) == "lint" && cmd.contains("lint step 1 of")).then(|| LintFeed {
            id: id.to_string(),
            tail: vec![],
            last: String::new(),
        })
    }

    /// The activity after `bytes` more output.
    pub fn feed(&mut self, bytes: &[u8]) {
        self.tail.extend_from_slice(bytes);
        const KEEP: usize = 16 * 1024;
        if self.tail.len() > KEEP {
            let over = self.tail.len() - KEEP;
            self.tail.drain(..over);
        }
        let Some(step) = lint_progress(&String::from_utf8_lossy(&self.tail)) else {
            return;
        };
        let now = lint_activity(&step);
        if now != self.last {
            let mut g = LINTS.lock().unwrap_or_else(|e| e.into_inner());
            g.retain(|(id, _)| *id != self.id);
            g.push((self.id.clone(), now.clone()));
            let over = g.len().saturating_sub(64);
            g.drain(..over);
            self.last = now;
        }
    }
}

fn lints_with_prefix(prefix: &str) -> Vec<(String, String)> {
    LINTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(id, _)| id.starts_with(prefix))
        .cloned()
        .collect()
}

/// The groups of the runs whose id starts with `prefix`.
fn groups_with_prefix(prefix: &str) -> Vec<(String, u32, u32)> {
    GROUPS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(id, _, _)| id.starts_with(prefix))
        .cloned()
        .collect()
}

/// A count this far over its expected total (a tenth, and at least this many) is worth saying.
const OVER_MIN: u64 = 20;

fn over_expected(done: u64, expected: u64) -> bool {
    done > expected.saturating_add((expected / 10).max(OVER_MIN))
}

/// `1212` -> `1,212`.
pub fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// "1,212 of ~3,635 tests", "1,212 tests", or nothing before the first test is counted.
pub fn count_text(s: &BatchSuiteProgress) -> String {
    if s.done == 0 {
        return String::new();
    }
    if s.total == 0 {
        return format!("{} tests", grouped(s.done));
    }
    let about = if s.total_expected { "~" } else { "" };
    format!("{} of {about}{} tests", grouped(s.done), grouped(s.total))
}

/// "cargo-workspace on GitHub, step 4 of 7 (cargo test)".
pub fn line(s: &BatchSuiteProgress) -> String {
    let mut out = format!("{} on {}", s.name, s.place);
    for part in [s.activity.clone(), count_text(s)] {
        if !part.is_empty() {
            out.push_str(", ");
            out.push_str(&part);
        }
    }
    out
}

/// What a GitHub run is doing, from its jobs.
pub fn github_activity(jobs: &[Job], waiting_for_unit: bool) -> String {
    if waiting_for_unit {
        return "waiting for a runner unit".into();
    }
    let runs: Vec<&Job> = jobs
        .iter()
        .filter(|j| crate::remote::is_run_job(&j.name))
        .collect();
    if jobs.is_empty() {
        return "waiting for a runner".into();
    }
    if runs.is_empty() {
        return "starting".into();
    }
    if runs.iter().all(|j| j.state == "queued") {
        return "waiting for a runner".into();
    }
    if runs.iter().all(|j| j.state == "done") {
        return "collecting the result".into();
    }
    if runs.len() > 1 {
        let done = runs.iter().filter(|j| j.state == "done").count();
        return format!("{done} of {} shards done", runs.len());
    }
    let j = runs[0];
    if j.step.is_empty() {
        "running".into()
    } else if j.step_index > 0 {
        format!("step {} of {} ({})", j.step_index, j.steps_total, j.step)
    } else {
        format!("step {}", j.step)
    }
}

/// The suite or check a batch's run id names: what follows the `u`, `lint`, `fast`, `new` or
/// build segment. The id itself when it has none.
pub fn suite_of(id: &str) -> String {
    let stem = id.strip_suffix("-host1").unwrap_or(id);
    // The floor's local rerun after a fallback from the node (`-floor-<suite>-here`).
    let stem = stem.strip_suffix("-here").unwrap_or(stem);
    let parts: Vec<&str> = stem.split('-').collect();
    let marker = |s: &str| {
        matches!(s, "lint" | "floor" | "fast" | "new")
            || s == "u"
            || is_build(s)
            || s.strip_prefix('u')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    match (1..parts.len()).find(|i| marker(parts[*i])) {
        Some(i) if i + 1 < parts.len() => parts[i + 1..].join("-"),
        _ => id.to_string(),
    }
}

/// The tier a run id names: `lint`, `floor`, `fast` or `new` from its marker, else `batch` (the
/// batch tier's `u` runs; [`Live`] refines it to `clients` or `exit` from what landing planned).
pub fn tier_of(id: &str) -> &'static str {
    let stem = id.strip_suffix("-host1").unwrap_or(id);
    let parts: Vec<&str> = stem.split('-').collect();
    for p in parts.iter().skip(1) {
        match *p {
            "lint" => return "lint",
            "floor" => return "floor",
            "fast" => return "fast",
            "new" => return "new",
            "u" => return "batch",
            _ => {}
        }
    }
    "batch"
}

/// `b3` or `b3n1`: the segment of a build's id (the batch's own `b12` is segment 0).
fn is_build(s: &str) -> bool {
    s.strip_prefix('b').is_some_and(|r| {
        let (n, k) = r.split_once('n').unwrap_or((r, "0"));
        [n, k]
            .iter()
            .all(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn building(id: &str) -> bool {
    id.split('-').skip(1).any(is_build)
}

/// Put together what a batch's runs say. Pure.
pub fn assemble(i: &BatchProgressInputs) -> Live {
    let mut suites: Vec<BatchSuiteProgress> = vec![];
    let mut warnings: Vec<String> = vec![];
    for run in i.runs {
        let name = if run.name == run.id {
            suite_of(&run.id)
        } else {
            run.name.clone()
        };
        let place = match &run.host {
            Host::Local => "this Mac".to_string(),
            Host::Node(n) => n.clone(),
            Host::GitHub(_) => "GitHub".into(),
        };
        if suites.iter().any(|s| s.name == name && s.place == place) {
            continue;
        }
        let mut s = BatchSuiteProgress {
            name,
            place,
            tier: tier_of(&run.id).into(),
            ..Default::default()
        };
        if matches!(run.host, Host::GitHub(_)) {
            // No output reaches this machine while the run is going, so no test count: one
            // left on the record is an earlier run's.
            let seen = i.remote.iter().find(|r| r.id == run.id);
            crate::github_links::decorate_suite(&mut s, i.web_base, seen, i.pool);
            s.activity = seen.map_or_else(
                || "waiting for a runner".into(),
                |r| github_activity(&r.jobs, r.waiting),
            );
        } else {
            // Only the landing record (unit "phases") carries the batch's own runs' counts: a
            // member's test step may have a sub of the same name, counted from another run.
            let sub = i
                .records
                .iter()
                .filter(|p| p.unit == "phases")
                .flat_map(|p| p.subs.iter())
                .find(|x| x.name == s.name);
            if building(&run.id) {
                s.activity = "building".into();
            } else if let Some(x) = sub.filter(|x| x.unit != "tests") {
                // The wire counts are tests. Keep other units on the suite's activity line.
                s.activity = format!("{} {}", grouped(x.done.value), x.unit);
            } else {
                s.done = sub.map_or(0, |x| x.done.value);
                let group = i
                    .groups
                    .iter()
                    .find(|(id, k, _)| *id == run.id && *k > 0)
                    .map(|(_, k, n)| format!("group {k} of {n}"));
                let lint = i
                    .lint
                    .iter()
                    .find(|(id, _)| *id == run.id)
                    .map(|(_, a)| a.clone());
                if s.done == 0 {
                    s.activity = group.or(lint).unwrap_or_else(|| "running".into());
                } else {
                    s.activity = group.unwrap_or_default();
                    // A total the run reports itself is exact; any other is an expectation, kept
                    // when the count passes it: that is what the warning below is about.
                    let reported = sub
                        .map(|x| x.total)
                        .filter(|t| t.source == Source::Reported && t.value >= s.done);
                    let own = sub
                        .map(|x| x.total)
                        .filter(|t| t.is_real() && t.source != Source::Reported);
                    match reported {
                        Some(t) => s.total = t.value,
                        None => {
                            let n = (i.expected)(&s.name).or(own.map(|t| t.value));
                            if let Some(n) = n.filter(|n| *n > 0) {
                                s.total = n;
                                s.total_expected = true;
                            }
                        }
                    }
                    let whole = (i.whole)(&s.name).filter(|n| *n > 0);
                    if let Some(w) = whole.filter(|w| s.done > *w) {
                        warnings.push(format!(
                            "{}: {} tests — more than the whole suite (~{}): the run repeats tests",
                            s.name,
                            grouped(s.done),
                            grouped(w)
                        ));
                    } else if s.total_expected && over_expected(s.done, s.total) {
                        warnings.push(format!(
                            "{}: {} tests — more than the ~{} its selection should run",
                            s.name,
                            grouped(s.done),
                            grouped(s.total)
                        ));
                    }
                }
            }
        }
        if matches!(run.host, Host::GitHub(_)) && s.activity.starts_with("waiting for a runner") {
            s.waiting = s
                .activity
                .strip_prefix("waiting for ")
                .unwrap_or(&s.activity)
                .to_string();
        }
        // The scheduler's own words for a run still waiting in its queue: units wanted and
        // free, holders, reservation and place in line (#2770).
        if let Some((_, text)) = i.broker_waits.iter().find(|(label, _)| {
            label
                .split_whitespace()
                .any(|w| w.trim_matches('`') == run.id)
        }) {
            s.waiting = text.clone();
            s.activity = format!("waiting: {text}");
        }
        suites.push(s);
    }
    for (name, why) in i.node_waits {
        match suites.iter_mut().find(|s| &s.name == name) {
            Some(s) => s.waiting = format!("a node ({why})"),
            None => suites.push(BatchSuiteProgress {
                name: name.clone(),
                place: "a node".into(),
                activity: format!("waiting: {why}"),
                waiting: format!("a node ({why})"),
                ..Default::default()
            }),
        }
    }
    let waiting = match i.node_waits.first() {
        Some((_, why)) => Some(why.clone()),
        None if suites.is_empty() => i
            .slot_wait
            .clone()
            .or_else(|| i.broker_waits.first().map(|(_, t)| t.clone())),
        None => None,
    };
    let reported = i
        .records
        .iter()
        .map(|p| p.alive_ms().max(p.output.last_output_ms))
        .chain(i.remote.iter().filter_map(|r| r.polled_ms))
        .max()
        .unwrap_or(0);
    let usual = i.records.iter().map(|p| p.stale_after_ms).max();
    let last_seen = suites
        .iter()
        .find(|s| s.done > 0)
        .map(|s| format!("{} {} tests", s.name, grouped(s.done)))
        .or_else(|| {
            suites
                .iter()
                .find(|s| !s.activity.is_empty())
                .map(|s| format!("{} {}", s.name, s.activity))
        })
        .or_else(|| {
            i.records
                .iter()
                .find(|p| !p.message.is_empty())
                .map(|p| p.message.clone())
        })
        .unwrap_or_default();
    Live {
        suites,
        last_progress_ms: reported.max(i.entered_ms),
        limit_ms: usual.unwrap_or(0).max(QUIET_LIMIT_MS),
        waiting,
        last_seen,
        promote: None,
        warnings,
    }
}

/// Read what batch `batch`'s runs say. `members` are the tasks still in it, in batch order;
/// `runs` is [`crate::running::runs`].
pub fn collect(
    d: &Daemon,
    project: &str,
    batch: u64,
    members: &[u64],
    entered_ms: u64,
    runs: &[Run],
) -> Live {
    let prefix = format!("b{batch}-");
    let records: Vec<Progress> = members
        .iter()
        .flat_map(|t| d.progress_of_task(TaskId(*t)))
        .collect();
    let mine: Vec<Run> = runs
        .iter()
        .filter(|r| r.id.starts_with(&prefix))
        .cloned()
        .collect();
    let remote = crate::remote_runs::seen(&d.cfg.hosts_dir(), &prefix);
    let node_waits = crate::nodewait::waits_with_prefix(&prefix);
    let waits = d.broker.waits_snapshot();
    let slot_wait = members.iter().find_map(|t| waits.get(&TaskId(*t)).cloned());
    let broker_waits = d.broker.batch_waits(batch);
    // The whole suite's size is the total of a whole run only; a narrowed run's is what landing
    // worked out for its selection (#2258). Both are read from the store, so a restart keeps
    // them. Building a view runs no git and no gate.
    let plans = plans_of(&d.store, batch);
    let whole = |suite: &str| -> Option<u64> {
        d.store
            .suite_size(project, suite, "")
            .ok()
            .flatten()
            .map(|n| n as u64)
    };
    let expected = |suite: &str| -> Option<u64> {
        let p = plans.iter().find(|p| p.suite == suite)?;
        if p.whole {
            whole(suite)
        } else {
            p.expected
        }
    };
    let groups = groups_with_prefix(&prefix);
    let lint = lints_with_prefix(&prefix);
    let promote = promote_of(batch);
    let mut live = assemble(&BatchProgressInputs {
        entered_ms,
        records: &records,
        runs: &mine,
        remote: &remote,
        node_waits: &node_waits,
        slot_wait,
        broker_waits: &broker_waits,
        expected: &expected,
        whole: &whole,
        groups: &groups,
        lint: &lint,
        web_base: &crate::github_links::base_for(d, project),
        pool: crate::github_links::pool_of(d, remote.iter().any(|r| r.waiting)),
    });
    observe(batch, &live.suites);
    // A planned suite's tier is the project's, where the run id does not name one (#2658).
    if let Some(n) = note_of(batch) {
        for s in live.suites.iter_mut().filter(|s| s.tier == "batch") {
            if let Some(p) = n.planned.iter().find(|p| p.0 == s.name) {
                s.tier = p.1.clone();
            }
        }
    }
    if let Some(p) = promote {
        // Each move of the base restarts the quiet clock: the batch is working on it.
        live.last_progress_ms = live.last_progress_ms.max(p.at_ms);
        live.promote = Some(p);
    }
    live
}

/// An answered poll of a GitHub run, written on one member's record: what the run is doing, and
/// that it is alive. The next poll is `every_ms` away.
pub fn beat(p: &mut Progress, message: &str, now_ms: u64, every_ms: u64) -> Change {
    let said = p.set_message(message, now_ms);
    let alive = p.heartbeat(now_ms, every_ms);
    if said == Change::None {
        alive
    } else {
        said
    }
}

/// The message [`github_beat`] writes.
pub fn beat_message(suite: &str, jobs: &[Job]) -> String {
    format!("batch: {suite} on GitHub: {}", github_activity(jobs, false))
}

/// The message a task's own run shows while it is out on GitHub (not a landing batch's).
pub fn task_beat_message(suite: &str, jobs: &[Job]) -> String {
    format!("{suite} on GitHub: {}", github_activity(jobs, false))
}

/// A poll of a task's GitHub run answered: the step's row says what the run is doing and counts
/// the poll as activity, so "no output for" means GitHub showed no change.
///
/// A landing batch's suite run shows on its first member's record, an open run of that task: such
/// a poll goes to every member of the batch, as [`github_beat`] does (#2183).
pub fn task_beat(
    d: &Arc<Daemon>,
    run: mason_core::StepRunId,
    suite: &str,
    jobs: &[Job],
    every_ms: u64,
    counts: Option<&crate::shard_count::Update>,
) {
    if let Some(batch) = batch_of_member(d, run) {
        return batch_beat(d, batch, suite, jobs, every_ms, counts);
    }
    let message = task_beat_message(suite, jobs);
    d.progress_polled(run, |p, now| beat(p, &message, now, every_ms));
    if let Some(u) = counts {
        crate::shard_count::apply(d, run, suite, u);
    }
}

/// A task's GitHub run ended: clear the step's message when it is still the run's own words.
pub fn end_message(p: &mut Progress, suite: &str, now_ms: u64) -> Change {
    if p.message.starts_with(suite) {
        p.set_message("", now_ms)
    } else {
        Change::None
    }
}

/// A phase or wait text of a task's run (waiting for runner units, queued on GitHub): shown on
/// the step's row, and a change of it is activity. A batch's run shows it on every member.
pub fn task_phase(d: &Arc<Daemon>, run: mason_core::StepRunId, suite: &str, text: &str) {
    if text.is_empty() {
        // The run ended: drop what it said, if the row still shows it.
        if batch_of_member(d, run).is_none() {
            d.progress_report(run, |p, now| end_message(p, suite, now));
        }
        return;
    }
    let message = format!("{suite}: {text}");
    if let Some(batch) = batch_of_member(d, run) {
        let Some(said) = member_message(promote_of(batch).as_ref(), Some(&message)) else {
            return;
        };
        for r in member_runs(d, batch) {
            d.progress_report(r, |p, now| p.set_message(&said, now));
        }
        return;
    }
    d.progress_report(run, |p, now| p.set_message(&message, now));
}

/// A poll of the GitHub run `run_id` got an answer. When it is a landing batch's, each member's
/// landing record says what the run is doing and is heartbeated.
pub fn github_beat(
    d: &Arc<Daemon>,
    run_id: &str,
    suite: &str,
    jobs: &[Job],
    every_ms: u64,
    counts: Option<&crate::shard_count::Update>,
) {
    let Some(batch) = crate::sweep::parse_batch_host_id(run_id) else {
        return;
    };
    let suite = if suite.is_empty() {
        suite_of(run_id)
    } else {
        suite.to_string()
    };
    batch_beat(d, batch, &suite, jobs, every_ms, counts);
}

/// An answered poll of batch `batch`'s run of `suite`: every member still in the batch says what
/// the run is doing (with the promote's sub-step while it re-checks after develop moved,
/// [`member_message`]), and counts it as the run being alive (`progress_polled`). Nothing when
/// `batch` is not running.
fn batch_beat(
    d: &Daemon,
    batch: u64,
    suite: &str,
    jobs: &[Job],
    every_ms: u64,
    counts: Option<&crate::shard_count::Update>,
) {
    let runs = member_runs(d, batch);
    if runs.is_empty() {
        return;
    }
    let said = task_beat_message(suite, jobs);
    let now = crate::daemon::now_ms();
    note_beat(batch, &said, now);
    let Some(message) = member_message(promote_of(batch).as_ref(), Some(&said)) else {
        return;
    };
    for run in runs {
        d.progress_polled(run, |p, now| beat(p, &message, now, every_ms));
        if let Some(u) = counts {
            crate::shard_count::apply(d, run, suite, u);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mason_core::progress::{Figure, SubProgress};

    const MIN: u64 = 60_000;

    fn job(state: &str, step: &str, index: u32) -> Job {
        Job {
            name: "run".into(),
            state: state.into(),
            step: step.into(),
            step_index: index,
            steps_total: 7,
            ..Default::default()
        }
    }

    #[test]
    fn the_step_message_goes_when_its_github_run_ends() {
        let mut p = Progress::default();
        let m = task_beat_message("cargo-workspace", &[job("running", "cargo test", 4)]);
        p.set_message(&m, 1);
        assert_ne!(end_message(&mut p, "cargo-workspace", 2), Change::None);
        assert!(!p.message.contains("on GitHub: step"));
        // Another message is left alone.
        p.set_message("node suite 3 of 9", 3);
        assert_eq!(end_message(&mut p, "cargo-workspace", 4), Change::None);
        assert_eq!(p.message, "node suite 3 of 9");
    }

    #[test]
    fn a_task_beat_names_the_job_step_and_counts_as_activity() {
        let m = task_beat_message("cargo-workspace", &[job("running", "cargo test", 4)]);
        assert_eq!(m, "cargo-workspace on GitHub: step 4 of 7 (cargo test)");
        let mut p = Progress::default();
        assert_ne!(beat(&mut p, &m, 5_000, 10_000), Change::None);
        assert_eq!(p.updated_at_ms, 5_000);
        assert_eq!(p.message, m);
    }

    fn rechecking(step: &str, at_ms: u64) -> Promote {
        Promote {
            step: step.into(),
            fold: 1,
            commits: vec!["abc1234 one".into(), "def5678 two".into()],
            moved: 2,
            counted: 1,
            uncounted: 1,
            at_ms,
        }
    }

    #[test]
    fn a_member_of_a_batch_re_checking_after_develop_moved_says_so_with_the_github_step() {
        let beat = task_beat_message("cargo-workspace", &[job("running", "cargo test", 4)]);
        let p = rechecking("re-checking", 1_000);
        assert_eq!(
            member_message(Some(&p), Some(&beat)).unwrap(),
            "batch: develop moved (2 commits; fold 1); re-checking: cargo-workspace on GitHub: step 4 of 7 (cargo test)"
        );
        // Before the re-check's run has answered: the sub-step alone.
        assert_eq!(
            member_message(Some(&p), None).unwrap(),
            "batch: develop moved (2 commits; fold 1); re-checking"
        );
        // Pushing is said only while it pushes, whatever the last poll said.
        let p = rechecking("pushing", 2_000);
        assert_eq!(
            member_message(Some(&p), Some(&beat)).unwrap(),
            "batch: pushing"
        );
        // Outside a promote a beat is what it was (s1444).
        assert_eq!(
            member_message(None, Some(&beat)).unwrap(),
            beat_message("cargo-workspace", &[job("running", "cargo test", 4)])
        );
        assert_eq!(member_message(None, None), None);
        // Before the base has moved a promote merges onto develop.
        assert_eq!(
            member_message(Some(&Promote::default()), None).unwrap(),
            "batch: merging onto develop"
        );
    }

    #[test]
    fn a_stall_with_a_batch_re_checking_names_it_and_when_its_run_last_answered() {
        let p = rechecking("re-checking", 10 * MIN);
        let beats = [(
            1348,
            "cargo-workspace on GitHub: step 4 of 7".to_string(),
            20 * MIN,
        )];
        let r = promote_reasons(&[(1348, p.clone())], &beats, 20 * MIN + 40_000);
        assert_eq!(
            r,
            vec!["batch #1348 re-checking after develop moved (GitHub run in progress, last answered 40 s ago)".to_string()]
        );
        // A beat from before this re-check (round 1's run) is not this run's answer.
        let old = [(1348, "x".to_string(), 5 * MIN)];
        let r = promote_reasons(&[(1348, p)], &old, 13 * MIN);
        assert!(r[0].contains("no GitHub poll answered yet"), "{r:?}");
        let r = promote_reasons(&[(7, rechecking("pushing", 0))], &[], MIN);
        assert_eq!(r, vec!["batch #7 pushing".to_string()]);
    }

    #[test]
    fn a_task_beat_while_queued_says_so_not_no_output() {
        let m = task_beat_message("s", &[job("queued", "", 0)]);
        assert!(m.contains("waiting for a runner"), "{m}");
    }

    #[test]
    fn a_github_jobs_step_is_named_with_its_place_among_the_steps() {
        assert_eq!(
            github_activity(&[job("running", "cargo test", 4)], false),
            "step 4 of 7 (cargo test)"
        );
        assert_eq!(github_activity(&[], false), "waiting for a runner");
        assert_eq!(
            github_activity(&[job("queued", "", 0)], false),
            "waiting for a runner"
        );
        assert_eq!(
            github_activity(&[job("done", "", 0)], false),
            "collecting the result"
        );
    }

    #[test]
    fn a_github_poll_names_the_step_and_every_answered_poll_moves_the_heartbeat() {
        let jobs = [job("running", "cargo test", 4)];
        let msg = beat_message("cargo-workspace", &jobs);
        let mut members = [Progress::new(1, "land", 0), Progress::new(2, "land", 0)];
        for p in &mut members {
            beat(p, &msg, 10 * MIN, 90_000);
        }
        for p in &mut members {
            assert_eq!(
                p.message,
                "batch: cargo-workspace on GitHub: step 4 of 7 (cargo test)"
            );
            assert_eq!(p.alive_ms(), 10 * MIN);
            // The same answer again still says the run is alive.
            assert_ne!(beat(p, &msg, 12 * MIN, 90_000), Change::None);
            assert_eq!(p.alive_ms(), 12 * MIN);
            assert!(p.stale_after_ms >= 270_000);
        }
    }

    #[test]
    fn a_batch_plan_survives_a_store_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.db");
        {
            let store = mason_store::Store::open(&path).unwrap();
            assert_eq!(plans_of(&store, 990_001), vec![]);
            let narrowed = SuitePlan {
                suite: "cargo-workspace".into(),
                whole: false,
                expected: Some(400),
            };
            let swift = SuitePlan {
                suite: "swift".into(),
                whole: true,
                expected: None,
            };
            note_run(&store, "b990001-r1-0", &[narrowed, swift.clone()]);
            // A later run that names one suite keeps what the earlier said of the other.
            let unknown = SuitePlan {
                suite: "cargo-workspace".into(),
                whole: false,
                expected: None,
            };
            note_run(&store, "b990001-r2-1", std::slice::from_ref(&unknown));
            note_run(&store, "not-a-batch", std::slice::from_ref(&swift));
            record_target_counts(&store, "mason", "unit", &[("it".into(), 7)]);
            record_target_counts(&store, "mason", "unit", &[("lib".into(), 3)]);
        }
        let store = mason_store::Store::open(&path).unwrap();
        let plans = plans_of(&store, 990_001);
        assert_eq!(plans.len(), 2, "{plans:?}");
        assert!(plans
            .iter()
            .any(|p| p.suite == "swift" && p.whole && p.expected.is_none()));
        assert!(plans
            .iter()
            .any(|p| p.suite == "cargo-workspace" && !p.whole && p.expected.is_none()));
        assert_eq!(plans_of(&store, 990_002), vec![]);
        let counts = target_counts(&store, "mason", "unit");
        assert_eq!(counts.get("it"), Some(&7));
        assert_eq!(counts.get("lib"), Some(&3));
    }

    fn node_run(id: &str) -> Run {
        Run {
            id: id.into(),
            project: "mason".into(),
            task: None,
            kind: crate::running::Kind::Batch,
            name: "cargo-workspace".into(),
            host: Host::Node("marmot".into()),
            since_ms: 0,
            url: String::new(),
        }
    }

    fn counted(done: u64) -> Progress {
        let mut p = Progress::new(1, "land", 0);
        p.unit = "phases".into();
        p.subs.push(SubProgress {
            name: "cargo-workspace".into(),
            unit: "tests".into(),
            done: Figure::counted(done),
            ..Default::default()
        });
        p
    }

    fn members_test_step(done: u64) -> Progress {
        let mut p = counted(done);
        p.unit = "tests".into();
        p.step = "test".into();
        p
    }

    fn run_with(records: &[Progress]) -> Live {
        assemble(&BatchProgressInputs {
            entered_ms: 0,
            records,
            runs: &[node_run("b9-r2-0-u-cargo-workspace")],
            remote: &[],
            node_waits: &[],
            broker_waits: &[],
            slot_wait: None,
            expected: &|_| Some(2057),
            whole: &|_| Some(6207),
            groups: &[],
            lint: &[],
            web_base: "",
            pool: (0, 0),
        })
    }

    #[test]
    fn a_members_own_test_step_count_is_not_shown_as_the_batch_runs() {
        let live = run_with(&[members_test_step(6878)]);
        assert_eq!(live.suites[0].done, 0);
        assert_eq!(live.suites[0].activity, "running");
        assert_eq!(live.warnings, Vec::<String>::new());
    }

    #[test]
    fn the_batch_runs_own_count_is_shown() {
        let mut member = members_test_step(6878);
        member.subs[0].total = Figure::expected(9099);
        member.subs.insert(
            0,
            SubProgress {
                name: "guards".into(),
                unit: "files".into(),
                done: Figure::counted(2342),
                total: Figure::expected(2400),
                ..Default::default()
            },
        );
        crate::progress::rollup(&mut member);
        assert_eq!(member.unit, "tests");
        assert_eq!((member.done.value, member.total.value), (6878, 9099));
        assert_eq!(member.subs[0].unit, "files");
        assert_eq!(
            (member.subs[0].done.value, member.subs[0].total.value),
            (2342, 2400)
        );

        let mut files = counted(2342);
        files.subs[0].unit = "files".into();
        let scan = run_with(&[files]);
        assert_eq!(scan.suites[0].done, 0);
        assert_eq!(scan.suites[0].activity, "2,342 files");

        let live = run_with(&[member, counted(120)]);
        assert_eq!(count_text(&live.suites[0]), "120 of ~2,057 tests");
        assert_eq!(live.warnings, Vec::<String>::new());
    }

    fn github_run(id: &str) -> Run {
        Run {
            host: Host::GitHub("ubuntu-latest".into()),
            ..node_run(id)
        }
    }

    fn suite_link(seen: Vec<Seen>, pool: (u32, u32)) -> (String, String) {
        let live = assemble(&BatchProgressInputs {
            entered_ms: 0,
            records: &[],
            runs: &[github_run("b9-r2-0-u-cargo-workspace")],
            remote: &seen,
            node_waits: &[],
            slot_wait: None,
            broker_waits: &[],
            expected: &|_| None,
            whole: &|_| None,
            groups: &[],
            lint: &[],
            web_base: "https://github.com/o/r",
            pool,
        });
        (live.suites[0].url.clone(), live.suites[0].url_label.clone())
    }

    #[test]
    fn a_suite_on_github_links_the_job_the_run_the_branch_list_or_the_runners_page() {
        let seen = |url: &str, jobs: Vec<Job>, waiting: bool| Seen {
            id: "b9-r2-0-u-cargo-workspace".into(),
            waiting,
            jobs,
            url: url.into(),
            ref_name: "mason/run/p/b9".into(),
            ..Default::default()
        };
        let running = |n: u32| Job {
            name: "run".into(),
            state: "running".into(),
            url: format!("https://github.com/o/r/actions/runs/1/job/{n}"),
            ..Default::default()
        };
        let run = "https://github.com/o/r/actions/runs/1";
        let (u, _) = suite_link(vec![seen(run, vec![running(1)], false)], (0, 0));
        assert_eq!(u, "https://github.com/o/r/actions/runs/1/job/1");
        let (u, _) = suite_link(vec![seen(run, vec![running(1), running(2)], false)], (0, 0));
        assert_eq!(u, run);
        let (u, l) = suite_link(vec![seen("", vec![], false)], (0, 0));
        assert_eq!(
            u,
            "https://github.com/o/r/actions?query=branch%3Amason%2Frun%2Fp%2Fb9"
        );
        assert_eq!(l, "queued on GitHub");
        let (u, l) = suite_link(vec![seen("", vec![], true)], (3, 4));
        assert_eq!(u, "https://github.com/o/r/actions/runners");
        assert_eq!(l, "waiting for a runner unit (3/4)");
        // Not in the registry yet: the Actions list.
        let (u, _) = suite_link(vec![], (0, 0));
        assert_eq!(u, "https://github.com/o/r/actions");
    }

    #[test]
    fn a_narrowed_run_counts_against_its_selections_expected_total() {
        let live = assemble(&BatchProgressInputs {
            entered_ms: 0,
            records: &[counted(120)],
            runs: &[node_run("b9-r2-0-u-cargo-workspace")],
            remote: &[],
            node_waits: &[],
            slot_wait: None,
            broker_waits: &[],
            expected: &|_| Some(400),
            whole: &|_| Some(5354),
            groups: &[],
            lint: &[],
            web_base: "",
            pool: (0, 0),
        });
        assert_eq!(count_text(&live.suites[0]), "120 of ~400 tests");
        assert_eq!(live.warnings, Vec::<String>::new());
    }

    #[test]
    fn a_count_past_the_whole_suite_keeps_its_total_and_warns() {
        let live = assemble(&BatchProgressInputs {
            entered_ms: 0,
            records: &[counted(6000)],
            runs: &[node_run("b9-r2-0-u-cargo-workspace")],
            remote: &[],
            node_waits: &[],
            slot_wait: None,
            broker_waits: &[],
            expected: &|_| Some(5354),
            whole: &|_| Some(5354),
            groups: &[],
            lint: &[],
            web_base: "",
            pool: (0, 0),
        });
        assert_eq!(count_text(&live.suites[0]), "6,000 of ~5,354 tests");
        assert_eq!(
            live.warnings,
            vec!["cargo-workspace: 6,000 tests — more than the whole suite (~5,354): the run repeats tests".to_string()]
        );
        // Well past a narrowed selection's total, under the whole suite's: a warning too.
        let live = assemble(&BatchProgressInputs {
            entered_ms: 0,
            records: &[counted(900)],
            runs: &[node_run("b9-r2-0-u-cargo-workspace")],
            remote: &[],
            node_waits: &[],
            slot_wait: None,
            broker_waits: &[],
            expected: &|_| Some(400),
            whole: &|_| Some(5354),
            groups: &[],
            lint: &[],
            web_base: "",
            pool: (0, 0),
        });
        assert_eq!(count_text(&live.suites[0]), "900 of ~400 tests");
        assert_eq!(live.warnings.len(), 1, "{:?}", live.warnings);
        assert!(
            live.warnings[0].contains("more than the ~400"),
            "{:?}",
            live.warnings
        );
    }

    #[test]
    fn a_two_group_command_says_which_group_runs() {
        let cmd = "mason_narrow_rc=0; ( cargo test -p a --lib ) || mason_narrow_rc=1; ( cargo test -p b --test it ) || mason_narrow_rc=1; [ $mason_narrow_rc -eq 0 ]";
        assert_eq!(group_total(cmd), 2);
        assert!(GroupFeed::new("b990003-r1-0-u-cargo-workspace", "cargo test -p a").is_none());
        assert!(GroupFeed::new("t5r2-cargo-workspace", cmd).is_none());
        let id = "b990003-r1-0-u-cargo-workspace";
        let mut f = GroupFeed::new(id, cmd).unwrap();
        let finished = "    Finished `test` profile [unoptimized + debuginfo] target(s) in 3.2s\n";
        assert_eq!(f.feed(b"   Compiling a v0.1.0\n"), (0, 2));
        assert_eq!(f.feed(finished.as_bytes()), (1, 2));
        assert_eq!(
            f.feed(b"test x ... ok\ntest result: ok. 1 passed\n    Fini"),
            (1, 2)
        );
        assert_eq!(f.feed(&finished.as_bytes()[8..]), (2, 2));
        // A stray third line does not count past the groups there are.
        assert_eq!(f.feed(finished.as_bytes()), (2, 2));
        let groups = groups_with_prefix("b990003-");
        let live = assemble(&BatchProgressInputs {
            entered_ms: 0,
            records: &[counted(120)],
            runs: &[node_run(id)],
            remote: &[],
            node_waits: &[],
            slot_wait: None,
            broker_waits: &[],
            expected: &|_| Some(400),
            whole: &|_| Some(5354),
            groups: &groups,
            lint: &[],
            web_base: "",
            pool: (0, 0),
        });
        assert_eq!(
            line(&live.suites[0]),
            "cargo-workspace on marmot, group 2 of 2, 120 of ~400 tests"
        );
    }

    #[test]
    fn run_ids_name_their_suite() {
        for (id, want) in [
            ("b12-r1-0-u-cargo-workspace", "cargo-workspace"),
            ("b12-r2x-3-u1732-swift", "swift"),
            ("b12-r1-0-b0-cargo-workspace", "cargo-workspace"),
            ("b12-r1-lint-clippy", "clippy"),
            ("b12-r1-0-u-unit-host1", "unit"),
            ("b12-rebuild", "b12-rebuild"),
        ] {
            assert_eq!(suite_of(id), want, "{id}");
        }
        assert!(building("b12-r1-0-b0-unit"));
        assert!(!building("b12-r1-0-u-unit"));
    }

    /// #2658: every tier's run id names its suite and its tier.
    #[test]
    fn every_tiers_run_id_names_its_suite_and_its_tier() {
        for (id, suite, tier) in [
            ("b12-r1-lint-clippy", "clippy", "lint"),
            ("b12-r1-floor-cargo-workspace", "cargo-workspace", "floor"),
            (
                "b12-r1-floor-cargo-workspace-here",
                "cargo-workspace",
                "floor",
            ),
            ("b12-r1-0-u-cargo-workspace", "cargo-workspace", "batch"),
            ("b12-r2x-3-u1732-swift", "swift", "batch"),
            ("b12-r1-fast-unit", "unit", "fast"),
            ("b12-r1-new-unit", "unit", "new"),
            ("b12-r1-floor-unit-host1", "unit", "floor"),
        ] {
            assert_eq!(suite_of(id), suite, "{id}");
            assert_eq!(tier_of(id), tier, "{id}");
        }
    }

    #[test]
    fn suites_report_counts_finished_running_and_waiting_suites() {
        let planned: Vec<(String, String)> = ["a", "b", "c", "d", "e"]
            .iter()
            .map(|n| (n.to_string(), "batch".to_string()))
            .collect();
        let note = StepNote {
            step: "suites".into(),
            planned,
            seen: ["a"].iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        let live = vec![
            BatchSuiteProgress {
                name: "b".into(),
                done: 12,
                total: 40,
                total_expected: true,
                ..Default::default()
            },
            BatchSuiteProgress {
                name: "c".into(),
                waiting: "a node (marmot busy)".into(),
                ..Default::default()
            },
            BatchSuiteProgress {
                name: "d".into(),
                waiting: "a node (marmot busy)".into(),
                ..Default::default()
            },
        ];
        let (p, detail, wait) = suites_report(&note, &live);
        assert_eq!((p.done, p.total, p.unit.as_str()), (1, 5, "suites"));
        assert_eq!(detail, "suite 2 of 5: b, 12 of ~40 tests");
        assert_eq!(wait, "2 of 5 suites waiting for a node (marmot busy)");
    }

    #[test]
    fn the_merging_note_names_the_member_and_then_the_resolver() {
        let mut a = mason_landing::batch::AsmProgress {
            total: 3,
            done: 1,
            ..Default::default()
        };
        let (done, total, detail) = merging_note(&a, &[7, 8, 9], 60);
        assert_eq!((done, total), (1, 3));
        assert_eq!(detail, "member 2 of 3 (#8)");
        a.conflicts = 1;
        a.running = vec![(8, "src/lib.rs".into())];
        let (_, _, detail) = merging_note(&a, &[7, 8, 9], 60);
        assert_eq!(
            detail,
            "resolving conflicts in #8 (src/lib.rs), up to 60 min"
        );
    }

    #[test]
    fn a_stacked_batch_names_the_batch_ahead_and_its_step() {
        assert_eq!(
            ahead_text(7, Some("suites")),
            "waiting for batch #7 (step suites)"
        );
        assert_eq!(ahead_text(7, None), "waiting for batch #7");
    }

    #[test]
    fn a_note_belongs_to_its_step_and_a_new_step_clears_it() {
        let b = 990_201;
        set_note(
            b,
            "merging",
            "member 1 of 2",
            Some((0, 2, "members", false)),
        );
        assert_eq!(note_of(b).unwrap().detail, "member 1 of 2");
        enter_note(b, "suites");
        let n = note_of(b).unwrap();
        assert_eq!((n.step.as_str(), n.detail.as_str()), ("suites", ""));
        assert!(n.figure.is_none());
    }

    #[test]
    fn a_node_run_shows_its_count_against_the_expected_total() {
        let mut p = Progress::new(1, "land", 0);
        p.unit = "phases".into();
        p.subs.push(SubProgress {
            name: "cargo-workspace".into(),
            unit: "tests".into(),
            done: Figure::counted(640),
            ..Default::default()
        });
        let runs = [Run {
            id: "b9-r2-0-u-cargo-workspace".into(),
            project: "mason".into(),
            task: None,
            kind: crate::running::Kind::Batch,
            name: "cargo-workspace".into(),
            host: Host::Node("marmot".into()),
            since_ms: 0,
            url: String::new(),
        }];
        let live = assemble(&BatchProgressInputs {
            entered_ms: 0,
            records: &[p],
            runs: &runs,
            remote: &[],
            node_waits: &[],
            slot_wait: Some("compile".into()),
            broker_waits: &[],
            expected: &|_| Some(1100),
            whole: &|_| Some(1100),
            groups: &[],
            lint: &[],
            web_base: "",
            pool: (0, 0),
        });
        assert_eq!(
            line(&live.suites[0]),
            "cargo-workspace on marmot, 640 of ~1,100 tests"
        );
        assert_eq!(live.waiting, None, "a suite runs: no slot wait to report");
    }

    #[test]
    fn promote_state_is_kept_per_batch_and_worded() {
        set_promote(
            990_001,
            Promote {
                step: "re-checking".into(),
                fold: 2,
                commits: vec!["abc1234 One".into(), "def5678 Two".into()],
                moved: 2,
                counted: 1,
                uncounted: 1,
                at_ms: 5,
            },
        );
        let p = promote_of(990_001).expect("kept");
        let w = p.words();
        assert!(
            w.starts_with("develop moved (2 commits; fold 2: 1 counted, 1 not)"),
            "{w}"
        );
        assert!(
            w.contains("abc1234 One") && w.ends_with("re-checking"),
            "{w}"
        );
        assert_eq!(promote_of(990_002), None);
        clear_promote(990_001);
        assert_eq!(promote_of(990_001), None);
        let start = Promote {
            step: "merging".into(),
            ..Default::default()
        };
        assert_eq!(start.words(), "merging onto develop");
        let push = Promote {
            step: "pushing".into(),
            fold: 1,
            ..Default::default()
        };
        assert_eq!(push.words(), "pushing");
    }

    fn clippy_log() -> String {
        let mut log = String::new();
        for k in 1..=5 {
            log.push_str(&format!("lint step {k} of 7: x\n"));
        }
        log.push_str("lint step 6 of 7: clippy\n");
        log.push_str("    Checking a v0.1.0\n");
        log.push_str("Building [=>                  ] 12/253: mason-core\r");
        log.push_str("Building [======>             ] 120/253: mason-daemon\r");
        log
    }

    #[test]
    fn the_lint_parser_reads_the_step_and_the_crate_count() {
        assert_eq!(
            lint_progress(&clippy_log()),
            Some((6, 7, "clippy".to_string(), Some((120, 253))))
        );
        let mut log = clippy_log();
        log.push_str("lint step 7 of 7: conformance\n   Compiling b v0.1.0\n");
        assert_eq!(
            lint_progress(&log),
            Some((7, 7, "conformance".to_string(), None))
        );
        assert_eq!(
            lint_progress("   Compiling b v0.1.0\nBuilding [=] 3/9: x\r"),
            None
        );
        // Cut mid-line, mid-marker, mid-count: no panic, and the last whole line wins.
        let log = clippy_log();
        for n in 0..log.len() {
            if log.is_char_boundary(n) {
                let _ = lint_progress(&log[..n]);
            }
        }
        let cut = format!("{}Building [=====", clippy_log());
        assert_eq!(lint_progress(&cut).unwrap().3, Some((120, 253)));
        assert_eq!(lint_progress("lint step 6 of"), None);
    }

    #[test]
    fn a_lint_run_shows_its_step_and_no_test_count() {
        let mut run = node_run("b9-r1-lint-lint");
        run.name = "lint".into();
        let act = lint_activity(&lint_progress(&clippy_log()).unwrap());
        assert_eq!(act, "step 6 of 7 (clippy), 120 of 253 crates");
        let lint = vec![("b9-r1-lint-lint".to_string(), act.clone())];
        let live = assemble(&BatchProgressInputs {
            entered_ms: 0,
            records: &[],
            runs: &[run.clone()],
            remote: &[],
            node_waits: &[],
            slot_wait: None,
            broker_waits: &[],
            expected: &|_| None,
            whole: &|_| None,
            groups: &[],
            lint: &lint,
            web_base: "",
            pool: (0, 0),
        });
        assert_eq!(live.suites[0].activity, act);
        assert_eq!(count_text(&live.suites[0]), "");
        assert_eq!(line(&live.suites[0]), format!("lint on marmot, {act}"));
        let live = assemble(&BatchProgressInputs {
            entered_ms: 0,
            records: &[],
            runs: &[run],
            remote: &[],
            node_waits: &[],
            slot_wait: None,
            broker_waits: &[],
            expected: &|_| None,
            whole: &|_| None,
            groups: &[],
            lint: &[],
            web_base: "",
            pool: (0, 0),
        });
        assert_eq!(live.suites[0].activity, "running");
    }

    #[test]
    fn the_lint_feed_follows_a_log_fed_in_chunks() {
        let id = "b990004-r1-lint-lint";
        assert!(LintFeed::new(id, "cargo fmt").is_none());
        assert!(LintFeed::new("b990004-r1-0-u-unit", "lint step 1 of 7: a").is_none());
        let mut f = LintFeed::new(id, "echo \"lint step 1 of 7: spdx\"").unwrap();
        let log = clippy_log();
        for chunk in log.as_bytes().chunks(7) {
            f.feed(chunk);
        }
        assert_eq!(
            lints_with_prefix("b990004-"),
            vec![(
                id.to_string(),
                "step 6 of 7 (clippy), 120 of 253 crates".to_string()
            )]
        );
    }

    #[test]
    fn the_lint_command_prints_markers_no_verdict_regex_matches() {
        let text = include_str!("../../../.mason/mason.toml");
        let doc: toml_edit::DocumentMut = text.parse().unwrap();
        let lint = &doc["suite"]["lint"];
        let cmd = lint["command"].as_str().unwrap();
        let pass = regex::Regex::new(lint["pass_regex"].as_str().unwrap()).unwrap();
        let fail = regex::Regex::new(lint["fail_regex"].as_str().unwrap()).unwrap();
        assert!(cmd.contains("CARGO_TERM_PROGRESS_WHEN=always"));
        let names = [
            "spdx",
            "workflows",
            "exit-guards",
            "portability",
            "fmt",
            "clippy",
            "conformance",
        ];
        let mut lines = vec![];
        for (i, name) in names.iter().enumerate() {
            let marker = format!("lint step {} of 7: {name}", i + 1);
            assert!(cmd.contains(&format!("echo \"{marker}\"")), "{marker}");
            lines.push(marker);
        }
        lines.push("Building [======>             ] 120/253: mason-daemon".into());
        lines.push("   Compiling mason-conformance v0.1.0".into());
        for l in &lines {
            assert!(!pass.is_match(l) && !fail.is_match(l), "{l}");
        }
        assert!(pass.is_match("lint clean"));
    }
}
