// SPDX-License-Identifier: GPL-3.0-or-later

//! The release runner (task 1695, decision 1791): turns "build N of this train" into a ready
//! draft, or into a failure that says what happened. It never makes anything public.
//!
//! Steps, the same on every train: `releasable`, `gate`, `version`, `bump`, `push`, `build`,
//! `destinations`, `draft`. The build number is recorded (`ReleaseBuildCreated`) before any
//! step runs, so it is never handed out twice. Every step writes its events to the ledger,
//! and the runner rebuilds where it was from them. After a restart the daemon follows every
//! unfinished build (`commands::spawn_resume`).
//!
//! What a gate refuses, what cleanup does and which retry is allowed are decided by the pure
//! functions of `mason_releases::release_run`; this file gathers the facts through [`Host`]
//! and [`Ledger`] and does what they say. The provider only ever sees the tag, the sha and
//! the version; a pushed tag is never moved.

use super::alerts::RETRY_MARK;
use super::local_run::LocalEnd;
use mason_adapter_api::release_provider::{
    classify, only_for_want_of_a_runner, runnerless_beside_a_failure, DeleteBy, DestinationState,
    FailedJob, Outcome, ReleaseProvider, ReleaseRef, RunEnd, RunEvidence, RunFailures, RunRef,
    RunState, Visibility, NEVER_GOT_A_RUNNER,
};
use mason_adapter_api::service::{ApiError, ErrorKind};
use mason_core::release_auto::{AFTER_RUN, NIGHTLY_PINNED};
use mason_core::*;
use mason_engine::World;
use mason_releases::release_run::*;
use mason_releases::tags::fill_tag;
use mason_releases::{BranchModel, Plan, Train};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Where the events go and where the runner reads its state back from.
pub trait Ledger: Send + Sync {
    fn emit(&self, kind: EventKind) -> Result<(), String>;
    fn world(&self) -> Result<Arc<World>, String>;
}

impl Ledger for Arc<crate::Daemon> {
    fn emit(&self, kind: EventKind) -> Result<(), String> {
        crate::Daemon::emit(self, kind)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    fn world(&self) -> Result<Arc<World>, String> {
        crate::Daemon::world(self).map_err(|e| e.to_string())
    }
}

/// What the runner needs from the repository and from MASON's own checks. Errors are text:
/// the runner records them as the reason of the step.
pub trait Host: Send + Sync {
    /// The base branch is red now.
    fn base_red(&self) -> Result<bool, String>;
    fn local_sha(&self) -> Result<String, String>;
    /// Bring the local base up to the remote's by fast-forward before the gate compares them.
    /// `Some(why)`: it could not, and the local base is not the remote's for that reason.
    fn sync_local_base(&self) -> Option<String> {
        None
    }
    /// Is `sha` an ancestor of the remote base (decision 3988)? Asked for a pinned build.
    fn on_remote_base(&self, _sha: &str) -> Result<bool, String> {
        Err("this host cannot compare a commit with the base".into())
    }
    /// `None`: the remote cannot be read.
    fn remote_sha(&self) -> Result<Option<String>, String>;
    fn ci(&self, sha: &str) -> Result<Ci, String>;
    /// The CI of the sha with the reason and the runs judged (task 2594). The default is `ci`
    /// without a reason.
    fn ci_reading(&self, sha: &str) -> Result<super::ci_read::CiReading, String> {
        self.ci(sha).map(super::ci_read::CiReading::plain)
    }
    /// Between two looks of a wait (a minute), ended early once `cancelled` says so. Tests
    /// override it.
    fn ci_pause(&self, cancelled: &dyn Fn() -> bool) {
        sliced_pause(Duration::from_secs(60), cancelled);
    }
    /// The wall clock the wait for a GitHub runner is measured on, in ms. Tests override it.
    fn now_ms(&self) -> u64 {
        crate::daemon::now_ms()
    }
    /// One tick of a pause between reruns of jobs that never got a runner. Tests override it.
    fn rest(&self, tick: Duration) {
        std::thread::sleep(tick);
    }
    /// Ask the owner for the secrets the train lists and the repository lacks, before a real
    /// build is refused for them (#4332). A dry run does not call it. The default does nothing.
    fn ask_for_secrets(&self, _train: &Train) {}
    /// The secrets the train lists that refuse a build (#4332), as text.
    fn secret_missing(&self, train: &Train) -> Result<Option<String>, String>;
    /// A path the train needs at `sha` that is missing there (task 2526: the notes footer).
    /// The default reads nothing.
    fn file_missing(&self, _sha: &str, _path: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// The workflow files of `sha` as `(file name, text)` (task 3857). The default reads none,
    /// and then no name is checked against them.
    fn workflow_files(&self, _sha: &str) -> Vec<(String, String)> {
        vec![]
    }
    /// The file the owner corrects `[release.steps]` in.
    fn registration_file(&self) -> String {
        "the project's registration file".into()
    }
    /// Where the log of a failed build of the train is kept (task 3853). `None`: nowhere.
    fn log_path(&self, _train: &str, _build: u64) -> Option<String> {
        None
    }
    /// The version and build rules' answer for the train, from the facts of the repository.
    fn plan(&self, train: &Train, world: &World) -> Result<Plan, String>;
    /// The branch the train's bump commit goes to; `None` when it has none (`tag-only`).
    fn bump_branch(&self, train: &Train) -> Option<String>;
    /// Put the version and build number into the train's files and land the commit on the
    /// base. A base that moved since `base_sha` is refused, never overwritten. Finding the
    /// build's own bump already landed is success (a re-run). Returns the commit, or `None` when
    /// the files already hold the build's values (nothing to commit: the tag goes on the base).
    fn bump(
        &self,
        train: &Train,
        version: &str,
        build: u64,
        tag: &str,
        base_sha: &str,
    ) -> Result<Option<String>, String>;
    /// [`Host::bump`] for a pinned build (decision 3988). On the base's head it is `bump`;
    /// otherwise the commit has `sha` as its only parent, only the tag will reach it, and the
    /// base is not touched.
    fn bump_pinned(
        &self,
        _train: &Train,
        _version: &str,
        _build: u64,
        _tag: &str,
        _sha: &str,
    ) -> Result<Option<String>, String> {
        Err("this host cannot bump a pinned commit".into())
    }
    /// How many commits landed on the base since `sha`, leaving out MASON's own release
    /// commits. `None`: not known (taken as "something landed").
    fn landed_since(&self, _sha: &str) -> Result<Option<u64>, String> {
        Ok(None)
    }
    /// Undo `bump`'s commit with a new commit. A commit that never reached the base
    /// (a pinned build's) leaves the base alone.
    fn revert_bump(&self, commit: &str) -> Result<(), String>;
    /// Tag `sha` and push the tag. A tag that exists at another sha is an error: tags do not move.
    fn push_tag(&self, tag: &str, sha: &str) -> Result<(), String>;
    /// Whether the tag is already out (on the remote, when there is one). Asked only for a
    /// cancelled build whose `push` a restart interrupted.
    fn tag_out(&self, _tag: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// Remove the tag locally and on the remote. A tag that is not there is success.
    fn delete_tag(&self, tag: &str) -> Result<(), String>;
}

/// Sleep for `total` in short slices, until `cancelled` says so.
pub(super) fn sliced_pause(total: Duration, cancelled: &dyn Fn() -> bool) {
    let mut left = total;
    while !left.is_zero() && !cancelled() {
        let slice = left.min(PAUSE_SLICE);
        std::thread::sleep(slice);
        left -= slice;
    }
}

/// The locks of running builds: one per bump branch of a project (or per train with no bump).
#[derive(Default)]
pub struct Locks {
    held: Mutex<HashSet<String>>,
    /// Builds the owner asked to cancel (`build_key`), seen by the run that follows them.
    cancelled: Mutex<HashSet<String>>,
}

/// The key of one build in the flag sets of [`Locks`].
pub fn build_key(project: ProjectId, train: &str, build: u64) -> String {
    format!("{}:{train}:{build}", project.0)
}

pub struct LockGuard {
    locks: Arc<Locks>,
    key: String,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        self.locks
            .held
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

impl Locks {
    fn set(m: &Mutex<HashSet<String>>) -> std::sync::MutexGuard<'_, HashSet<String>> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn ask_cancel(&self, key: &str) {
        Self::set(&self.cancelled).insert(key.to_string());
    }
    pub fn cancel_asked(&self, key: &str) -> bool {
        Self::set(&self.cancelled).contains(key)
    }
    pub fn forget_cancel(&self, key: &str) {
        Self::set(&self.cancelled).remove(key);
    }

    pub fn try_lock(self: &Arc<Self>, key: &str) -> Option<LockGuard> {
        let mut h = self.held.lock().unwrap_or_else(|e| e.into_inner());
        if !h.insert(key.to_string()) {
            return None;
        }
        Some(LockGuard {
            locks: self.clone(),
            key: key.to_string(),
        })
    }
}

/// What to build.
#[derive(Clone)]
pub struct Job {
    pub project: ProjectId,
    pub train: Train,
    pub trigger: String,
    /// A typed version; none takes the rule's default.
    pub version: Option<String>,
    /// The owner's reason for building on a sha whose CI is not green.
    pub ci_override: Option<String>,
    /// The commit to build instead of the base's tip. Only the `after_run` schedule and the
    /// nightly scheduler set it; the record keeps it as `base_sha` with the trigger
    /// [`AFTER_RUN`] or [`NIGHTLY_PINNED`], and that is what later steps read (decisions 3988
    /// and 4202).
    pub pinned: Option<String>,
}

/// The build builds a given commit, not the tip.
fn is_pinned(r: &BuildRecord) -> bool {
    r.trigger == AFTER_RUN || r.trigger == NIGHTLY_PINNED
}

/// How a call ended.
#[derive(Debug, PartialEq, Eq)]
pub enum RunError {
    /// Another build holds the lock of this train's bump branch.
    Busy(String),
    /// The ledger, the host or the world could not be read or written.
    Infrastructure(String),
    /// A retry that is not allowed.
    Refused(String),
    NoSuchBuild(u64),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Busy(k) => write!(f, "a build already holds the lock {k}"),
            RunError::Infrastructure(m) | RunError::Refused(m) => f.write_str(m),
            RunError::NoSuchBuild(b) => write!(f, "no build {b}"),
        }
    }
}

fn infra(e: impl std::fmt::Display) -> RunError {
    RunError::Infrastructure(e.to_string())
}

/// The result of a build run that reached an end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    pub build: u64,
    pub version: String,
    pub tag: String,
    pub outcome: ReleaseOutcome,
    pub errors: Vec<String>,
}

/// What asking for a retry led to.
#[derive(Debug)]
pub enum Asked {
    /// The build is open again on its run: follow it with [`Runner::run_begun`].
    Follow {
        /// The provider accepted a rerun. False: no job had failed, so nothing runs again and
        /// only the failed steps are looked at again.
        accepted: bool,
        /// The workflows refused after another was accepted.
        not_rerun: Vec<String>,
    },
    /// A new build of the same version. `why`: the provider cannot rerun the old one.
    NewBuild {
        version: String,
        why: Option<String>,
    },
}

/// The trigger of a retry's new build: it keeps why the build exists.
pub fn retry_trigger(why: Option<&str>) -> String {
    why.map_or_else(|| "retry".into(), |why| format!("retry: {why}"))
}

fn quoted(names: &[String]) -> String {
    let each: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
    each.join(", ")
}

/// One line of a provider's error, short enough for a record.
fn short(detail: &str) -> String {
    let line = detail.lines().next().unwrap_or_default();
    line.chars().take(200).collect()
}

/// A failed job's error as the build's reason shows it: without its secrets, on one line and
/// short. It has no `"; "`, which parts the jobs of a reason.
fn shown_error(error: &str) -> String {
    let line = mason_core::redact::secrets(error).0;
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    short(&line.replace("; ", ", "))
}

/// A provider's refusal of a rerun, in the owner's words.
fn refusal_of(e: &ApiError) -> String {
    match e.kind {
        ErrorKind::RateLimited {
            retry_after_s: Some(s),
        } => format!("rate limited, try again in {} min", s.div_ceil(60).max(1)),
        ErrorKind::RateLimited {
            retry_after_s: None,
        } => "rate limited, try again later".into(),
        ErrorKind::Unavailable => {
            format!("unavailable ({}), try again later", short(&e.detail))
        }
        ErrorKind::Auth => format!("not authorised ({})", short(&e.detail)),
        ErrorKind::Invalid | ErrorKind::NotFound => short(&e.detail),
    }
}

/// Where a run that may stop before the build step ended up.
pub enum Drive {
    /// The run reached an end.
    Ended(Finished),
    /// Everything before the `build` step is done; the build has not been started.
    Paused,
}

/// A build begun by [`Runner::begin`]: its number is recorded and the steps before `build`
/// ran. `guard` is the build's lock, to be held by whoever runs the rest.
pub struct Begun {
    pub build: u64,
    pub version: String,
    pub tag: String,
    pub drive: Drive,
    pub guard: LockGuard,
}

/// What asking the provider for another attempt led to.
enum Again {
    /// The run to watch, and the runs with the attempt each was on.
    Asked(RunRef, Vec<(String, u32)>),
    Rest(u64),
    /// No more attempts: why.
    Cannot(String),
}

/// Why a step stopped the run, and how the run ended because of it.
pub(super) struct Stop {
    pub(super) reason: String,
    ended: Ended,
}

/// The owner cancelled before the tag went out.
fn cancelled(when: impl std::fmt::Display) -> Stop {
    Stop {
        reason: format!("the owner cancelled {when}"),
        ended: Ended::Cancelled { uploaded: false },
    }
}

fn before(reason: impl Into<String>) -> Stop {
    Stop {
        reason: reason.into(),
        ended: Ended::FailedBeforeUpload,
    }
}

#[derive(Clone)]
pub struct Runner {
    pub ledger: Arc<dyn Ledger>,
    pub host: Arc<dyn Host>,
    pub provider: Arc<dyn ReleaseProvider>,
    pub locks: Arc<Locks>,
    /// Between looks at a running build.
    pub poll: Duration,
    /// How long a build may run before the runner calls it unconfirmed (and goes on watching
    /// only when resumed).
    pub wait: Duration,
    /// Called at named points (`polling`, `step:<name>`); the tests and the exit script use it.
    pub hook: Arc<dyn Fn(&str) + Send + Sync>,
    /// Builds a job GitHub dropped on this Mac (task 4335). `None`: the project has no recipe.
    pub local: Option<Arc<super::local_job::LocalBuilds>>,
}

/// Polls of "no CI runs on it" (a sha just landed) before the wait gives up on runs appearing.
const NO_RUNS_POLLS: u32 = 5;
/// The steps that record what each destination and each failed job did (task 3758, decision
/// 3627): `destinations:<name>` and `job:<name>`, done when it succeeded.
pub const DEST_STEP: &str = "destinations:";
pub const JOB_STEP: &str = "job:";
/// The reason of such a step that did not upload, and of one that could not be told.
pub const NOT_UPLOADED: &str = "not uploaded";
pub const NOT_KNOWN: &str = "not known";

/// What the ended run says each destination and failed job did, and what becomes of the ones an
/// earlier attempt recorded: `None` is done, `Some` is the reason it is not.
fn shipped(
    r: &BuildRecord,
    e: &RunEvidence,
    failures: Option<&RunFailures>,
) -> Vec<(String, Option<String>)> {
    let mut want: Vec<(String, Option<String>)> = e
        .destinations
        .iter()
        .map(|d| {
            let why = match d.state {
                DestinationState::Confirmed => None,
                DestinationState::NotAttempted | DestinationState::Failed => Some(NOT_UPLOADED),
                DestinationState::Unconfirmed => Some(NOT_KNOWN),
            };
            (format!("{DEST_STEP}{}", d.name), why.map(String::from))
        })
        .collect();
    if e.run != RunEnd::Succeeded {
        for j in failures
            .iter()
            .flat_map(|f| &f.runs)
            .flat_map(|x| &x.failed)
        {
            let name = format!("{JOB_STEP}{}", j.name);
            if super::local_run::built_here(r, &name).is_some() {
                continue;
            }
            if !want.iter().any(|w| w.0 == name) {
                let why = j.infra.clone().unwrap_or_else(|| "failed".into());
                want.push((name, Some(why)));
            }
        }
    }
    let finished = e.run == RunEnd::Succeeded || failures.is_some();
    for s in &r.steps {
        let ours = s.name.starts_with(DEST_STEP) || s.name.starts_with(JOB_STEP);
        if ours && s.state != ReleaseStepState::Done && !want.iter().any(|w| w.0 == s.name) {
            let done = finished && s.name.starts_with(JOB_STEP);
            want.push((s.name.clone(), (!done).then(|| NOT_KNOWN.into())));
        }
    }
    want
}

/// The slices the pause between two looks is waited in, so a cancel ends it promptly.
const PAUSE_SLICE: Duration = Duration::from_secs(1);
/// Minutes before each rerun of jobs that never got a runner (task 3822): the first is asked
/// for at once, and every one past the end of the list waits as long as the last.
const RERUN_PAUSES_MIN: [u64; 5] = [0, 5, 10, 20, 30];
const MINUTE_MS: u64 = 60_000;
// Entries of a build's run list that outlive a restart (its notes keep only the last line).
/// An automatic rerun was asked for: `<run id> attempt <n>`, and ` job <name>` when only that
/// job was.
const RERUN_MARK: &str = "auto-rerun";
/// The owner asked to cancel: the build is not rerun.
const CANCEL_MARK: &str = "cancel-asked";
/// When the window for a runner opened, in ms. An owner retry opens a new one.
const WINDOW_MARK: &str = "runner-wait-since";
/// When the rerun for an attempt is due: `<attempt> <ms>`.
const DUE_MARK: &str = "runner-wait-next";
/// What the build says while it waits for a runner; empty once it no longer does.
const WAITING_MARK: &str = "runner-waiting";

fn rerun_mark(run: &str, attempt: u32) -> RunRef {
    RunRef(format!("{run} attempt {attempt}"))
}

/// Most reruns of one dropped job beside a failure of the build's own (task 4333): such a build
/// cannot become ready, and it holds the train's lock.
const JOB_RERUNS: usize = 2;

fn job_mark(run: &str, attempt: u32, job: &str) -> RunRef {
    RunRef(format!("{} job {job}", rerun_mark(run, attempt).0))
}

/// The reruns of `job` alone asked for in the provider run `run` since the last owner retry.
fn job_reruns(r: &BuildRecord, run: &str, job: &str) -> usize {
    let from = r
        .runs
        .iter()
        .rposition(|x| x.step == RETRY_MARK)
        .unwrap_or(0);
    r.runs[from..]
        .iter()
        .filter(|x| x.step == RERUN_MARK)
        .filter_map(|x| x.run_id.split_once(" job "))
        .filter(|(at, name)| *name == job && at.split_once(" attempt ").is_some_and(|x| x.0 == run))
        .count()
}

/// A single job of attempt `attempt` of `run` was asked to be run again.
fn job_asked(r: &BuildRecord, run: &str, attempt: u32) -> bool {
    let mark = rerun_mark(run, attempt + 1).0;
    r.runs.iter().any(|x| {
        x.step == RERUN_MARK
            && x.run_id
                .split_once(" job ")
                .is_some_and(|(at, _)| at == mark)
    })
}

/// The open window for a runner: its place in the run list and when it opened.
fn window_of(r: &BuildRecord) -> Option<(usize, u64)> {
    let last = |step| r.runs.iter().rposition(|x| x.step == step);
    let at = last(WINDOW_MARK).filter(|at| Some(*at) > last(RETRY_MARK))?;
    Some((at, r.runs[at].run_id.parse().ok()?))
}

/// The reruns asked for since the run list's entry `from`: the most of any one provider run.
fn reruns_since(r: &BuildRecord, from: usize) -> usize {
    let ids: Vec<&str> = r.runs[from..]
        .iter()
        .filter(|x| x.step == RERUN_MARK && !x.run_id.contains(" job "))
        .filter_map(|x| x.run_id.split_once(" attempt ").map(|(id, _)| id))
        .collect();
    ids.iter()
        .map(|id| ids.iter().filter(|x| *x == id).count())
        .max()
        .unwrap_or(0)
}

/// `Waiting for a GitHub runner: …`, while the build does.
pub fn waiting_for_runner(r: &BuildRecord) -> Option<&str> {
    if r.finished() {
        return None;
    }
    let last = |step| r.runs.iter().rposition(|x| x.step == step);
    let at = last(WAITING_MARK).filter(|at| Some(*at) > last(RETRY_MARK))?;
    Some(r.runs[at].run_id.as_str()).filter(|s| !s.is_empty())
}

/// The reason a step shows: its own, or, for the running `build` step, what it waits for.
pub(super) fn step_reason(r: &BuildRecord, s: &ReleaseStep) -> String {
    if let Some(here) = super::local_run::built_here(r, &s.name) {
        return here;
    }
    match waiting_for_runner(r) {
        Some(w) if s.name == "build" && s.state == ReleaseStepState::Started => w.to_string(),
        _ => s.reason.clone(),
    }
}

/// `12 h`, `90 min` as `1 h 30 min`, `45 min`.
pub(super) fn span_of(minutes: u32) -> String {
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} min"),
    }
}

fn cancel_on_record(r: &BuildRecord) -> bool {
    let last = |step| r.runs.iter().rposition(|x| x.step == step);
    last(CANCEL_MARK) > last(RETRY_MARK)
}

/// What an ended, unsuccessful run calls for.
enum AfterRed {
    /// Nothing of the runner's: the run's end is the build's.
    Stands,
    /// The provider could not be asked: look again.
    Unread,
    /// Every failed job never got a runner: their names, and the runs with their attempts.
    Runnerless(Vec<String>, Vec<(String, u32)>),
    /// Every job that failed was built here: the runs with their attempts.
    AllHere(Vec<(String, u32)>),
    /// Jobs no runner took beside a failure of the build's own.
    Beside(Vec<Dropped>),
}

/// The jobs one provider run lost for want of a runner.
struct Dropped {
    run: String,
    attempt: u32,
    jobs: Vec<String>,
}

/// What [`Runner::runner_wait`] calls for.
enum Next {
    GiveUp(String),
    /// Pause until then, on the host's clock.
    Rest(u64),
    /// Ask now, then say this.
    Rerun(String),
}

/// A reading worth asking again: runs still going or being rerun, none yet, or a question a
/// rate limit or outage refused.
fn ci_waits(r: &super::ci_read::CiReading) -> bool {
    r.ci == Ci::Unknown && (r.pending || r.why == "no CI runs on it")
}

fn ended_of(o: Outcome, e: &RunEvidence) -> Ended {
    match o {
        Outcome::Ready => Ended::Ready,
        Outcome::FailedBeforeUpload => Ended::FailedBeforeUpload,
        Outcome::FailedAfterUpload => Ended::FailedAfterUpload,
        Outcome::Unconfirmed => Ended::Unconfirmed,
        Outcome::Cancelled => Ended::Cancelled {
            uploaded: e.upload_started
                || e.destinations
                    .iter()
                    .any(|d| d.state != DestinationState::NotAttempted),
        },
    }
}

fn outcome_of(e: Ended) -> ReleaseOutcome {
    match e {
        Ended::Ready => ReleaseOutcome::Ready,
        Ended::FailedBeforeUpload => ReleaseOutcome::FailedBeforeUpload,
        Ended::FailedAfterUpload => ReleaseOutcome::FailedAfterUpload,
        Ended::Unconfirmed => ReleaseOutcome::Unconfirmed,
        Ended::Cancelled { .. } => ReleaseOutcome::Cancelled,
    }
}

fn ended_of_record(r: &BuildRecord) -> Option<Ended> {
    Some(match r.outcome? {
        ReleaseOutcome::Ready => Ended::Ready,
        ReleaseOutcome::FailedBeforeUpload => Ended::FailedBeforeUpload,
        ReleaseOutcome::FailedAfterUpload => Ended::FailedAfterUpload,
        ReleaseOutcome::Unconfirmed => Ended::Unconfirmed,
        ReleaseOutcome::Cancelled => Ended::Cancelled {
            uploaded: r.steps.iter().any(|s| s.name == "destinations"),
        },
    })
}

fn done_of(s: ReleaseStepState) -> Done {
    match s {
        ReleaseStepState::Started => Done::Started,
        ReleaseStepState::Done => Done::Done,
        ReleaseStepState::Failed => Done::Failed,
        ReleaseStepState::Skipped => Done::Skipped,
    }
}

fn steps_of(r: &BuildRecord) -> Vec<(String, Done)> {
    r.steps
        .iter()
        .map(|s| (s.name.clone(), done_of(s.state)))
        .collect()
}

pub(super) fn run_of<'a>(r: &'a BuildRecord, step: &str) -> Option<&'a ReleaseProviderRun> {
    r.runs.iter().rev().find(|x| x.step == step)
}

impl Runner {
    fn world(&self) -> Result<Arc<World>, RunError> {
        self.ledger.world().map_err(infra)
    }

    pub(super) fn record(&self, job: &Job, build: u64) -> Result<BuildRecord, RunError> {
        self.world()?
            .release_of(job.project, &job.train.name, build)
            .cloned()
            .ok_or(RunError::NoSuchBuild(build))
    }

    pub(super) fn emit(&self, k: EventKind) -> Result<(), RunError> {
        self.ledger.emit(k).map_err(infra)
    }

    pub fn lock(&self, job: &Job) -> Result<LockGuard, RunError> {
        let key = lock_key(
            job.project.0,
            self.host.bump_branch(&job.train).as_deref(),
            &job.train.name,
        );
        self.locks.try_lock(&key).ok_or(RunError::Busy(key))
    }

    /// Start a build of the train and run it to an end. Blocks until it ends.
    pub fn start(&self, job: &Job) -> Result<Finished, RunError> {
        let _g = self.lock(job)?;
        self.start_locked(job)
    }

    fn start_locked(&self, job: &Job) -> Result<Finished, RunError> {
        let (_, _, _, d) = self.begin_locked(job, false)?;
        match d {
            Drive::Ended(f) => Ok(f),
            Drive::Paused => unreachable!("not asked to pause"),
        }
    }

    /// Take the lock, record the build and run the steps before `build` (the version, the
    /// bump and the tag), then stop. The rest is [`Runner::run_begun`], which can be on
    /// another thread: the caller learns here whether a gate refused.
    pub fn begin(&self, job: &Job) -> Result<Begun, RunError> {
        let guard = self.lock(job)?;
        let (build, version, tag, drive) = self.begin_locked(job, true)?;
        Ok(Begun {
            build,
            version,
            tag,
            drive,
            guard,
        })
    }

    /// Run a begun build to its end (or to the point a restart would resume from).
    pub fn run_begun(&self, job: &Job, build: u64) -> Result<Finished, RunError> {
        self.drive(job, build, None)
    }

    /// The decision a retry of `build` would take, without taking it.
    pub fn retry_plan(&self, job: &Job, build: u64) -> Result<(Retry, BuildRecord), RunError> {
        let r = self.record(job, build)?;
        let Some(ended) = ended_of_record(&r) else {
            return Err(RunError::Refused(format!(
                "build {build} has not ended; it cannot be retried"
            )));
        };
        let w = self.world()?;
        let plan = self.host.plan(&job.train, &w).map_err(infra)?;
        let next = plan
            .next_build
            .max(w.next_build_number(job.project, &job.train.name));
        // A cleared build's draft is gone, so its failed jobs have nowhere to upload to.
        let can = run_of(&r, "build").is_some() && r.visibility != ReleaseVisibility::Discarded;
        Ok((retry(ended, can, &r.version, next), r))
    }

    /// Ask the build to stop. A build nobody is running is driven here, so its provider run is
    /// stopped and its outcome recorded; one a thread is running sees the flag and stops.
    /// Returns `true` when this call ended the build.
    pub fn cancel(&self, job: &Job, build: u64) -> Result<bool, RunError> {
        let r = self.record(job, build)?;
        if r.finished() {
            return Err(RunError::Refused(format!(
                "build {build} has already ended ({}); there is nothing to cancel",
                r.outcome.map_or("no outcome", |o| o.name())
            )));
        }
        let key = build_key(job.project, &job.train.name, build);
        self.attach(&r, CANCEL_MARK, &RunRef("owner".into()))?;
        self.locks.ask_cancel(&key);
        match self.lock(job) {
            // Nobody is driving it: do it here.
            Ok(_g) => {
                self.drive(job, build, None)?;
                Ok(true)
            }
            Err(_) => Ok(false),
        }
    }

    fn begin_locked(
        &self,
        job: &Job,
        pause: bool,
    ) -> Result<(u64, String, String, Drive), RunError> {
        let w = self.world()?;
        let plan = self.host.plan(&job.train, &w).map_err(infra)?;
        // The version is decided before the number is recorded, so the record can name it. A
        // refusal is held and reported by the `version` step.
        let verdict = version_gate(&plan, job.version.as_deref());
        let (version, tag) = match &verdict {
            Ok(v) => (v.version.clone(), v.tag.clone()),
            Err(_) => {
                let v = job
                    .version
                    .clone()
                    .or_else(|| plan.default_version.clone())
                    .unwrap_or_else(|| "unknown".into());
                let t = fill_tag(&plan.tag_pattern, &plan.train, &v, Some(plan.next_build));
                (v, t)
            }
        };
        let build = plan
            .next_build
            .max(w.next_build_number(job.project, &job.train.name));
        let (base_sha, trigger) = match &job.pinned {
            Some(sha) if job.trigger == NIGHTLY_PINNED => (sha.clone(), job.trigger.clone()),
            Some(sha) => (sha.clone(), AFTER_RUN.to_string()),
            None => (self.host.local_sha().map_err(infra)?, job.trigger.clone()),
        };
        self.emit(EventKind::ReleaseBuildCreated {
            project: job.project,
            train: job.train.name.clone(),
            build,
            version: version.clone(),
            tag: tag.clone(),
            base_sha,
            trigger,
            previous_build: plan.newest.as_ref().and_then(|e| e.build),
            last_public: plan.last_public.as_ref().and_then(|e| e.build),
            landed: 0,
            incoming: 0,
            log_path: self
                .host
                .log_path(&job.train.name, build)
                .unwrap_or_default(),
        })?;
        if let Some(reason) = job
            .ci_override
            .as_deref()
            .map(str::trim)
            .filter(|x| !x.is_empty())
        {
            self.emit(EventKind::ReleaseCiOverrideRecorded {
                project: job.project,
                train: job.train.name.clone(),
                build,
                reason: reason.to_string(),
            })?;
        }
        let d = self.drive_to(job, build, verdict.err(), pause)?;
        Ok((build, version, tag, d))
    }

    /// Continue the builds of `project` that have no outcome, after a restart: from the
    /// events, never from memory, and never by starting a build. `job_of` says what each
    /// build's train is configured as now.
    pub fn resume(
        &self,
        project: ProjectId,
        job_of: &dyn Fn(&BuildRecord) -> Option<Job>,
    ) -> Vec<Result<Finished, RunError>> {
        let open: Vec<BuildRecord> = match self.world() {
            Ok(w) => w
                .releases
                .values()
                .filter(|r| r.project == project && !r.finished())
                .cloned()
                .collect(),
            Err(e) => return vec![Err(e)],
        };
        let mut out = vec![];
        for r in open {
            let Some(job) = job_of(&r) else { continue };
            let guard = match self.lock(&job) {
                Ok(g) => g,
                Err(e) => {
                    out.push(Err(e));
                    continue;
                }
            };
            out.push(self.drive(&job, r.build, None));
            drop(guard);
        }
        out
    }

    /// Retry a build that ended: after `failed-after-upload` run its failed jobs again into
    /// the same tag and draft when the provider can; otherwise (and always after
    /// `failed-before-upload`, whose tag and draft are gone) a new build of the same version
    /// with the next build number.
    pub fn retry(&self, job: &Job, build: u64) -> Result<Finished, RunError> {
        let _g = self.lock(job)?;
        self.retry_locked(job, build)
    }

    /// [`Runner::retry`] for a caller that holds the lock already.
    pub fn retry_locked(&self, job: &Job, build: u64) -> Result<Finished, RunError> {
        match self.ask_retry(job, build)? {
            Asked::Follow { .. } => self.drive(job, build, None),
            Asked::NewBuild { version, why } => self.start_locked(&Job {
                version: Some(version),
                trigger: retry_trigger(why.as_deref()),
                // A new build of a retry is of the tip.
                pinned: None,
                ..job.clone()
            }),
        }
    }

    /// The first half of a retry, for a caller that holds the lock: ask the provider for the
    /// rerun and open the build again, without following it. A provider that cannot be asked
    /// now (rate limit, outage, credential) is a refusal that changes nothing.
    pub fn ask_retry(&self, job: &Job, build: u64) -> Result<Asked, RunError> {
        let (decision, r) = self.retry_plan(job, build)?;
        let run = run_of(&r, "build").map(|x| RunRef(x.run_id.clone()));
        match decision {
            Retry::Refused(why) => Err(RunError::Refused(why)),
            Retry::NewBuild { version, .. } => Ok(Asked::NewBuild { version, why: None }),
            Retry::RerunSameTag if self.local_uploaded(&r) => Ok(Asked::NewBuild {
                version: r.version.clone(),
                why: Some(format!(
                    "build {build} uploaded from this Mac: a rerun on GitHub could upload it again"
                )),
            }),
            Retry::RerunSameTag => {
                let run = run.expect("a rerun needs a run");
                let who = match self.provider.name() {
                    "github-actions" => "GitHub",
                    other => other,
                };
                let done = match self.provider.rerun_reporting(&run) {
                    Ok(done) => done,
                    // It never will: a new build, the old tag and draft stay.
                    Err(e) if matches!(e.kind, ErrorKind::Invalid | ErrorKind::NotFound) => {
                        return Ok(Asked::NewBuild {
                            version: r.version.clone(),
                            why: Some(format!(
                                "{who} cannot rerun build {build}: {}",
                                refusal_of(&e)
                            )),
                        });
                    }
                    Err(e) => {
                        return Err(RunError::Refused(format!(
                            "{who} refused the rerun: {}",
                            refusal_of(&e)
                        )));
                    }
                };
                self.locks
                    .forget_cancel(&build_key(job.project, &job.train.name, build));
                self.attach(&r, "build", &done.run)?;
                self.attach(&r, RETRY_MARK, &done.run)?;
                // The failed step starts again; the steps before it stay done.
                let now = self.record(job, build)?;
                for st in now
                    .steps
                    .iter()
                    .filter(|s| s.state == ReleaseStepState::Failed)
                {
                    self.step_event(&now, &st.name, |project, train, build, step| {
                        EventKind::ReleaseStepStarted {
                            project,
                            train,
                            build,
                            step,
                        }
                    })?;
                }
                let not_rerun: Vec<String> = done
                    .refused
                    .iter()
                    .map(|(wf, e)| format!("{wf} was not rerun: {}", refusal_of(e)))
                    .collect();
                self.note(&now, &not_rerun).map_err(|s| infra(s.reason))?;
                Ok(Asked::Follow {
                    accepted: done.accepted,
                    not_rerun,
                })
            }
        }
    }

    fn attach(&self, r: &BuildRecord, step: &str, run: &RunRef) -> Result<(), RunError> {
        self.emit(EventKind::ReleaseProviderRunAttached {
            project: r.project,
            train: r.train.clone(),
            build: r.build,
            step: step.into(),
            provider: self.provider.name().into(),
            run_id: run.0.clone(),
            url: String::new(),
        })
    }

    fn attach_git(&self, r: &BuildRecord, step: &str, sha: &str) -> Result<(), RunError> {
        self.emit(EventKind::ReleaseProviderRunAttached {
            project: r.project,
            train: r.train.clone(),
            build: r.build,
            step: step.into(),
            provider: "git".into(),
            run_id: sha.into(),
            url: String::new(),
        })
    }

    pub(super) fn step_event(
        &self,
        r: &BuildRecord,
        step: &str,
        f: impl FnOnce(ProjectId, String, u64, String) -> EventKind,
    ) -> Result<(), RunError> {
        self.emit(f(r.project, r.train.clone(), r.build, step.into()))
    }

    /// Begin `step` unless it is done. `false`: it is done already.
    fn enter(&self, job: &Job, build: u64, step: &str) -> Result<bool, RunError> {
        let r = self.record(job, build)?;
        match r.steps.iter().find(|s| s.name == step).map(|s| s.state) {
            Some(ReleaseStepState::Done | ReleaseStepState::Skipped) => Ok(false),
            Some(ReleaseStepState::Started) => Ok(true),
            Some(ReleaseStepState::Failed) | None => {
                (self.hook)(&format!("step:{step}"));
                self.step_event(&r, step, |project, train, build, step| {
                    EventKind::ReleaseStepStarted {
                        project,
                        train,
                        build,
                        step,
                    }
                })?;
                Ok(true)
            }
        }
    }

    pub(super) fn done(&self, job: &Job, build: u64, step: &str) -> Result<(), RunError> {
        let r = self.record(job, build)?;
        self.step_event(&r, step, |project, train, build, step| {
            EventKind::ReleaseStepDone {
                project,
                train,
                build,
                step,
            }
        })
    }

    fn fail(&self, job: &Job, build: u64, step: &str, reason: &str) -> Result<(), RunError> {
        let r = self.record(job, build)?;
        self.step_event(&r, step, |project, train, build, step| {
            EventKind::ReleaseStepFailed {
                project,
                train,
                build,
                step,
                reason: reason.to_string(),
            }
        })
    }

    /// Run the build from where its record says it is, to an end.
    fn drive(
        &self,
        job: &Job,
        build: u64,
        version_refusal: Option<GateRefusal>,
    ) -> Result<Finished, RunError> {
        match self.drive_to(job, build, version_refusal, false)? {
            Drive::Ended(f) => Ok(f),
            Drive::Paused => unreachable!("not asked to pause"),
        }
    }

    /// [`Runner::drive`], stopping before the `build` step when `pause` is set.
    fn drive_to(
        &self,
        job: &Job,
        build: u64,
        version_refusal: Option<GateRefusal>,
        pause: bool,
    ) -> Result<Drive, RunError> {
        'drive: loop {
            let r = self.record(job, build)?;
            if r.finished() {
                return Ok(Drive::Ended(finished(&r)));
            }
            let at = match resume_from(&steps_of(&r)) {
                Resume::Complete => {
                    return self
                        .finish(job, build, Ended::Ready, vec![])
                        .map(Drive::Ended);
                }
                Resume::Failed(step) => {
                    let reason = r
                        .steps
                        .iter()
                        .find(|s| s.name == step)
                        .map(|s| s.reason.clone())
                        .unwrap_or_default();
                    let ended = self.ended_after(&r, step);
                    return self
                        .finish(job, build, ended, vec![reason])
                        .map(Drive::Ended);
                }
                Resume::At(step) => step,
            };
            if pause && at == "build" {
                return Ok(Drive::Paused);
            }
            if at == "bump" && job.train.branch_model == BranchModel::TagOnly {
                self.step_event(&r, "bump", |project, train, build, step| {
                    EventKind::ReleaseStepSkipped {
                        project,
                        train,
                        build,
                        step,
                    }
                })?;
                continue 'drive;
            }
            let res = match at {
                "releasable" | "gate" | "version" | "bump" | "push" => 'step: {
                    if let Some(stop) = self.cancel_before(job, build, at)? {
                        break 'step Err(stop);
                    }
                    if !self.enter(job, build, at)? {
                        continue 'drive;
                    }
                    let res = match at {
                        "releasable" => self.releasable(job, &r),
                        "gate" => self.gate(job, &r),
                        "version" => version_refusal
                            .as_ref()
                            .map_or(Ok(()), |g| Err(before(g.to_string()))),
                        "bump" => self.bump(job, &r),
                        _ => self.push(job, &r),
                    };
                    match res {
                        Ok(()) => {
                            self.done(job, build, at)?;
                            continue 'drive;
                        }
                        Err(stop) => Err(stop),
                    }
                }
                _ => self.settle(job, build),
            };
            match res {
                Ok(()) => continue 'drive,
                Err(stop) => {
                    // `settle` marks its own steps failed; the others are marked here.
                    let r = self.record(job, build)?;
                    // A cancel can stop a step before it was entered: nothing to mark then.
                    let open = r
                        .steps
                        .iter()
                        .any(|s| s.state == ReleaseStepState::Started && s.name == at);
                    let step = if matches!(at, "build" | "destinations" | "draft") {
                        None
                    } else {
                        Some(at)
                    };
                    if let (Some(step), true) = (step, open) {
                        self.fail(job, build, step, &stop.reason)?;
                    }
                    return self
                        .finish(job, build, stop.ended, vec![stop.reason])
                        .map(Drive::Ended);
                }
            }
        }
    }

    /// Where a failed step leaves the run, for a record that has no outcome yet (a restart
    /// between the failure and the outcome).
    fn ended_after(&self, r: &BuildRecord, step: &str) -> Ended {
        if !matches!(step, "build" | "destinations" | "draft") {
            return Ended::FailedBeforeUpload;
        }
        if super::local_run::in_doubt(r).is_some() {
            return Ended::Unconfirmed;
        }
        if self.local_uploaded(r) {
            return Ended::FailedAfterUpload;
        }
        let Some(run) = run_of(r, "build") else {
            return Ended::Unconfirmed;
        };
        match self.provider.outcome(&RunRef(run.run_id.clone())) {
            Ok(e) => classify(&e).map_or(Ended::Unconfirmed, |o| ended_of(o, &e)),
            Err(_) => Ended::Unconfirmed,
        }
    }

    /// The owner asked to cancel: the flag, or the mark that outlives a restart.
    pub(super) fn owner_cancelled(&self, job: &Job, build: u64) -> Result<bool, RunError> {
        let key = build_key(job.project, &job.train.name, build);
        Ok(self.locks.cancel_asked(&key) || cancel_on_record(&self.record(job, build)?))
    }

    /// The stop for a cancel seen before the step `at`, which is not the tag's to decide.
    fn cancel_before(&self, job: &Job, build: u64, at: &str) -> Result<Option<Stop>, RunError> {
        if !self.owner_cancelled(job, build)? {
            return Ok(None);
        }
        // A restart inside `push` may have left the tag out: then the step is closed and
        // `settle` decides.
        if at == "push" {
            let r = self.record(job, build)?;
            let interrupted = r
                .steps
                .iter()
                .any(|s| s.name == at && s.state == ReleaseStepState::Started);
            let mut out = run_of(&r, "push").is_some();
            if !out && interrupted {
                out = match self.host.tag_out(&r.tag) {
                    Ok(out) => out,
                    Err(e) => {
                        return Ok(Some(Stop {
                            reason: format!("cannot tell whether {} was pushed: {e}", r.tag),
                            ended: Ended::Unconfirmed,
                        }))
                    }
                };
                if out {
                    self.attach_git(&r, "push", &Self::tag_sha(&r))?;
                }
            }
            if out {
                self.done(job, build, at)?;
                return Ok(None);
            }
        }
        Ok(Some(cancelled(format_args!("before `{at}`"))))
    }

    /// The minute between two looks, ended early by a cancel. `true`: the owner cancelled.
    fn pause_or_cancel(&self, job: &Job, build: u64) -> Result<bool, Stop> {
        let seen = || {
            self.owner_cancelled(job, build)
                .map_err(|e| before(e.to_string()))
        };
        if seen()? {
            return Ok(true);
        }
        self.host.ci_pause(&|| seen().unwrap_or(false));
        seen()
    }

    fn releasable(&self, job: &Job, r: &BuildRecord) -> Result<(), Stop> {
        if let Some(path) = &job.train.notes_footer {
            let missing = self
                .host
                .file_missing(&r.base_sha, path)
                .map_err(|e| before(format!("cannot read the notes footer {path}: {e}")))?;
            if missing {
                return Err(before(format!(
                    "the notes footer {path} is not in the base commit"
                )));
            }
        }
        self.host.ask_for_secrets(&job.train);
        let secret = self
            .host
            .secret_missing(&job.train)
            .map_err(|e| before(format!("cannot check the secrets: {e}")))?;
        releasable(&destination_kinds(&job.train), secret.as_deref())
            .map_err(|g| before(g.to_string()))?;
        self.check_step_names(r)
    }

    /// Refuse a build whose mapped names no workflow of its base commit has, before there is
    /// anything to tag or draft (task 3857). A workflow that cannot be read refuses nothing.
    fn check_step_names(&self, r: &BuildRecord) -> Result<(), Stop> {
        let files = self.host.workflow_files(&r.base_sha);
        let Some(found) = self.provider.check_step_names(&files) else {
            return Ok(());
        };
        for why in &found.unread {
            tracing::warn!(train = %r.train, build = r.build, "step names not checked: {why}");
        }
        let file = self.host.registration_file();
        if !found.refused.is_empty() {
            return Err(before(format!(
                "no job or step of the workflow is named {}, mapped in `[release.steps]` of \
                 {file}; the workflow's jobs: {}",
                quoted(&found.refused),
                found.jobs.join(", ")
            )));
        }
        if found.missing.is_empty() {
            return Ok(());
        }
        self.note(
            r,
            &[format!(
                "no job or step of the workflows is named {} (`[release.steps]` of {file})",
                quoted(&found.missing)
            )],
        )
    }

    pub(super) fn note(&self, r: &BuildRecord, lines: &[String]) -> Result<(), Stop> {
        for line in lines {
            self.emit(EventKind::ReleaseNotesDrafted {
                project: r.project,
                train: r.train.clone(),
                build: r.build,
                text: line.clone(),
            })
            .map_err(|e| before(e.to_string()))?;
        }
        Ok(())
    }

    fn gate(&self, job: &Job, r: &BuildRecord) -> Result<(), Stop> {
        let w = self.world().map_err(|e| before(e.to_string()))?;
        let running = w
            .releases
            .values()
            .find(|x| {
                x.project == job.project
                    && x.train == job.train.name
                    && x.build != r.build
                    && !x.finished()
            })
            .map(|x| x.build);
        let unsynced = self.host.sync_local_base();
        // A pinned build is judged on its own commit (decision 3988).
        let (local_sha, pinned_on_base) = if is_pinned(r) {
            let on = self.host.on_remote_base(&r.base_sha).map_err(before)?;
            (r.base_sha.clone(), Some(on))
        } else {
            (self.host.local_sha().map_err(before)?, None)
        };
        let base_red = self.host.base_red().map_err(before)?;
        let remote_sha = self.host.remote_sha().map_err(before)?;
        let mut reading = self.host.ci_reading(&local_sha).map_err(before)?;
        // What MASON did to read it (a rerun of jobs that never got a runner) goes on record
        // even when the gate then waits.
        self.note(r, &reading.notes)?;
        // CI that is still running, being rerun or not yet started is waited for, up to the
        // train's bound (task 3060). A red or a real failure ends the wait at once; the
        // override skips it; the checks of `gate` are the same afterwards.
        let overridden = job
            .ci_override
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let max_polls = job.train.ci_wait.max_minutes;
        let (mut polls, mut empty, mut waited) = (0u32, 0u32, false);
        let mut timed_out = false;
        while !overridden && ci_waits(&reading) {
            if polls >= max_polls || empty > NO_RUNS_POLLS {
                timed_out = true;
                break;
            }
            if !waited {
                waited = true;
                (self.hook)("gate:waiting");
                self.note(
                    r,
                    &[format!(
                        "waiting for CI on {}: {} (up to {} min)",
                        &local_sha[..local_sha.len().min(10)],
                        reading.why,
                        max_polls
                    )],
                )?;
            }
            if self.pause_or_cancel(job, r.build)? {
                return Err(cancelled("while the gate waited for CI"));
            }
            polls += 1;
            reading = self.host.ci_reading(&local_sha).map_err(before)?;
            empty = if ci_waits(&reading) && !reading.pending {
                empty + 1
            } else {
                0
            };
            self.note(r, &reading.notes)?;
        }
        if waited {
            let how = if timed_out {
                format!("still not settled: {}", reading.why)
            } else {
                format!("{:?}", reading.ci)
            };
            self.note(
                r,
                &[format!("stopped waiting for CI after {polls} min: {how}")],
            )?;
        }
        let waited_for = timed_out.then_some(polls);
        let facts = GateFacts {
            base_red,
            remote_sha,
            ci: reading.ci.clone(),
            local_sha,
            running,
            ci_override: job.ci_override.clone(),
            pinned_on_base,
        };
        let log = gate(&facts).map_err(|mut g| {
            if g.gate == Gate::BaseNotRemote {
                if let Some(why) = &unsynced {
                    g.reason = format!("{why} ({})", g.reason);
                }
            }
            let mut more = if g.gate == mason_releases::release_run::Gate::CiNotGreen {
                super::ci_read::suffix(&reading)
            } else {
                String::new()
            };
            if let (Some(n), true) = (
                waited_for,
                g.gate == mason_releases::release_run::Gate::CiNotGreen,
            ) {
                more.push_str(&format!("; still waiting after {n} min"));
            }
            before(format!("{g}{more}"))
        })?;
        for line in log {
            self.emit(EventKind::ReleaseNotesDrafted {
                project: r.project,
                train: r.train.clone(),
                build: r.build,
                text: line,
            })
            .map_err(|e| before(e.to_string()))?;
        }
        Ok(())
    }

    fn bump(&self, job: &Job, r: &BuildRecord) -> Result<(), Stop> {
        let (t, v, b) = (&job.train, &r.version, r.build);
        let commit = if is_pinned(r) {
            self.host.bump_pinned(t, v, b, &r.tag, &r.base_sha)
        } else {
            self.host.bump(t, v, b, &r.tag, &r.base_sha)
        };
        let commit = commit.map_err(|e| before(format!("the version bump did not land: {e}")))?;
        // No commit: the files already hold the values, so no `bump` run is attached and the
        // tag goes on the base (`tag_sha`).
        match commit {
            Some(commit) => self
                .attach_git(r, "bump", &commit)
                .map_err(|e| before(e.to_string())),
            None => Ok(()),
        }
    }

    /// The sha the tag is on: the bump commit, or the base when there is none.
    pub(super) fn tag_sha(r: &BuildRecord) -> String {
        run_of(r, "bump").map_or_else(|| r.base_sha.clone(), |x| x.run_id.clone())
    }

    fn push(&self, job: &Job, r: &BuildRecord) -> Result<(), Stop> {
        let sha = Self::tag_sha(r);
        let rel = ReleaseRef {
            version: r.version.clone(),
            build: r.build,
            sha: sha.clone(),
            tag: r.tag.clone(),
        };
        // The draft first, so the workflows the tag fires have somewhere to upload.
        self.draft(job, r, &rel)?;
        if let Err(e) = self.host.push_tag(&r.tag, &sha) {
            return Err(before(format!("the tag {} was not pushed: {e}", r.tag)));
        }
        self.attach_git(r, "push", &sha).map_err(|e| Stop {
            reason: e.to_string(),
            // The tag is out: whatever it started is not ours to call unstarted.
            ended: Ended::Unconfirmed,
        })
    }

    /// Make the draft, waiting out a rate limit for up to the train's `ci_wait` or until the
    /// owner cancels. A rate-limited request did nothing, so asking again is safe; after an
    /// outage the draft may exist, so that fails at once.
    fn draft(&self, job: &Job, r: &BuildRecord, rel: &ReleaseRef) -> Result<(), Stop> {
        let max_polls = job.train.ci_wait.max_minutes;
        let mut polls = 0;
        let stopped = || cancelled("while the draft was waited for");
        loop {
            let Err(e) = self.provider.create_draft(rel) else {
                return Ok(());
            };
            if !matches!(e.kind, ErrorKind::RateLimited { .. }) || polls >= max_polls {
                return Err(before(format!("the draft could not be created: {e}")));
            }
            if polls == 0 {
                self.note(
                    r,
                    &[format!(
                        "waiting to create the draft: rate limited (up to {max_polls} min)"
                    )],
                )?;
            }
            if self.pause_or_cancel(job, r.build)? {
                return Err(stopped());
            }
            polls += 1;
        }
    }

    fn after_red(&self, run: &RunRef, here: &[String]) -> AfterRed {
        let mut failures = match self.provider.failures(run) {
            Ok(Some(f)) => f,
            Ok(None) => return AfterRed::Stands,
            Err(_) => return AfterRed::Unread,
        };
        // A job built here still reads as dropped on GitHub.
        let mut was_here = vec![];
        for x in &mut failures.runs {
            let n = x.failed.len();
            x.failed.retain(|j| !here.contains(&j.name));
            if x.failed.len() < n {
                was_here.push((x.id.clone(), x.attempt));
            }
        }
        let failed: Vec<_> = failures
            .runs
            .iter()
            .filter(|x| !x.failed.is_empty())
            .collect();
        let runnerless = |j: &&FailedJob| j.infra.as_deref() == Some(NEVER_GOT_A_RUNNER);
        // The draft job alone, red for lack of what was built here, is replaced too.
        let drafts = failed.iter().all(|x| x.failed.iter().all(|j| j.fills_draft));
        if !was_here.is_empty() && drafts {
            return AfterRed::AllHere(was_here);
        }
        if failed.is_empty() {
            return AfterRed::Stands;
        }
        if failed.iter().all(|x| only_for_want_of_a_runner(&x.failed)) {
            let mut names: Vec<String> = vec![];
            for j in failed.iter().flat_map(|x| &x.failed).filter(runnerless) {
                if !names.contains(&j.name) {
                    names.push(j.name.clone());
                }
            }
            let runs = failed.iter().map(|x| (x.id.clone(), x.attempt)).collect();
            return AfterRed::Runnerless(names, runs);
        }
        let all: Vec<FailedJob> = failed.iter().flat_map(|x| x.failed.clone()).collect();
        if !runnerless_beside_a_failure(&all) {
            return AfterRed::Stands;
        }
        let dropped = failed
            .iter()
            .map(|x| Dropped {
                run: x.id.clone(),
                attempt: x.attempt,
                jobs: x
                    .failed
                    .iter()
                    .filter(runnerless)
                    .map(|j| j.name.clone())
                    .collect(),
            })
            .filter(|d| !d.jobs.is_empty())
            .collect();
        AfterRed::Beside(dropped)
    }

    /// Ask for the dropped jobs alone, beside a failure that stands (task 4333). The runs now to
    /// be waited for, with the attempt each was on; none: the run's end is the build's.
    fn rerun_dropped(
        &self,
        job: &Job,
        build: u64,
        run: &RunRef,
        dropped: &[Dropped],
    ) -> Result<Vec<(String, u32)>, RunError> {
        if job.train.runner_wait.max_minutes == 0 {
            return Ok(vec![]);
        }
        let r = self.record(job, build)?;
        // Asked before a restart, and not yet shown.
        let shown: Vec<(String, u32)> = dropped
            .iter()
            .filter(|d| job_asked(&r, &d.run, d.attempt))
            .map(|d| (d.run.clone(), d.attempt))
            .collect();
        if !shown.is_empty() {
            return Ok(shown);
        }
        let mut wanted: Vec<(usize, &String)> = dropped
            .iter()
            .flat_map(|d| d.jobs.iter().map(|j| (job_reruns(&r, &d.run, j), j)))
            .filter(|(n, _)| *n < JOB_RERUNS)
            .collect();
        // The one asked for least goes first, so each has its turn.
        wanted.sort_by_key(|x| x.0);
        if wanted.is_empty() {
            return Ok(vec![]);
        }
        let names: Vec<String> = wanted.into_iter().map(|x| x.1.clone()).collect();
        let asked = match self.provider.rerun_jobs(run, &names) {
            Ok(asked) => asked,
            Err(e) => {
                let line = format!(
                    "{} {NEVER_GOT_A_RUNNER} and not rerun: {}",
                    names.join(", "),
                    refusal_of(&e)
                );
                self.note(&r, &[line]).map_err(|s| infra(s.reason))?;
                return Ok(vec![]);
            }
        };
        let mut awaiting = vec![];
        for (id, name) in &asked {
            let Some(d) = dropped.iter().find(|d| d.run == *id) else {
                continue;
            };
            self.attach(&r, RERUN_MARK, &job_mark(id, d.attempt + 1, name))?;
            awaiting.push((id.clone(), d.attempt));
        }
        if let Some(attempt) = awaiting.iter().map(|x| x.1 + 1).max() {
            let names: Vec<&str> = asked.iter().map(|x| x.1.as_str()).collect();
            let names = names.join(", ");
            let line = format!("{names} {NEVER_GOT_A_RUNNER}; rerunning alone, attempt {attempt}");
            self.note(&r, &[line]).map_err(|s| infra(s.reason))?;
            let waiting = format!("Waiting for a GitHub runner: {names} (attempt {attempt})");
            self.say_waiting(job, build, &waiting)?;
        }
        Ok(awaiting)
    }

    /// Ask the provider to run the dropped jobs `names` again, when the window for a runner
    /// allows it.
    fn ask_again(
        &self,
        job: &Job,
        build: u64,
        run: &RunRef,
        here: &[String],
        names: &[String],
        runs: &[(String, u32)],
    ) -> Result<Again, RunError> {
        let now = self.record(job, build)?;
        let dropped = names;
        let names = dropped.join(", ");
        let attempt = runs.iter().map(|x| x.1).max().unwrap_or(1);
        let asked = |(id, was): &(String, u32)| {
            let mark = rerun_mark(id, was + 1).0;
            now.runs
                .iter()
                .any(|x| x.step == RERUN_MARK && x.run_id == mark)
        };
        if runs.iter().all(asked) {
            // Asked before a restart, and not yet shown.
            return Ok(Again::Asked(run.clone(), runs.to_vec()));
        }
        let waiting = match self.runner_wait(job, build, &now, &names, attempt)? {
            Next::GiveUp(why) => return Ok(Again::Cannot(why)),
            Next::Rest(until) => return Ok(Again::Rest(until)),
            Next::Rerun(waiting) => waiting,
        };
        // With a job built here, "all failed jobs" would build it again: only the others are
        // asked for.
        let asked = if here.is_empty() {
            self.provider
                .rerun_failed(run)
                .map(|new| (new, runs.to_vec(), vec![]))
        } else {
            self.provider.rerun_jobs(run, dropped).map(|jobs| {
                let of = |id: &str| runs.iter().find(|x| x.0 == id).cloned();
                let asked = jobs.iter().filter_map(|(id, _)| of(id)).collect();
                (run.clone(), asked, jobs)
            })
        };
        let (new, runs, jobs) = match asked {
            Ok((_, runs, _)) if runs.is_empty() => {
                return Ok(Again::Cannot(format!(
                    "{names} {NEVER_GOT_A_RUNNER}; no job could be rerun"
                )))
            }
            Ok(x) => x,
            Err(err) => {
                return Ok(Again::Cannot(format!(
                    "{names} {NEVER_GOT_A_RUNNER}; the rerun was refused: {err}"
                )))
            }
        };
        for (id, name) in &jobs {
            let Some((_, was)) = runs.iter().find(|x| x.0 == *id) else {
                continue;
            };
            self.attach(&now, RERUN_MARK, &job_mark(id, was + 1, name))?;
        }
        for (id, was) in &runs {
            self.attach(&now, RERUN_MARK, &rerun_mark(id, was + 1))?;
        }
        self.note(
            &now,
            &[format!(
                "{names} {NEVER_GOT_A_RUNNER}; rerunning, attempt {}",
                attempt + 1
            )],
        )
        .map_err(|s| infra(s.reason))?;
        self.say_waiting(job, build, &waiting)?;
        Ok(Again::Asked(new, runs))
    }

    /// What the window for a runner calls for now that attempt `attempt` of the jobs `names`
    /// ended with none: a rerun, a pause (recorded, and said) or the end (task 3822).
    fn runner_wait(
        &self,
        job: &Job,
        build: u64,
        r: &BuildRecord,
        names: &str,
        attempt: u32,
    ) -> Result<Next, RunError> {
        let max = job.train.runner_wait.max_minutes;
        if max == 0 {
            return Ok(Next::GiveUp(format!(
                "{names} {NEVER_GOT_A_RUNNER}, on attempt {attempt}"
            )));
        }
        let now = self.host.now_ms();
        let (from, since) = match window_of(r) {
            Some(w) => w,
            None => {
                self.attach(r, WINDOW_MARK, &RunRef(now.to_string()))?;
                (r.runs.len(), now)
            }
        };
        let asked_before = reruns_since(r, from);
        let end = since + u64::from(max) * MINUTE_MS;
        let next = attempt + 1;
        // A pause begun before a restart ends when it would have.
        let recorded = r.runs[from..]
            .iter()
            .filter(|x| x.step == DUE_MARK)
            .filter_map(|x| x.run_id.split_once(' '))
            .find(|(n, _)| n.parse() == Ok(next))
            .and_then(|(_, ms)| ms.parse::<u64>().ok());
        let pause = RERUN_PAUSES_MIN[asked_before.min(RERUN_PAUSES_MIN.len() - 1)];
        let due = recorded.unwrap_or(now + pause * MINUTE_MS);
        // No rerun is asked for after the window.
        let closed = due.max(now) > end;
        if closed && now >= end {
            return Ok(Next::GiveUp(format!(
                "{names} {NEVER_GOT_A_RUNNER} in {}, {} attempts",
                span_of(max),
                asked_before + 1
            )));
        }
        let until = mason_core::local_time::hm(end, crate::localtime::offset_min_at(end));
        let waiting =
            format!("Waiting for a GitHub runner: {names} (attempt {next}, until {until})");
        if !closed && due <= now {
            return Ok(Next::Rerun(waiting));
        }
        if !closed && recorded.is_none() {
            self.attach(r, DUE_MARK, &RunRef(format!("{next} {due}")))?;
        }
        self.say_waiting(job, build, &waiting)?;
        Ok(Next::Rest(if closed { end } else { due }))
    }

    /// Record what the build says while it waits for a runner, when that changes; `""` ends it.
    pub(super) fn say_waiting(&self, job: &Job, build: u64, text: &str) -> Result<(), RunError> {
        let r = self.record(job, build)?;
        if waiting_for_runner(&r).unwrap_or("") == text {
            return Ok(());
        }
        self.attach(&r, WAITING_MARK, &RunRef(text.into()))?;
        if !text.is_empty() {
            self.note(&r, &[text.to_string()])
                .map_err(|s| infra(s.reason))?;
        }
        Ok(())
    }

    /// End the wait when every job it names is past `Pending`.
    fn stop_waiting(&self, job: &Job, build: u64, run: &RunRef) -> Result<(), RunError> {
        let r = self.record(job, build)?;
        let Some(said) = waiting_for_runner(&r) else {
            return Ok(());
        };
        let Ok(seen) = self.provider.poll(run) else {
            return Ok(());
        };
        // A job is `<workflow> / <name>`.
        let mut named = seen
            .jobs
            .iter()
            .filter(|j| said.contains(j.name.split_once(" / ").map_or(&*j.name, |x| x.1)))
            .peekable();
        if named.peek().is_some() && named.all(|j| j.state != RunState::Pending) {
            self.say_waiting(job, build, "")?;
        }
        Ok(())
    }

    /// The run's failed jobs and why, as far as the provider knows (`name: reason at step
    /// "...": error; ...`), those that failed of their own first, and the job whose log says
    /// most: the first that failed of its own, else the first that had a runner.
    fn failed_jobs(&self, run: &RunRef, here: &[String]) -> Option<(String, Option<String>)> {
        let failures = self.provider.failures(run).ok()??;
        let mut all: Vec<&FailedJob> = failures.runs.iter().flat_map(|x| &x.failed).collect();
        all.retain(|j| !here.contains(&j.name));
        all.sort_by_key(|j| j.infra.is_some());
        let mut jobs: Vec<String> = vec![];
        for j in &all {
            let mut job = format!("{}: {}", j.name, j.infra.as_deref().unwrap_or("failed"));
            if let Some(step) = &j.step {
                job = format!("{job} at step \"{}\"", short(step));
            }
            if let Some(error) = &j.error {
                job = format!("{job}: {}", shown_error(error));
            }
            if !jobs.contains(&job) {
                jobs.push(job);
            }
        }
        let tell = all.iter().find(|j| j.infra.is_none()).or_else(|| {
            all.iter()
                .find(|j| j.infra.as_deref() != Some(NEVER_GOT_A_RUNNER))
        });
        (!jobs.is_empty()).then(|| (jobs.join("; "), tell.map(|j| j.name.clone())))
    }

    /// Keep the end of the failed job's log at the build's `log_path`, without its secrets
    /// (task 3853). `Some`: what to add to the build's reason because it could not be.
    fn keep_log(&self, r: &BuildRecord, run: &RunRef, job: &str) -> Option<String> {
        if r.log_path.is_empty() {
            return None;
        }
        let (text, lost) = match self.provider.failed_job_log(run, job) {
            Ok(Some(log)) => (format!("== {job} ==\n{log}\n"), false),
            Ok(None) => return None,
            // The detail goes in the file: its words must not class the failure.
            Err(e) => (format!("the log of {job} could not be read: {e}\n"), true),
        };
        let path = std::path::Path::new(&r.log_path);
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(path, mason_core::redact::secrets(&text).0));
        if let Err(e) = &written {
            tracing::warn!(train = %r.train, build = r.build, "release log not kept: {e}");
        }
        match (lost, written) {
            (true, _) => Some(format!("the log of {job} could not be read")),
            (false, Err(_)) => Some(format!("the log of {job} could not be kept")),
            (false, Ok(())) => None,
        }
    }

    /// Every run a rerun was asked for is on a higher attempt than it was.
    fn rerun_seen(&self, run: &RunRef, awaiting: &[(String, u32)]) -> bool {
        let Ok(Some(f)) = self.provider.failures(run) else {
            return false;
        };
        awaiting
            .iter()
            .all(|(id, was)| f.runs.iter().any(|x| x.id == *id && x.attempt > *was))
    }

    /// Put [`shipped`] on record, before the outcome closes the record. Best effort: what is
    /// not recorded is shown as not known.
    fn record_shipped(&self, job: &Job, build: u64, e: &RunEvidence, run: &RunRef) {
        let Ok(r) = self.record(job, build) else {
            return;
        };
        let failures = (e.run != RunEnd::Succeeded)
            .then(|| self.provider.failures(run).ok().flatten())
            .flatten();
        for (name, why) in shipped(&r, e, failures.as_ref()) {
            let state = r.steps.iter().find(|s| s.name == name).map(|s| s.state);
            let restart = match state {
                None => true,
                Some(ReleaseStepState::Started) => false,
                Some(ReleaseStepState::Failed) if why.is_none() => true,
                Some(_) => continue,
            };
            if restart {
                let started = self.step_event(&r, &name, |project, train, build, step| {
                    EventKind::ReleaseStepStarted {
                        project,
                        train,
                        build,
                        step,
                    }
                });
                if started.is_err() {
                    continue;
                }
            }
            let _ = match why {
                Some(why) => self.fail(job, build, &name, &why),
                None => self.done(job, build, &name),
            };
        }
    }

    /// The `build`, `destinations` and `draft` steps: follow the provider's run to its end.
    fn settle(&self, job: &Job, build: u64) -> Result<(), Stop> {
        let unconfirmed = |reason: String| Stop {
            reason,
            ended: Ended::Unconfirmed,
        };
        let r = self
            .record(job, build)
            .map_err(|e| unconfirmed(e.to_string()))?;
        let rel = ReleaseRef {
            version: r.version.clone(),
            build: r.build,
            sha: Self::tag_sha(&r),
            tag: r.tag.clone(),
        };
        let enter = |s| {
            self.enter(job, build, s)
                .map_err(|e| unconfirmed(e.to_string()))
        };
        // A step already ended (a re-run into the same tag) is not ended twice.
        let open = |s: &str| {
            self.record(job, build)
                .map(|r| {
                    r.steps
                        .iter()
                        .any(|x| x.name == s && x.state == ReleaseStepState::Started)
                })
                .map_err(|e| unconfirmed(e.to_string()))
        };
        let fail = |s: &str, why: &str| {
            if open(s)? {
                self.fail(job, build, s, why)
                    .map_err(|e| unconfirmed(e.to_string()))?;
            }
            Ok(())
        };
        let ok = |s: &str| {
            if open(s)? {
                self.done(job, build, s)
                    .map_err(|e| unconfirmed(e.to_string()))?;
            }
            Ok(())
        };

        self.recover_local(job, build)
            .map_err(|e| unconfirmed(e.to_string()))?;
        enter("build")?;
        let now = self
            .record(job, build)
            .map_err(|e| unconfirmed(e.to_string()))?;
        if let Some(why) = super::local_run::in_doubt(&now) {
            fail("build", &why)?;
            return Err(unconfirmed(why));
        }
        // A log an earlier attempt left is not this one's.
        if !r.log_path.is_empty() {
            let _ = std::fs::remove_file(&r.log_path);
        }
        // The run: the one recorded, else the provider's own for this tag, else a new one.
        let run = match run_of(&r, "build") {
            Some(x) => RunRef(x.run_id.clone()),
            None => {
                let found = self
                    .provider
                    .locate(&rel.tag, &rel.sha)
                    .and_then(|l| match l {
                        Some(x) => Ok(x),
                        None => self.provider.start(&rel),
                    });
                match found {
                    Ok(x) => {
                        self.attach(&r, "build", &x)
                            .map_err(|e| unconfirmed(e.to_string()))?;
                        x
                    }
                    Err(e) => {
                        let why = format!("the build could not be started or found: {e}");
                        fail("build", &why)?;
                        return Err(unconfirmed(why));
                    }
                }
            }
        };
        let mut started = Instant::now();
        let key = build_key(r.project, &r.train, r.build);
        let mut run = run;
        let mut cancel_sent = false;
        // The runs a rerun was asked for, with the attempt each was on: until the provider
        // shows a higher one, the ended state it reports is the old attempt's.
        let mut awaiting: Vec<(String, u32)> = vec![];
        // In a pause between reruns: when it ends, on the host's clock.
        let mut rest_until: Option<u64> = None;
        // The jobs that never got a runner and were not rerun, for the recorded reason.
        let mut runnerless: Option<String> = None;
        let mut evidence = loop {
            // Nothing is asked of the provider during a pause; a cancel ends it at once.
            if let Some(until) = rest_until {
                if !self.locks.cancel_asked(&key) && self.host.now_ms() < until {
                    // A pause is not time the build had to end in.
                    started = Instant::now();
                    (self.hook)("resting");
                    self.host.rest(self.poll);
                    continue;
                }
                rest_until = None;
            }
            (self.hook)("polling");
            if !cancel_sent && self.locks.cancel_asked(&key) {
                let sent = self.provider.cancel(&run);
                // A rerun that has not shown up yet has nothing to stop: ask again then.
                cancel_sent = awaiting.is_empty() || matches!(sent, Ok(true));
            }
            if !awaiting.is_empty() && self.rerun_seen(&run, &awaiting) {
                awaiting.clear();
            }
            if awaiting.is_empty() {
                match self.provider.outcome(&run) {
                    Ok(mut e) if e.run != RunEnd::Running => {
                        if e.run == RunEnd::Succeeded {
                            break e;
                        }
                        let now = self
                            .record(job, build)
                            .map_err(|e| unconfirmed(e.to_string()))?;
                        let here = super::local_run::passed(&now);
                        let (names, runs) = match self.after_red(&run, &here) {
                            AfterRed::Stands => break e,
                            AfterRed::Unread => (None, vec![]),
                            AfterRed::Beside(dropped) => {
                                let now = self
                                    .record(job, build)
                                    .map_err(|e| unconfirmed(e.to_string()))?;
                                if self.locks.cancel_asked(&key) || cancel_on_record(&now) {
                                    e.run = RunEnd::Cancelled;
                                    break e;
                                }
                                awaiting = self
                                    .rerun_dropped(job, build, &run, &dropped)
                                    .map_err(|e| unconfirmed(e.to_string()))?;
                                if awaiting.is_empty() {
                                    break e;
                                }
                                started = Instant::now();
                                (None, vec![])
                            }
                            AfterRed::AllHere(runs) => (Some(vec![]), runs),
                            AfterRed::Runnerless(names, runs) => (Some(names), runs),
                        };
                        // Only jobs GitHub had no runner for are left.
                        if let Some(names) = names {
                            let now = self
                                .record(job, build)
                                .map_err(|e| unconfirmed(e.to_string()))?;
                            if self.locks.cancel_asked(&key) || cancel_on_record(&now) {
                                e.run = RunEnd::Cancelled;
                                break e;
                            }
                            let plan = self
                                .local_plan(job, build, &run, &names, false)
                                .map_err(|e| unconfirmed(e.to_string()))?;
                            let uploaded = self.local_uploaded(&now);
                            let mut to_build = plan.build;
                            let mut bounded = !uploaded;
                            if to_build.is_empty() {
                                if plan.left.is_empty() && !here.is_empty() {
                                    match self.provider.settled_with(&run, &here) {
                                        Ok(Some(all)) if all.run == RunEnd::Succeeded => {
                                            if let Err(why) =
                                                self.fill_draft(job, &now, &run, &rel)
                                            {
                                                let why =
                                                    format!("the draft was not filled: {why}");
                                                fail("build", &why)?;
                                                return Err(Stop {
                                                    reason: why,
                                                    ended: Ended::FailedAfterUpload,
                                                });
                                            }
                                            e = all;
                                            e.draft_complete = true;
                                            break e;
                                        }
                                        Ok(Some(all)) if all.run == RunEnd::Running => {}
                                        Ok(_) => break e,
                                        Err(_) => {}
                                    }
                                    std::thread::sleep(self.poll);
                                    continue;
                                }
                                // With no dropped job left, those built here are what
                                // GitHub skipped the others for.
                                let ask = if names.is_empty() { &here } else { &names };
                                let asked = if uploaded {
                                    Again::Cannot(
                                        "this Mac has uploaded, so GitHub is not asked again"
                                            .into(),
                                    )
                                } else {
                                    self.ask_again(job, build, &run, &here, ask, &runs)
                                        .map_err(|e| unconfirmed(e.to_string()))?
                                };
                                match asked {
                                    Again::Asked(new, runs) => {
                                        if new != run {
                                            self.attach(&now, "build", &new)
                                                .map_err(|e| unconfirmed(e.to_string()))?;
                                            run = new;
                                        }
                                        awaiting = runs;
                                        started = Instant::now();
                                    }
                                    Again::Rest(until) => {
                                        rest_until = Some(until);
                                        continue;
                                    }
                                    Again::Cannot(why) => {
                                        let last = self
                                            .local_plan(job, build, &run, &names, true)
                                            .map_err(|e| unconfirmed(e.to_string()))?;
                                        if last.build.is_empty() {
                                            let now = self
                                                .record(job, build)
                                                .map_err(|e| unconfirmed(e.to_string()))?;
                                            let here_why = self.local_why(&now, &last.left);
                                            runnerless = Some(if here_why.is_empty() {
                                                why
                                            } else {
                                                format!("{why}; {here_why}")
                                            });
                                            e.run = RunEnd::Failed;
                                            break e;
                                        }
                                        to_build = last.build;
                                        bounded = false;
                                    }
                                }
                            }
                            if !to_build.is_empty() {
                                if !plan.left.is_empty() {
                                    let line = format!(
                                        "{} still needs GitHub",
                                        plan.left.join(", ")
                                    );
                                    self.note(&now, &[line])
                                        .map_err(|s| unconfirmed(s.reason))?;
                                }
                                match self
                                    .build_here(job, build, &run, &to_build, bounded)
                                    .map_err(|e| unconfirmed(e.to_string()))?
                                {
                                    Some(LocalEnd::Cancelled) => {
                                        e.run = RunEnd::Cancelled;
                                        break e;
                                    }
                                    Some(LocalEnd::Unconfirmed(why)) => {
                                        fail("build", &why)?;
                                        return Err(unconfirmed(why));
                                    }
                                    None => {}
                                }
                                // Time spent building here is not time the run had.
                                started = Instant::now();
                                continue;
                            }
                        }
                    }
                    // The attempt is going: once its jobs have a runner it no longer waits.
                    Ok(_) => self
                        .stop_waiting(job, build, &run)
                        .map_err(|e| unconfirmed(e.to_string()))?,
                    Err(e) if e.kind == ErrorKind::NotFound => {
                        let why = format!("the provider no longer knows the run: {e}");
                        fail("build", &why)?;
                        return Err(unconfirmed(why));
                    }
                    // An outage: keep looking until the wait is up.
                    Err(_) => {}
                }
            }
            if started.elapsed() > self.wait {
                let why = "the build was not seen to end in time".to_string();
                fail("build", &why)?;
                return Err(unconfirmed(why));
            }
            std::thread::sleep(self.poll);
        };
        // What was uploaded from here counts, however the run ended.
        let now = self
            .record(job, build)
            .map_err(|e| unconfirmed(e.to_string()))?;
        let here = super::local_run::passed(&now);
        if !here.is_empty() {
            if let Ok(Some(all)) = self.provider.settled_with(&run, &here) {
                evidence.destinations = all.destinations;
                evidence.upload_started |= all.upload_started;
            }
        }
        evidence.upload_started |= self.local_uploaded(&now);
        if let Ok(list) = self.provider.artifacts(&run) {
            for a in list {
                let _ = self.emit(EventKind::ReleaseArtifactRecorded {
                    project: r.project,
                    train: r.train.clone(),
                    build: r.build,
                    name: a.name,
                    location: a.url,
                });
            }
        }
        let class = classify(&evidence).unwrap_or(Outcome::Unconfirmed);
        let ended = ended_of(class, &evidence);
        let stop = |why: String| Stop { reason: why, ended };
        let judged = (|| {
            if evidence.run != RunEnd::Succeeded {
                let mut why = format!("the build run ended {:?}", evidence.run);
                if let Some(jobs) = &runnerless {
                    why = format!("{why}: {jobs}");
                } else if evidence.run == RunEnd::Failed {
                    if let Some((jobs, tell)) = self.failed_jobs(&run, &here) {
                        why = format!("{why}: {jobs}");
                        if let Some(lost) = tell.and_then(|j| self.keep_log(&r, &run, &j)) {
                            why = format!("{why}; {lost}");
                        }
                    }
                }
                fail("build", &why)?;
                return Err(stop(why));
            }
            ok("build")?;
            if enter("destinations")? {
                let bad: Vec<String> = evidence
                    .destinations
                    .iter()
                    .filter(|d| {
                        matches!(
                            d.state,
                            DestinationState::Failed | DestinationState::Unconfirmed
                        )
                    })
                    .map(|d| format!("{} is {:?}", d.name, d.state))
                    .collect();
                if bad.is_empty() {
                    ok("destinations")?;
                } else {
                    let why = bad.join(", ");
                    fail("destinations", &why)?;
                    return Err(stop(why));
                }
            }
            if enter("draft")? {
                // The draft is there, complete, and carries every asset the train expects.
                let seen = self.provider.visibility(&rel.tag);
                let present = matches!(seen, Ok(Visibility::Draft | Visibility::Published));
                if !present || !evidence.draft_complete {
                    let why = match seen {
                        Ok(Visibility::Missing) => "the draft is gone".to_string(),
                        Err(e) => format!("the draft could not be looked up: {e}"),
                        _ => self.incomplete_draft(&r, &run),
                    };
                    fail("draft", &why)?;
                    return Err(Stop {
                        reason: why,
                        ended: if ended == Ended::Ready {
                            Ended::FailedAfterUpload
                        } else {
                            ended
                        },
                    });
                }
                let ended = if ended == Ended::Ready {
                    Ended::FailedAfterUpload
                } else {
                    ended
                };
                let want = mason_releases::assets::expected(&job.train, &rel.version, r.build);
                let assets = match self.provider.draft_assets(&rel.tag) {
                    Ok(a) => a,
                    // A provider that cannot list assets passes a train that expects none.
                    Err(e) if want.is_empty() && e.kind == ErrorKind::Invalid => vec![],
                    Err(e) => {
                        let why = format!("the assets of the draft could not be listed: {e}");
                        fail("draft", &why)?;
                        return Err(Stop { reason: why, ended });
                    }
                };
                for a in &assets {
                    self.emit(EventKind::ReleaseAssetRecorded {
                        project: r.project,
                        train: r.train.clone(),
                        build: r.build,
                        name: a.name.clone(),
                        location: a.url.clone(),
                        size: a.size,
                        sha256: a.sha256.clone().unwrap_or_default(),
                    })
                    .map_err(|e| unconfirmed(e.to_string()))?;
                }
                let have: Vec<String> = assets.iter().map(|a| a.name.clone()).collect();
                let found =
                    mason_releases::assets::check(&want, &have, job.train.assets.require_signed);
                if !found.ok() {
                    let why = found.reason();
                    fail("draft", &why)?;
                    return Err(Stop { reason: why, ended });
                }
                ok("draft")?;
            }
            Ok(())
        })();
        // A build that ends well records nothing here, unless an earlier attempt did.
        let earlier = self.record(job, build).is_ok_and(|r| {
            r.steps
                .iter()
                .any(|s| s.name.starts_with(DEST_STEP) || s.name.starts_with(JOB_STEP))
        });
        if judged.is_err() || earlier {
            self.record_shipped(job, build, &evidence, &run);
        }
        judged
    }

    /// Why a run that succeeded left the draft incomplete. A job mapped to `draft` that was
    /// never seen is told apart from one that did not succeed.
    fn incomplete_draft(&self, r: &BuildRecord, run: &RunRef) -> String {
        match self.provider.draft_unseen(run) {
            Ok(Some(u)) => format!(
                "no job or step named {} (mapped to `draft` in `[release.steps]`) was seen; the \
                 jobs that ran: {}. Correct the names in {}, then `mason release retry {}` \
                 checks the draft again",
                quoted(&u.mapped),
                u.jobs.join(", "),
                self.host.registration_file(),
                r.id.0
            ),
            _ => "the workflow did not complete the draft".to_string(),
        }
    }

    /// Clean up for how the run ended, and record the outcome. Cleanup errors are listed in
    /// the outcome's errors; they never change what the outcome is.
    fn finish(
        &self,
        job: &Job,
        build: u64,
        ended: Ended,
        mut errors: Vec<String>,
    ) -> Result<Finished, RunError> {
        let r = self.record(job, build)?;
        errors.retain(|e| !e.is_empty());
        let run = run_of(&r, "build").map(|x| RunRef(x.run_id.clone()));
        let pushed = run_of(&r, "push").is_some();
        let mut ended = ended;
        // "Nothing was uploaded" is not decided while a run may still be going.
        if matches!(
            ended,
            Ended::FailedBeforeUpload | Ended::Cancelled { uploaded: false }
        ) && pushed
        {
            let still = match &run {
                Some(x) => self
                    .provider
                    .outcome(x)
                    .map(|e| classify(&e).is_none())
                    .unwrap_or(true),
                None => true,
            };
            if still {
                errors.push("the tag is pushed and the run is not known to have ended".into());
                ended = Ended::Unconfirmed;
            }
        }
        let c = cleanup(Some(ended)).expect("an ended build");
        if c.delete_draft {
            let by = if run.is_some() {
                DeleteBy::RunnerFailedBeforeUpload
            } else {
                DeleteBy::RunnerNeverStarted
            };
            match self.provider.delete_draft(&r.tag, by) {
                Ok(()) => {}
                Err(e) if e.kind == ErrorKind::NotFound => {}
                Err(e) => errors.push(format!("the draft of {} was not deleted: {e}", r.tag)),
            }
        }
        // Only a tag the runner pushed is its to delete: a push that was refused because the
        // tag exists is somebody else's tag.
        if c.delete_tag && pushed {
            if let Err(e) = self.host.delete_tag(&r.tag) {
                errors.push(format!("the tag {} was not deleted: {e}", r.tag));
            }
        }
        if c.revert_bump {
            if let Some(b) = run_of(&r, "bump") {
                if let Err(e) = self.host.revert_bump(&b.run_id) {
                    errors.push(format!("the bump {} was not reverted: {e}", b.run_id));
                }
            }
        }
        if c.mark_draft_failed {
            self.emit(EventKind::ReleaseVisibilityChanged {
                project: r.project,
                train: r.train.clone(),
                build: r.build,
                visibility: ReleaseVisibility::Failed,
                observed: "the build failed after upload; the draft is kept".into(),
            })?;
        }
        let outcome = outcome_of(ended);
        if matches!(ended, Ended::Cancelled { .. }) {
            self.emit(EventKind::ReleaseCancelled {
                project: r.project,
                train: r.train.clone(),
                build: r.build,
                reason: errors.join("; "),
            })?;
        } else {
            self.emit(EventKind::ReleaseOutcomeRecorded {
                project: r.project,
                train: r.train.clone(),
                build: r.build,
                outcome,
                errors,
            })?;
        }
        // The cap on the train's drafts runs after a ready build and never fails it.
        if outcome == ReleaseOutcome::Ready {
            let (_, errs) = super::drafts::enforce(
                self.ledger.as_ref(),
                self.provider.as_ref(),
                self.host.as_ref(),
                r.project,
                &r.train,
                job.train.drafts.keep,
            );
            for e in errs {
                tracing::warn!(train = %r.train, build = r.build, "draft cap: {e}");
            }
        }
        Ok(finished(&self.record(job, build)?))
    }
}

fn finished(r: &BuildRecord) -> Finished {
    Finished {
        build: r.build,
        version: r.version.clone(),
        tag: r.tag.clone(),
        outcome: r.outcome.unwrap_or(ReleaseOutcome::Unconfirmed),
        errors: r.errors.clone(),
    }
}
