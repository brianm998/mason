// SPDX-License-Identifier: GPL-3.0-or-later

//! A remote executor: run a suite or a check on GitHub Actions instead of on this machine and
//! hand back what a local run would (#697).
//!
//! Only *where* a command runs changes. The caller gets the exit code, the combined output and
//! the results file back exactly as a local step host would give them, so parsing, verdicts,
//! evidence, reruns and the rest are the same code. The pieces:
//!
//! - [`executor_for`]: the one function that says where a run goes. It answers `Local` for every
//!   run (#698 replaces it with the real decision), unless a test forces a project remote.
//! - [`snapshot`]: a commit of exactly what a local run would see (the worktree's uncommitted and
//!   untracked files included), built with a temporary index so the worktree, its index and its
//!   `HEAD` are untouched. **Trust overlay:** the workflow file in it is the base branch's copy,
//!   every other file under `.github/workflows/` is removed, and `.mason/run.json` is written
//!   from the pinned definition. The runner is told nothing about how it is judged by the task's
//!   own tree.
//! - [`execute`]: push the snapshot to `refs/heads/mason/run/<project>/<id>`, find the run it
//!   started by head SHA, poll it (ETag and backoff, [`Poller`]), download the artifact, delete
//!   the ref. A record next to the log lets a daemon that restarts collect the same run.
//!
//! The artifact is read with the system `unzip` (macOS and the Linux runners have it): no crate
//! is added and `deny.toml` stays as it is. Only three named members are extracted, and only
//! if they are regular files, because the zip is the runner's output and so untrusted.

use crate::config::{ProjectCfg, RemoteCfg};
use crate::daemon::{now_ms, Daemon};
use crate::submit::BranchWorkflows;
use mason_adapter_api::github_budget::{self, Priority};
use mason_adapter_api::http::{Curl, Http};
use mason_adapter_api::service::{ErrorKind, Observed, PollEvent, Poller};
use mason_adapters::github::{ActionRun, GitHub, TokenRef};
use mason_landing::git;
use mason_step_host::registry::{read_kv, write_kv};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The artifact a run uploads.
pub const ARTIFACT: &str = "mason-run";
/// The workflow's job that runs the command (the one a runner has to pick up).
pub const RUN_JOB: &str = "run";

// ---- where a run goes -------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Executor {
    /// Under a step host on this machine: today's code, unchanged.
    Local,
    /// On GitHub Actions, on a runner of this kind.
    GitHub { runs_on: String },
    /// On another Mac running `masond` as a node: `nid` is its stable id, `name` what the owner
    /// calls it. Nothing produces it until placement can (the multi-machine plan, phase 2).
    Node { nid: String, name: String },
}

impl Executor {
    /// Does the run leave this machine, so that it needs none of this Mac's `compile` or
    /// `test-suite` slots and no CPU or heat gate?
    pub fn is_off_machine(&self) -> bool {
        !matches!(self, Executor::Local)
    }

    /// The executor a placement decision names.
    pub fn of_place(p: crate::place::Place) -> Executor {
        match p {
            crate::place::Place::GitHub { runs_on, .. } => Executor::GitHub { runs_on },
            crate::place::Place::Node { nid, name, .. } => Executor::Node { nid, name },
            crate::place::Place::Local { .. } => Executor::Local,
        }
    }
}

/// What is being run, for the decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Suite,
    Check,
}

/// Where this run goes: [`crate::place::decide`] for a suite (`place` names the suite and, for a
/// task's own run, the task). A run no task owns (a landing batch or its bisect halves, a base
/// run, a debt) has `None` for the task and follows the global switch and the suite's own rules:
/// a batch spans tasks, so no one task's choice can decide it (#702). Without a suite it stays
/// here. A test can force a project remote (`MASON_TEST_FORCE_REMOTE=1` in the daemon's own
/// environment, which a task cannot set, and only for a project that has a `[remote_runs]`).
pub fn executor_for(
    d: &Daemon,
    project: &str,
    kind: Kind,
    place: Option<(Option<mason_core::TaskId>, &mason_testing::Suite)>,
) -> Executor {
    executor_observed(d, project, kind, place, |_| {})
}

pub(crate) fn executor_observed(
    d: &Daemon,
    project: &str,
    kind: Kind,
    place: Option<(Option<mason_core::TaskId>, &mason_testing::Suite)>,
    observe: impl FnOnce(&crate::place::Place),
) -> Executor {
    // A suite with `github = false` is never forced onto GitHub (#1993).
    if forced_for_tests() && place.is_none_or(|(_, s)| s.github) {
        if let Some(r) = remote_cfg(d, project) {
            return Executor::GitHub { runs_on: r.runs_on };
        }
    }
    let Some((task, suite)) = place else {
        // A coordinator runs nothing itself: a run no suite describes is placed like a landing
        // check, by the global rules, and never comes out as `Local`.
        if crate::place::coordinator_only(d) {
            return executor_global(d, project);
        }
        return Executor::Local;
    };
    let kind = match kind {
        Kind::Suite => "suite",
        Kind::Check => "check",
    };
    crate::nodes::await_first_poll(d);
    let decision = crate::place::place_of(d, project, task.map(|t| t.0), suite, kind);
    observe(&decision);
    Executor::of_place(decision)
}

/// Where a check no task owns and no suite describes (a landing lint or re-test) goes: the global
/// switch alone, for a project with a `[remote_runs]` (#702).
pub fn executor_global(d: &Daemon, project: &str) -> Executor {
    if forced_for_tests() {
        if let Some(r) = remote_cfg(d, project) {
            return Executor::GitHub { runs_on: r.runs_on };
        }
    }
    Executor::of_place(crate::place::global_place(d, project))
}

/// Where a landing check of batch `batch` goes: its home node first (#3169), else as
/// [`executor_global`].
pub fn executor_batch(d: &Daemon, project: &str, batch: u64) -> Executor {
    if forced_for_tests() {
        if let Some(r) = remote_cfg(d, project) {
            return Executor::GitHub { runs_on: r.runs_on };
        }
    }
    Executor::of_place(crate::place::batch_place(d, project, batch))
}

/// Where a suite run of landing batch `batch` goes (#3876): the host that binds it
/// ([`crate::place::batch_suite_place_at`]), waiting while that is full, else as
/// [`executor_observed`] places it, saying why it left. `red`: the host of the run that failed,
/// for a rerun. `stopped` ends the wait; the run then sees the stop for itself.
pub(crate) fn executor_batch_suite(
    d: &Daemon,
    project: &str,
    batch: u64,
    suite: &mason_testing::Suite,
    red: Option<&crate::batch_suite::RedHost>,
    stopped: &dyn Fn() -> bool,
    observe: impl FnOnce(&crate::place::Place),
) -> Executor {
    use crate::place::BatchSuite;
    let mut why = None;
    if !forced_for_tests() {
        crate::nodes::await_first_poll(d);
        let mut full_since = None;
        loop {
            let at = crate::place::batch_suite_place_at(
                d,
                project,
                batch,
                suite,
                red,
                &mut full_since,
                now_ms(),
            );
            let place = match at {
                BatchSuite::AsNow { why: w } => {
                    why = w;
                    break;
                }
                BatchSuite::Full(p) if !stopped() && !d.is_shutting_down() => {
                    tracing::debug!(batch, suite = %suite.name, "{}", p.text());
                    std::thread::sleep(crate::node_exec::poll_interval());
                    continue;
                }
                BatchSuite::Full(p) | BatchSuite::Go(p) => p,
            };
            crate::place::note(project, None, &suite.name, "suite", &place);
            observe(&place);
            return Executor::of_place(place);
        }
    }
    let mut observed = None;
    let exec = executor_observed(d, project, Kind::Suite, Some((None, suite)), |p| {
        observed = Some(p.clone());
    });
    if let Some(mut place) = observed {
        if let Some(why) = &why {
            crate::place::prefix_why(&mut place, why);
        }
        observe(&place);
    }
    exec
}

/// Where a whole step of `task` goes (`pool_needs`): the task's mode, else the project's, else
/// the global one, with no suite's rules.
pub fn executor_task(d: &Daemon, project: &str, task: Option<u64>) -> Executor {
    if forced_for_tests() {
        if let Some(r) = remote_cfg(d, project) {
            return Executor::GitHub { runs_on: r.runs_on };
        }
    }
    Executor::of_place(crate::place::plain_place(d, project, task))
}

fn forced_for_tests() -> bool {
    std::env::var("MASON_TEST_FORCE_REMOTE").is_ok_and(|v| v == "1")
}

/// Does any project have a `[remote_runs]` section? (Cheap: lets a seam skip finding its project.)
pub fn any_remote(d: &Daemon) -> bool {
    d.projects().values().any(|p| p.services.remote.is_some())
}

/// The base branch of `project` as a revision (`origin/main`): what a snapshot is measured from.
pub fn base_ref_of(d: &Daemon, project: &str) -> Option<String> {
    let p = project_cfg(d, project)?;
    let remote = p.remote.clone().unwrap_or_else(|| "origin".into());
    Some(remote_base_ref(&p.path, &remote, &p.base))
}

fn project_cfg(d: &Daemon, project: &str) -> Option<ProjectCfg> {
    d.project_id_by_name(project)
        .and_then(|i| d.project(i))
        .cloned()
}

pub fn remote_cfg(d: &Daemon, project: &str) -> Option<RemoteCfg> {
    project_cfg(d, project).and_then(|p| p.services.remote)
}

/// The project whose repository `cwd` belongs to (a worktree of it), for a seam that is not
/// told the project.
pub fn project_of(d: &Daemon, cwd: &Path) -> Option<String> {
    let mine = git::common_dir(cwd)?;
    d.projects()
        .values()
        .find(|p| git::common_dir(&p.path).as_ref() == Some(&mine))
        .map(|p| p.id.clone())
}

// ---- what a caller sees -----------------------------------------------------------------------

/// Why a run was stopped before it ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopWhy {
    Skipped,
    Gone,
    /// The daemon is stopping, and the run is to outlive it: the record stays as it is (no
    /// cancel), and a later start attaches to the run again. For a run no step waits on, such as
    /// the coverage map's, which takes longer than the time between two daemon starts.
    Detached,
}

impl StopWhy {
    /// Who a cancel made for this stop is recorded as (`cancelled_by`).
    fn by(self) -> &'static str {
        match self {
            StopWhy::Skipped => "owner",
            StopWhy::Gone | StopWhy::Detached => "shutdown",
        }
    }
}

/// A run's result, as a step host would have given it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finished {
    pub code: i32,
    pub signal: i32,
    pub output: String,
    pub timed_out: bool,
    pub stop: Option<StopWhy>,
    /// Build plus run time on the runner, in ms.
    pub ran_ms: Option<u64>,
    /// Which part of a run with a build ended it when it did not pass: "build" or "run" (from
    /// `result.json`; `None` when the runner did not say, and for sharded runs).
    pub phase: Option<String>,
    /// The run step's own time in s, from `result.json` (`None` for a cut or sharded run).
    pub run_s: Option<u64>,
    /// The run step's `timeout-minutes` on GitHub, when the run went through it.
    pub timeout_min: Option<u64>,
    /// The OS and architecture the runner said it ran on (`Linux/X64`), from `result.json`;
    /// `None` when it did not say (older runners, sharded and cut runs).
    pub platform: Option<String>,
    /// "ran on GitHub (ubuntu-latest), run <url>, picked up after 6 s".
    pub ran_on: String,
    /// A sharded run's shards (#701), in shard order; `output` and `code` are their merge.
    /// Empty for a run that was not sharded.
    pub parts: Vec<Part>,
    /// Shards that got no result (no runner, or cancelled before they ran): the caller of
    /// [`execute`] runs only these again. Empty in what [`execute_sharded`] returns.
    pub missing: Vec<u32>,
}

pub use crate::shards::Part;

/// Why a run did not give a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fail {
    /// An outage or a missing runner: a wait charged to no task. With `fallback = "local"` the
    /// run goes to the local path instead.
    Environmental(String),
    /// The run cannot be made at all (git failed on the snapshot).
    Error(String),
}

const ENV_MARK: &str = "\u{1}remote-environmental\u{1}";

/// An `Err(String)` of the local path's shape that says "environmental" (see [`environmental`]).
pub fn env_err(why: &str) -> String {
    format!("{ENV_MARK}{why}")
}

const APPROVAL_MARK: &str = "\u{1}remote-awaits-approval\u{1}";

/// An `Err(String)` for a run refused because it waits for the owner's approval of a workflow
/// edit (#4255). It is not an outage: the suite loop waits for the approval, with no limit.
pub fn approval_err(why: &str) -> String {
    format!("{APPROVAL_MARK}{why}")
}

/// The reason, when an error text came from [`approval_err`].
pub fn awaits_approval(e: &str) -> Option<&str> {
    e.strip_prefix(APPROVAL_MARK)
}

/// The reason, when an error text came from [`env_err`]. A caller that cannot wait for an
/// approval (a check) reads an [`approval_err`] as one too.
pub fn environmental(e: &str) -> Option<&str> {
    e.strip_prefix(ENV_MARK).or_else(|| awaits_approval(e))
}

/// The environment variable that carries a suite run's first list (newline-separated test
/// names) from the step to the point where its `RunSpec` is built; it is not sent as such.
pub const FIRST_TESTS_ENV: &str = "MASON_FIRST_TESTS";

/// The tests already green on this tree for a host kind (#2871): the kind on the first line, one
/// name per line after it. It goes to `.mason/run.json` as `skip`, not to the runner's environment.
pub const SKIP_TESTS_ENV: &str = "MASON_SKIP_TESTS";

/// What a run needs. Everything here comes from MASON's pinned definition and its own state,
/// never from the task's tree.
#[derive(Clone, Debug)]
pub struct RunSpec {
    /// The step host id of the local path; also the ref's last component.
    pub id: String,
    pub project: String,
    pub suite: String,
    pub build: Option<String>,
    pub command: String,
    pub rerun: Option<String>,
    pub results_file: Option<String>,
    pub limit: Duration,
    pub env: Vec<(String, String)>,
    pub runs_on: String,
    /// The key the evidence is filed under (`hostedcheck::tree_key`), recorded beside the
    /// snapshot's SHA. Empty for a suite run, which is keyed by the tree it was given.
    pub tree_key: String,
    /// Split across this many runners (#701); 0 and 1 are one runner.
    pub shards: u32,
    /// The shards (1-based) this run makes; empty means all of them. A rerun of the shards that
    /// got no result names only those.
    pub only: Vec<u32>,
    /// Each shard's tests, indexed from 0, for the runner to take its own from `.mason/run.json`.
    pub shard_lists: Vec<Vec<String>>,
    /// The task's own reds, which each shard runs before its other tests (`.mason/run.json`
    /// `first`, read by scripts/test-shard.py). Empty: no test goes first.
    pub first: Vec<String>,
    /// Tests the daemon already knows are green on this tree (`.mason/run.json` `skip`, read by
    /// scripts/test-shard.py): they are left out of every shard. Empty: none.
    pub skip: Vec<String>,
    /// Tests the project's test groups leave out of this step (`.mason/run.json` `leave`, read by
    /// scripts/test-shard.py): not run, and unlike `skip` counted as nothing.
    pub leave: Vec<String>,
    /// What a shard's runner runs instead of `command`.
    pub shard_command: Option<String>,
    /// The lists name tests of the whole suite, not only of this narrowed run (#873): a shard
    /// that ran none of them is then no defect, so no shard is counted as listing any.
    pub partial_lists: bool,
    /// Whatever shards delivered are the answer: a shard with no result is left out and not run
    /// again, and the run fails only when none delivered. Only the coverage map's run sets it (its
    /// lost tests stay pending); a suite with a missing shard must never pass.
    pub keep_delivered: bool,
    /// How many shards the suite asked for, when this run was split for a grant of fewer
    /// runner units ([`split_for_grant`]); 0 when it was not sized by a grant.
    pub shards_wanted: u32,
    /// The most shards started at once, when the rest follow as the first ones finish and give
    /// their units back (a landing batch's bounded split, [`crate::shard_width`]); 0 starts
    /// them all together.
    pub width: u32,
}

impl RunSpec {
    /// The runner units this run holds at once: its shards, or `width` of them.
    pub fn concurrent(&self) -> u32 {
        match self.width {
            0 => self.runners(),
            w => w.min(self.runners()).max(1),
        }
    }

    /// The runners this run is on: its shards, or one.
    pub fn runners(&self) -> u32 {
        self.shards.max(1)
    }

    /// Why this run must not start on GitHub: it was granted fewer runners than the fewest that
    /// can finish the suite inside its limit ([`min_shards`]). `None` when it may.
    pub fn too_few_runners(&self) -> Option<String> {
        let min = min_shards(self.shards_wanted);
        (self.shards_wanted > 1 && self.runners() < min).then(|| {
            format!(
                "granted {} of {} runner units; the suite needs at least {min} to finish inside its limit",
                self.runners(),
                self.shards_wanted
            )
        })
    }

    /// Did this run have fewer runners than the suite asked for?
    pub fn short_of_runners(&self) -> bool {
        self.shards_wanted > 1 && self.runners() < self.shards_wanted
    }

    fn sharded(&self) -> bool {
        self.shards > 1
    }

    /// The shards this run makes, 1-based.
    fn active(&self) -> Vec<u32> {
        if !self.sharded() {
            vec![1]
        } else if self.only.is_empty() {
            (1..=self.shards).collect()
        } else {
            self.only.clone()
        }
    }
}

/// The artifact of shard `k`: [`ARTIFACT`] when the run is not sharded.
pub fn artifact_name(sharded: bool, k: u32) -> String {
    if sharded {
        format!("{ARTIFACT}-{k}")
    } else {
        ARTIFACT.to_string()
    }
}

pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
    fn sleep(&self, ms: u64);
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        now_ms()
    }
    fn sleep(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

impl Site {
    /// A `github_only` suite's site: the run never comes back to this machine or moves to a node,
    /// whatever the mode says. It waits on GitHub instead.
    pub fn never_here(mut self) -> Site {
        self.fallback_local = false;
        self.spill_after = None;
        self.local_room = None;
        self.local_barred = None;
        self.node_move = None;
        self
    }

    /// The site of a run of `suite` (`None`: no suite describes it). A `github_only` suite, and
    /// one whose own `runs_on` is a Windows or Linux runner this machine cannot stand in for,
    /// never comes back here ([`Site::never_here`]). A runner the suite names is what it needs,
    /// so [`Site::default_label_free`] does not hold for it.
    pub fn for_suite(mut self, suite: Option<&mason_testing::Suite>) -> Site {
        let Some(suite) = suite else { return self };
        if let Some(r) = &suite.runs_on {
            self.default_label_free = false;
            if foreign_os(r, self.host_os) {
                return self.never_here();
            }
        }
        if suite.github_only {
            return self.never_here();
        }
        self
    }
}

/// Where and how a run is made.
pub struct Site {
    /// The worktree the command would run in: the snapshot is taken of it and pushed from it.
    pub cwd: PathBuf,
    /// The git remote (name or URL) the ref is pushed to.
    pub remote: String,
    /// The base branch as a revision (`origin/main`): the workflow file comes from it.
    pub base_ref: String,
    /// The workflow file's name under `.github/workflows/`.
    pub workflow: String,
    /// The branch's own changes to workflow files run, not the base's (a submitted branch whose
    /// protected changes the owner approved, decision 2019; see [`snapshot_with`]).
    pub branch_workflows: crate::submit::BranchWorkflows,
    pub pickup_timeout: Duration,
    pub fallback_local: bool,
    /// `favor-local` and `favor-remote` (#833): a run still unpicked after this long comes back
    /// here when `local_room` says this machine has room. `None`: it waits out
    /// `pickup_timeout`.
    pub spill_after: Option<Duration>,
    /// With `fallback_local`: a run that would come back here (at `spill_after` or when
    /// `pickup_timeout` has passed) does so only when this says there is room. Without one the
    /// run comes back at the timeout whatever this machine is doing.
    pub local_room: Option<RoomFn>,
    /// A run no runner has picked up for `after` moves to a node that has room for it (#2523):
    /// the run is cancelled (it did no work) and the caller places it on that node. `room` says
    /// `None` when a node has room. A run a runner has started is never moved.
    pub node_move: Option<NodeMove>,
    /// How long a run that no runner picked up and that has no room here waits before it ends as
    /// "no result (infrastructure)". `None`: twice `pickup_timeout`.
    pub no_place_wait: Option<Duration>,
    /// With `fallback_local`: why this machine cannot run the run at all now, whatever else it
    /// is doing (a hold is active, or a slot it needs has limit 0), or `None` when it can. A run
    /// is never sent here when this says why not: it waits on GitHub instead ([`wait_for_grant`]).
    pub local_barred: Option<RoomFn>,
    /// Splits a run again for a grant of the given number of runner units, as its caller split
    /// it the first time ([`split_for_grant`]). Without one a run cannot wait for a bigger grant.
    pub resplit: Option<ResplitFn>,
    /// `[remote_runs] test_env`, added to every run's environment.
    pub test_env: Vec<(String, String)>,
    /// The OS of this machine ([`crate::nodes::host_os`] in the daemon): a Windows or Linux run
    /// never falls back here when it differs. A field, so tests give the same answer anywhere.
    pub host_os: crate::nodes::Os,
    /// `favor-local`: the project's default runner label says where a run goes once this
    /// machine is full, not what it needs (as [`crate::place`] reads it), so a run on it comes
    /// back whatever the label's OS. Off for a suite that names its own ([`Site::for_suite`]).
    pub default_label_free: bool,
    pub gh: GitHub,
    pub clock: Arc<dyn Clock>,
    /// Seconds between looks at a run.
    pub poll_s: u64,
    /// The base of the wait before a run that failed for the environment twice in a row is
    /// pushed again (#822, [`wait_again`]).
    pub env_retry: Duration,
    /// Told what a run in progress is doing ("on GitHub: running, 4 min"), whenever that text
    /// changes. For display only.
    pub on_phase: Option<PhaseFn>,
    /// Told when a run waits to be granted runner units again (`Some(text)`, the broker's own
    /// wait text) and when that wait ends (`None`), so the task records a capacity wait.
    pub on_wait: Option<WaitFn>,
    /// How long a run waits to be granted the units it needs again before it moves to a node or
    /// ends as no result. `None`: the suite's own time limit.
    pub grant_wait: Option<Duration>,
    /// Told each time a look at a run still going got an answer. For display only.
    pub on_poll: Option<PollFn>,
    /// This coordinator's tag, part of the name of every run ref it pushes (`mason/run/<project>/
    /// <tag>-<id>`; empty: no tag). The backstop ([`reap_unrecorded`]) cancels only runs whose
    /// ref carries it, so another coordinator's runs on the same repository are never touched.
    pub owner_tag: String,
}

/// Why this machine has no room for the run now (a hold is active, a slot it needs has no free
/// unit), or `None` when it has room. Polled by the wait loop: it must be cheap.
pub type RoomFn = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// A node's unit held for a run that is about to move to that node (#3739). Dropping it gives
/// the unit back.
pub struct Reserved {
    pub nid: String,
    pub name: String,
    pub lease: crate::sched::Lease,
    /// What else the move changes (a check's home host): run only when the run is moved.
    pub on_move: Option<Box<dyn FnOnce() + Send>>,
}

/// Takes the unit of a node that has room for the run, or `None` when there is none to take.
/// Polled by the wait loop: it must be cheap and never wait.
pub type ReserveFn = Arc<dyn Fn() -> Option<Reserved> + Send + Sync>;

/// What a landing batch's queued run asks of the nodes besides [`NodeMove::reserve`] (#3885): it
/// waits in a node's line at the batch's rank while the GitHub run stays queued.
pub struct LandingAsk {
    /// The node with a free unit for the run now, if any.
    pub free: Box<dyn Fn() -> Option<String> + Send>,
    /// Queues one request for a node's unit, or says why no node can take the run.
    pub queue: Box<dyn Fn() -> Result<crate::nodes::NodeLine, String> + Send>,
}

/// The [`LandingAsk`] of the run with this id; `None` when it is not a landing batch's run.
pub type LandingFn = Arc<dyn Fn(&str) -> Option<LandingAsk> + Send + Sync>;

/// [`Site::node_move`]: the bound, the unit to take and where the moves are counted.
#[derive(Clone)]
pub struct NodeMove {
    /// Names the step (project, task, suite).
    pub key: String,
    pub after: Duration,
    pub reserve: ReserveFn,
    /// A landing batch's runs queue for a node's unit instead of only trying for one (#3885).
    pub landing: Option<LandingFn>,
    /// Why no unit can be had now, for the log.
    pub why: Option<Arc<dyn Fn() -> String + Send + Sync>>,
    /// The record of the step's moves, kept so a restart does not reset [`MAX_MOVES`].
    pub record: PathBuf,
    /// The unit of the move made, until the caller that places the run takes it.
    held: Arc<Mutex<Option<Reserved>>>,
}

impl NodeMove {
    pub fn new(key: String, after: Duration, record: PathBuf, reserve: ReserveFn) -> NodeMove {
        NodeMove {
            key,
            after,
            reserve,
            landing: None,
            why: None,
            record,
            held: Default::default(),
        }
    }

    /// The unit held for a run that was moved, once. `None`: the run was not moved.
    pub fn take(&self) -> Option<Reserved> {
        self.held.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// The run is moved: count it, and keep its unit for the caller.
    fn moved(&self, tree: &str, mut unit: Reserved) {
        note_move(self, tree);
        if let Some(f) = unit.on_move.take() {
            f();
        }
        *self.held.lock().unwrap_or_else(|e| e.into_inner()) = Some(unit);
    }
}

/// A step is moved to a node at most this many times; after that its run stays where it is.
pub const MAX_MOVES: u32 = 2;

/// How often the run of the tree and command `tree` has been moved to a node.
pub fn moves_of(m: &NodeMove, tree: &str) -> u32 {
    match read_kv(&m.record) {
        Ok(kv) if kv.get("tree_key").map(String::as_str) == Some(tree) => {
            kv.get("moves").and_then(|v| v.parse().ok()).unwrap_or(0)
        }
        _ => 0,
    }
}

/// Counts one more move.
pub fn note_move(m: &NodeMove, tree: &str) {
    let n = moves_of(m, tree) + 1;
    if let Some(dir) = m.record.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = write_kv(
        &m.record,
        &[("tree_key", tree.to_string()), ("moves", n.to_string())],
    ) {
        tracing::warn!(key = %m.key, "cannot record a move to a node: {e}");
    }
}

/// The site's node move, unless its run has been moved [`MAX_MOVES`] times already.
fn live_move<'a>(site: &'a Site, tree: &str) -> Option<&'a NodeMove> {
    site.node_move
        .as_ref()
        .filter(|m| moves_of(m, tree) < MAX_MOVES)
}

/// Is a job of this name the sharded run's `build` job (the `run` jobs need it)?
fn is_build_job(name: &str) -> bool {
    name == "build"
}

/// The `build` job is compiling on a runner: the run is being worked, not unpicked. Pure.
pub fn build_running(jobs: &[mason_adapters::github::ActionJob]) -> bool {
    jobs.iter()
        .any(|j| is_build_job(&j.name) && j.status == "in_progress")
}

/// A runner has, or had, the run's `build` job or one of its `run` jobs. Pure.
fn work_started(jobs: &[mason_adapters::github::ActionJob]) -> bool {
    build_started(jobs)
        || jobs.iter().any(|j| {
            is_run_job(&j.name) && matches!(j.status.as_str(), "in_progress" | "completed")
        })
}

/// The `build` job has run or is running: its work is not thrown away by a move. Pure.
pub fn build_started(jobs: &[mason_adapters::github::ActionJob]) -> bool {
    jobs.iter()
        .any(|j| is_build_job(&j.name) && matches!(j.status.as_str(), "in_progress" | "completed"))
}

/// The start of the reason a run gives when it is moved to a node (#2523).
pub const MOVED_TO_NODE: &str = "moved to a node: ";

const NO_RUNNER_PICKED_UP: &str = "no runner picked up ";
/// How the reason of a run that came back after `spill_after` ends (#833).
const SPILLED_HERE: &str = "(this machine has room, so it runs here)";
/// An end with no place to run: not red, no round charged, and never a fallback to this machine.
pub const NO_RESULT_INFRA: &str = "no result (infrastructure): ";

/// The run made again for a grant of this many runner units.
pub type ResplitFn = Arc<dyn Fn(RunSpec, u32) -> RunSpec + Send + Sync>;

/// A run waiting for pickup for `waited_ms` comes back here (#833): the spill time is set, it
/// has passed, and `room` says this machine has room. Pure.
pub fn spill_due(waited_ms: u64, spill_after: Option<Duration>, room: bool) -> bool {
    room && spill_after.is_some_and(|a| waited_ms >= a.as_millis() as u64)
}

/// When the pickup clock starts (#1025): when GitHub reports the run queued (`created_at`), so a
/// slow push batch (or a restart that re-sent every run) does not use up the pickup timeout.
/// Only a time after the push and not in the future counts. Pure.
pub fn pickup_clock_from(pushed_ms: u64, created_ms: Option<u64>, now: u64) -> u64 {
    created_ms
        .filter(|c| *c > pushed_ms && *c <= now)
        .unwrap_or(pushed_ms)
}

/// The median of the last few pickup times (s), `None` without any. Pure.
pub fn median_pickup(v: &[u64]) -> Option<u64> {
    let mut v = v.to_vec();
    v.sort_unstable();
    (!v.is_empty()).then(|| v[v.len() / 2])
}

static RECENT_PICKUPS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
const RECENT_PICKUPS_KEPT: usize = 5;

fn note_pickup(s: u64) {
    let mut v = RECENT_PICKUPS.lock().unwrap_or_else(|e| e.into_inner());
    v.push(s);
    if v.len() > RECENT_PICKUPS_KEPT {
        v.remove(0);
    }
}

/// The median pickup time of the last few runs this daemon saw picked up (what each run's
/// record keeps as `pickup_s`).
pub fn recent_pickup_s() -> Option<u64> {
    median_pickup(&RECENT_PICKUPS.lock().unwrap_or_else(|e| e.into_inner()))
}

/// A sink for the text of a run's current phase.
pub type PhaseFn = Arc<dyn Fn(&str) + Send + Sync>;

/// [`Site::on_wait`].
pub type WaitFn = Arc<dyn Fn(Option<&str>) + Send + Sync>;

/// A sink for an answered poll: the run's id, its suite, its jobs as last read, and the
/// milliseconds to the next look.
pub type PollFn = Arc<dyn Fn(&str, &str, &[mason_adapters::github::ActionJob], u64) + Send + Sync>;

/// What a project's `[remote_runs]` gives, for one worktree. `None`: the project has no `[remote_runs]`.
pub fn site_for(d: &Daemon, project: &str, cwd: &Path) -> Option<Site> {
    site_for_task(d, project, cwd, None)
}

/// [`site_for`] for a run of `task`, whose own `run_on` can make it `favor-remote`.
pub fn site_for_task(d: &Daemon, project: &str, cwd: &Path, task: Option<u64>) -> Option<Site> {
    let p = project_cfg(d, project)?;
    let r = p.services.remote.clone()?;
    let token = TokenRef::parse(&r.token).ok()?;
    let http: Arc<dyn Http> = Arc::new(Curl {
        timeout_s: 300,
        http2: false,
    });
    let remote = p.remote.clone().unwrap_or_else(|| "origin".into());
    let base_ref = remote_base_ref(&p.path, &remote, &p.base);
    Some(Site {
        cwd: cwd.to_path_buf(),
        remote,
        base_ref: base_ref.clone(),
        workflow: r.workflow,
        branch_workflows: task.map_or_else(Default::default, |t| {
            crate::submit::branch_workflows(d, t, cwd, &base_ref)
        }),
        pickup_timeout: Duration::from_secs(r.pickup_timeout_s),
        // `favor-local` and `favor-remote` spill over to this machine after the pickup timeout
        // (s812), whether the task or project sets it or follows the global mode. Plain
        // `remote` does not (#833).
        // Never under `[nodes] coordinator_only`: this Mac takes no run back.
        fallback_local: falls_back_here(d, project, task),
        spill_after: None,
        node_move: None,
        local_room: None,
        local_barred: None,
        no_place_wait: None,
        resplit: None,
        test_env: r.test_env,
        host_os: crate::nodes::host_os(),
        default_label_free: mode_of(d, project, task) == crate::place::Mode::FavorLocal,
        gh: GitHub::new(http, &r.api, &r.repo, token),
        clock: Arc::new(SystemClock),
        poll_s: 10,
        env_retry: d.cfg.env_retry,
        on_phase: None,
        on_wait: None,
        grant_wait: None,
        on_poll: None,
        owner_tag: coordinator_tag(&d.cfg.data_dir),
    })
}

/// May a run of `project` GitHub cannot take come back to this machine ([`Site::fallback_local`])?
pub fn falls_back_here(d: &Daemon, project: &str, task: Option<u64>) -> bool {
    use crate::place::Mode;
    !crate::place::coordinator_only(d)
        && matches!(
            mode_of(d, project, task),
            Mode::FavorLocal | Mode::FavorRemote
        )
}

/// The placement mode of a run of `project`: the task's own `run_on`, else the project's.
fn mode_of(d: &Daemon, project: &str, task: Option<u64>) -> crate::place::Mode {
    crate::place::task_choice(d, task)
        .unwrap_or_else(|| crate::place::project_effective(d, project).0)
}

/// A flexible request for the runners of a sharded run. Where the run cannot come back to this
/// machine, a grant under [`min_shards`] of them is of no use (the run would only give it back
/// and wait), so the request is not granted fewer (#3714). Where it can, one unit is still
/// taken: the run then goes on this machine.
pub fn flexible_runners(
    d: &Daemon,
    project: &str,
    task: Option<mason_core::TaskId>,
    needs: mason_scheduler::Needs,
) -> mason_scheduler::Needs {
    let shards = needs
        .amounts
        .get(mason_scheduler::GHA)
        .copied()
        .unwrap_or(0);
    let needs = needs.flexible();
    if falls_back_here(d, project, task.map(|t| t.0)) {
        needs
    } else {
        needs.at_least(min_shards(shards))
    }
}

/// [`site_for_task`] with this machine's room wired in: a run that falls back to this machine
/// (`fallback_local`) does so only when [`crate::place::no_room_for`] finds none of `uses`
/// blocked here, so a run GitHub has not picked up is not sent to a machine that would hold it in
/// its own queue (2026-11-22: 16 runs fell back at once behind a heat hold). Such a run
/// also comes back after `spill_after` instead of at the timeout, on the same condition.
/// `covered`: the caller already holds those slots for this run (a landing batch, s911), so
/// their use is not counted against it.
pub fn site_for_run(
    d: &Arc<Daemon>,
    project: &str,
    cwd: &Path,
    task: Option<u64>,
    uses: &std::collections::BTreeMap<String, u32>,
    covered: bool,
) -> Option<Site> {
    let mut site = site_for_task(d, project, cwd, task)?;
    if task.is_none() {
        // A landing batch's run has no output here while it is out: its polls are what the
        // members' progress shows (s1444).
        let d = d.clone();
        site.on_poll = Some(Arc::new(move |id, suite, jobs, every_ms| {
            let counts = crate::shard_count::shards_only(jobs);
            crate::batch_progress::github_beat(
                &d,
                id,
                suite,
                &job_view(jobs),
                every_ms,
                Some(&counts),
            );
        }));
    }
    if site.fallback_local {
        let after = project_cfg(d, project)?
            .services
            .remote
            .as_ref()?
            .spill_after_s;
        let uses = uses.clone();
        let d = d.clone();
        let project = project.to_string();
        site.spill_after = Some(Duration::from_secs(after));
        {
            let (d, uses) = (d.clone(), uses.clone());
            site.local_barred = Some(Arc::new(move || {
                crate::place::cannot_run_here(&d.broker.load_reading(now_ms()), &uses)
            }));
        }
        // `None` means room, and then this machine's lease is already taken (#1025): the run
        // gives up GitHub only with a grant in hand, so two runs cannot both take the last unit.
        // A covered run (a batch holds its slots) takes nothing.
        site.local_room = Some(Arc::new(move || {
            let here =
                match crate::place::no_room_for(&d.broker.load_reading(now_ms()), &uses, covered) {
                    Some(why) => Some(why),
                    None if covered => None,
                    None => {
                        try_take_fallback(&d, &project, task.map(mason_core::TaskId), &uses).err()
                    }
                };
            // A run that has waited too long for GitHub may go to a node instead (the caller
            // tries one before it takes this machine's slots): a node with room is room too,
            // and nothing of this machine is taken for it.
            if here.is_some() && crate::nodes::best_room(&d, &project, None).is_some() {
                return None;
            }
            here
        }));
    }
    Some(site)
}

/// When [`NodeMove::reserve`] last gave no unit: it is asked again only after
/// [`ROOM_EVERY_MS`], as it reads the broker's state.
#[derive(Default)]
struct MoveRoomCache {
    refused: Option<u64>,
}

impl MoveRoomCache {
    fn reserve(&mut self, m: &NodeMove, now: u64) -> Option<Reserved> {
        if self
            .refused
            .is_some_and(|a| now.saturating_sub(a) < ROOM_EVERY_MS)
        {
            return None;
        }
        let unit = (m.reserve)();
        self.refused = unit.is_none().then_some(now);
        unit
    }
}

/// A landing run's place in a node's line, kept across looks at the run (#3885).
struct LandingWait {
    ask: LandingAsk,
    line: Option<crate::nodes::NodeLine>,
    looked: Option<u64>,
    /// A refused request has been logged: once per run.
    said: bool,
}

impl LandingWait {
    fn new(ask: LandingAsk) -> LandingWait {
        LandingWait {
            ask,
            line: None,
            looked: None,
            said: false,
        }
    }

    /// The unit the line was granted, if it was. Else makes sure a request is in a line: a node
    /// that has a unit free is asked rather than the one waited for.
    fn unit(&mut self, run: &str, now: u64) -> Option<Reserved> {
        if let Some(unit) = self.line.as_ref().and_then(|l| l.take()) {
            self.withdraw(now);
            return Some(unit);
        }
        if self
            .looked
            .is_some_and(|a| now.saturating_sub(a) < ROOM_EVERY_MS)
        {
            return None;
        }
        self.looked = Some(now);
        if let Some(l) = &self.line {
            if l.ended() || (self.ask.free)().is_some_and(|nid| nid != l.nid) {
                self.line = None;
            }
        }
        if self.line.is_none() {
            match (self.ask.queue)() {
                Ok(l) => self.line = Some(l),
                Err(why) if !self.said => {
                    self.said = true;
                    tracing::info!(%run, "no node unit to wait for: {why}");
                }
                Err(_) => {}
            }
        }
        None
    }

    /// Takes the request out of the line, or gives its unit back; asked again after a while.
    fn withdraw(&mut self, now: u64) {
        self.line = None;
        self.looked = Some(now);
    }
}

/// The last answer of a [`RoomFn`], asked again only after [`ROOM_EVERY_MS`]: the wait loop looks
/// twice a second, and the answer reads the broker's state.
#[derive(Default)]
struct RoomCache {
    at: Option<u64>,
    why: Option<String>,
}

const ROOM_EVERY_MS: u64 = 2_000;

impl RoomCache {
    /// Why there is no room now; `None` with room, and when the site has no room function.
    fn no_room(&mut self, site: &Site, now: u64) -> Option<String> {
        let f = site.local_room.as_ref()?;
        if self
            .at
            .is_none_or(|a| now.saturating_sub(a) >= ROOM_EVERY_MS)
        {
            self.why = f();
            self.at = Some(now);
        }
        self.why.clone()
    }
}

/// `<remote>/<base>` when the repository has it, else the local branch.
pub(crate) fn remote_base_ref(repo: &Path, remote: &str, base: &str) -> String {
    let r = format!("{remote}/{base}");
    let key = (repo.to_path_buf(), r.clone());
    let has = base_ref_memo(&BASE_REFS, key, std::time::Instant::now(), || {
        git::ok(repo, &["rev-parse", "--verify", "--quiet", &r])
    });
    if has {
        r
    } else {
        base.to_string()
    }
}

/// How long "the repository has `<remote>/<base>`" is reused. A remote-tracking branch appears
/// or goes only with a fetch or a prune, and the snapshots and node jobs that ask are many per
/// second at times.
const BASE_REF_TTL: std::time::Duration = std::time::Duration::from_secs(5);

type BaseRefMemo = Mutex<std::collections::HashMap<(PathBuf, String), (bool, std::time::Instant)>>;
static BASE_REFS: std::sync::LazyLock<BaseRefMemo> = std::sync::LazyLock::new(Default::default);

fn base_ref_memo(
    memo: &BaseRefMemo,
    key: (PathBuf, String),
    now: std::time::Instant,
    compute: impl FnOnce() -> bool,
) -> bool {
    if let Some((has, at)) = memo.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        if now.saturating_duration_since(*at) < BASE_REF_TTL {
            return *has;
        }
    }
    let has = compute();
    memo.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, (has, now));
    has
}

// ---- other workflows' jobs (#766, #819) ----------------------------------------------------

/// A repository the poller reads: its API, name and token, and the workflow files that are
/// MASON's own (their runs are not counted: the pool counts them itself).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountRepo {
    pub api: String,
    pub repo: String,
    pub token: String,
    pub own: Vec<String>,
}

/// The repositories the registered projects name in `[remote_runs]`, `[ci]` (GitHub Actions) or
/// `[tracker]`, once each, with the token of the first section that names it.
pub fn account_repos(d: &Daemon) -> Vec<AccountRepo> {
    let mut out: Vec<AccountRepo> = vec![];
    let mut add = |api: &str, repo: &str, token: &str, own: Option<&str>| {
        if repo.is_empty() || token.is_empty() {
            return;
        }
        let at = out.iter().position(|r| r.repo == repo && r.api == api);
        let r = match at {
            Some(i) => &mut out[i],
            None => {
                out.push(AccountRepo {
                    api: api.to_string(),
                    repo: repo.to_string(),
                    token: token.to_string(),
                    own: vec![],
                });
                out.last_mut().unwrap()
            }
        };
        if let Some(o) = own {
            if !r.own.iter().any(|x| x == o) {
                r.own.push(o.to_string());
            }
        }
    };
    for p in d.projects().values() {
        if let Some(r) = &p.services.remote {
            add(&r.api, &r.repo, &r.token, Some(&r.workflow));
        }
        if let Some(c) = &p.services.ci {
            if let crate::config::CiKind::GithubActions {
                api, repo, token, ..
            } = &c.kind
            {
                add(api, repo, token, None);
            }
        }
        if let Some(t) = &p.services.tracker {
            if t.plugin.is_none() {
                add(&t.api, &t.repo, &t.token, None);
            }
        }
    }
    out
}

/// What one run of another workflow has on the runners.
#[derive(Clone, Debug, Default)]
struct RunJobs {
    etag: Option<String>,
    name: String,
    /// The list the run was in when its jobs were read (0 in progress, 1 queued).
    list: usize,
    /// When its jobs were read, ms.
    read_ms: u64,
    running: u32,
    queued: u32,
    macos_running: u32,
    macos_queued: u32,
    /// Queued for [`GHOST_AGE_S`] with no job: GitHub will never run it. Its jobs are not asked
    /// for again.
    ghost: bool,
}

/// What one of MASON's own runs has finished on the runners.
#[derive(Clone, Debug, Default)]
struct OwnRun {
    etag: Option<String>,
    /// When its jobs were read, ms.
    read_ms: u64,
    /// Jobs GitHub reports completed.
    done: u32,
    /// Jobs queued, in progress, and of those the ones on macOS runners.
    queued: u32,
    running: u32,
    macos_live: u32,
    /// The jobs were read at least once.
    jobs_read: bool,
    /// Queued for [`GHOST_AGE_S`] with no job: not asked about again.
    ghost: bool,
}

/// A queued run with no job this old (seconds) is one GitHub will never run (run 47899956152,
/// queued since 2026-12-07, can be neither cancelled nor deleted): it counts nothing and its
/// jobs are not asked for again.
pub const GHOST_AGE_S: u64 = 6 * 3600;

/// Is a run a ghost: in the queued list (`list` 1), with no job, and created `GHOST_AGE_S` or
/// more before `now_ms`? A run whose age is not known is not one. Pure.
pub fn is_ghost_run(list: usize, created_at: &str, no_jobs: bool, now_ms: u64) -> bool {
    list == 1
        && no_jobs
        && parse_iso(created_at).is_some_and(|c| now_ms / 1000 >= c.saturating_add(GHOST_AGE_S))
}

/// One repository's state: the ETag and runs of each list (`in_progress`, `queued`), and what
/// each run has, so a 304 changes nothing and costs nothing.
#[derive(Default)]
struct RepoState {
    list_etag: [Option<String>; 2],
    lists: [Vec<(u64, String, String, String)>; 2],
    runs: std::collections::BTreeMap<u64, RunJobs>,
    /// MASON's own runs (its `[remote_runs]` workflow) in the lists: how many of each one's jobs
    /// GitHub has finished, so an adopted hold gives those units back ([`shrink_adopted`]).
    own_runs: std::collections::BTreeMap<u64, OwnRun>,
    /// Read in full at least once.
    read: bool,
    error: Option<String>,
    /// When the lists were last asked for, and since when they have been empty (ms).
    asked_ms: u64,
    empty_since: Option<u64>,
}

/// A repository with no unfinished run for this long is quiet, and is then asked only every
/// [`QUIET_EVERY_MS`]: a run that starts there is counted that much later at worst.
const QUIET_AFTER_MS: u64 = 600_000;
const QUIET_EVERY_MS: u64 = 300_000;

impl RepoState {
    /// Whether this look may leave the repository out. Never one where MASON starts runs of its
    /// own: the reconcile reads their jobs.
    fn may_skip(&self, own: &[String], now_ms: u64) -> bool {
        own.is_empty()
            && self.read
            && self.error.is_none()
            && self
                .empty_since
                .is_some_and(|t| now_ms.saturating_sub(t) >= QUIET_AFTER_MS)
            && now_ms.saturating_sub(self.asked_ms) < QUIET_EVERY_MS
    }
}

/// What the account's other workflows have on GitHub's runners, running or queued, in every
/// repository given to [`AccountJobs::poll`]. Each repository's lists of runs are asked with
/// their last ETag; a run's jobs are looked up, with the run's own ETag, when it is new, when
/// it moved between the lists, and once its last read is [`JOBS_AGAIN_MS`] old.
#[derive(Default)]
pub struct AccountJobs {
    repos: std::collections::BTreeMap<String, RepoState>,
    last: crate::sched::OtherJobs,
}

impl AccountJobs {
    /// For each of MASON's own runs GitHub lists as in progress or queued, by run id, the jobs
    /// it has finished.
    pub fn own_done(&self) -> std::collections::BTreeMap<u64, u32> {
        self.repos
            .values()
            .flat_map(|st| st.own_runs.iter().map(|(id, r)| (*id, r.done)))
            .collect()
    }

    /// What GitHub's job list says of each of MASON's own runs in the lists, by run id.
    pub fn own_jobs(&self) -> std::collections::BTreeMap<u64, OwnJobs> {
        self.repos
            .iter()
            .flat_map(|(repo, st)| {
                st.own_runs.iter().map(|(id, r)| {
                    (
                        *id,
                        OwnJobs {
                            repo: repo.clone(),
                            done: r.done,
                            queued: r.queued,
                            running: r.running,
                            macos: r.macos_live,
                            jobs_read: r.jobs_read,
                            ghost: r.ghost,
                            ..Default::default()
                        },
                    )
                })
            })
            .collect()
    }
}

fn job_is_macos(j: &mason_adapters::github::ActionJob) -> bool {
    j.labels.iter().any(|l| is_macos(l))
}

impl AccountJobs {
    /// Look once at each repository. A repository that cannot be read keeps its last count (the
    /// result says it is stale) or, when never read, is named as not counted. `now_ms` stamps a
    /// complete read.
    pub fn poll(
        &mut self,
        sources: &[(AccountRepo, GitHub)],
        now_ms: u64,
    ) -> crate::sched::OtherJobs {
        self.repos
            .retain(|k, _| sources.iter().any(|(r, _)| &r.repo == k));
        for (r, gh) in sources {
            let st = self.repos.entry(r.repo.clone()).or_default();
            if st.may_skip(&r.own, now_ms) {
                continue;
            }
            st.asked_ms = now_ms;
            match Self::poll_repo(st, gh, &r.own, now_ms) {
                Ok(()) => {
                    st.read = true;
                    st.error = None;
                }
                Err(e) => {
                    // What was read of the other runs counts, marked stale.
                    st.read |= st.runs.values().any(|r| r.read_ms > 0);
                    st.error = Some(e);
                }
            }
        }
        let mut out = crate::sched::OtherJobs::default();
        let mut by_name: std::collections::BTreeMap<String, (u32, u32)> = Default::default();
        for (repo, st) in &self.repos {
            if !st.read {
                out.not_counted.push(format!(
                    "{repo} ({})",
                    st.error.as_deref().unwrap_or("unread")
                ));
                continue;
            }
            out.stale |= st.error.is_some();
            let short = repo.rsplit('/').next().unwrap_or(repo);
            for run in st.runs.values() {
                out.gha_running += run.running;
                out.gha_queued += run.queued;
                out.macos_running += run.macos_running;
                out.macos_queued += run.macos_queued;
                let e = by_name.entry(format!("{short} {}", run.name)).or_default();
                e.0 += run.running;
                e.1 += run.queued;
            }
        }
        let mut parts = vec![];
        for (n, (run, q)) in &by_name {
            if *run > 0 {
                parts.push(format!("{n} {run} running"));
            }
            if *q > 0 {
                parts.push(format!("{n} {q} queued"));
            }
        }
        out.label = parts.join(", ");
        out.read_at_ms = if out.stale {
            self.last.read_at_ms
        } else {
            now_ms
        };
        self.last = out.clone();
        out
    }

    fn poll_repo(
        st: &mut RepoState,
        gh: &GitHub,
        own: &[String],
        now_ms: u64,
    ) -> Result<(), String> {
        for (i, status) in ["in_progress", "queued"].into_iter().enumerate() {
            let found = gh
                .runs_with_status(status, st.list_etag[i].as_deref())
                .map_err(|e| e.to_string())?;
            if let Some((runs, etag)) = found {
                st.lists[i] = runs;
                st.list_etag[i] = etag;
            }
        }
        st.empty_since = st
            .lists
            .iter()
            .all(Vec::is_empty)
            .then(|| st.empty_since.unwrap_or(now_ms));
        let mut own_live: Vec<(u64, usize, String)> = vec![];
        for (list, runs) in st.lists.iter().enumerate() {
            for (id, _, path, created) in runs {
                if own
                    .iter()
                    .any(|o| path.rsplit('/').next() == Some(o.as_str()))
                {
                    own_live.push((*id, list, created.clone()));
                }
            }
        }
        // A run that cannot be read does not stop the others.
        let mut failed = Self::poll_own(st, gh, &own_live, now_ms).err();
        // Also when neither list changed: a job that starts, finishes or queues inside a run
        // does not change the lists.
        let mut live: std::collections::BTreeMap<u64, (String, usize, String)> = Default::default();
        for (id, name, _, created) in st.lists.iter().flatten() {
            if own_live.iter().any(|(o, _, _)| o == id) {
                continue;
            }
            let list = st.lists[1].iter().any(|(i, _, _, _)| i == id) as usize;
            live.insert(*id, (name.clone(), list, created.clone()));
        }
        st.runs.retain(|id, _| live.contains_key(id));
        for (id, (name, list, created)) in live {
            let run = st.runs.entry(id).or_default();
            // A ghost stays one while it is queued: nothing more to read.
            if run.ghost && list == 1 {
                continue;
            }
            // A run whose status in the lists is what it was when its jobs were read, and read
            // not long ago, is not asked about again.
            if run.read_ms > 0
                && run.list == list
                && now_ms.saturating_sub(run.read_ms) < JOBS_AGAIN_MS
            {
                continue;
            }
            let (jobs, etag) = match gh.remote_run_jobs_changed(id, run.etag.as_deref()) {
                Ok(Some(answer)) => answer,
                Ok(None) => {
                    run.name = name;
                    run.list = list;
                    run.read_ms = now_ms.max(1);
                    continue;
                }
                Err(e) => {
                    failed.get_or_insert(e.to_string());
                    continue;
                }
            };
            *run = RunJobs {
                etag,
                name,
                list,
                read_ms: now_ms.max(1),
                ghost: is_ghost_run(list, &created, jobs.is_empty(), now_ms),
                ..Default::default()
            };
            for j in &jobs {
                let mac = job_is_macos(j) as u32;
                match j.status.as_str() {
                    "in_progress" => {
                        run.running += 1;
                        run.macos_running += mac;
                    }
                    "queued" => {
                        run.queued += 1;
                        run.macos_queued += mac;
                    }
                    _ => {}
                }
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// Read the jobs of MASON's own runs in the lists: a run's finished jobs do not change the
    /// lists, so each is asked again (with its ETag) once its last read is [`JOBS_AGAIN_MS`] old.
    fn poll_own(
        st: &mut RepoState,
        gh: &GitHub,
        live: &[(u64, usize, String)],
        now_ms: u64,
    ) -> Result<(), String> {
        st.own_runs
            .retain(|id, _| live.iter().any(|(l, _, _)| l == id));
        let mut failed = None;
        for (id, list, created) in live {
            let run = st.own_runs.entry(*id).or_default();
            if run.ghost && *list == 1 {
                continue;
            }
            if run.read_ms > 0 && now_ms.saturating_sub(run.read_ms) < JOBS_AGAIN_MS {
                continue;
            }
            run.read_ms = now_ms.max(1);
            let answer = gh
                .remote_run_jobs_changed(*id, run.etag.as_deref())
                .unwrap_or_else(|e| {
                    failed.get_or_insert(e.to_string());
                    None
                });
            if let Some((jobs, etag)) = answer {
                run.etag = etag;
                run.done = jobs.iter().filter(|j| j.status == "completed").count() as u32;
                run.queued = jobs.iter().filter(|j| j.status == "queued").count() as u32;
                run.running = jobs.iter().filter(|j| j.status == "in_progress").count() as u32;
                run.macos_live = jobs
                    .iter()
                    .filter(|j| matches!(j.status.as_str(), "queued" | "in_progress"))
                    .filter(|j| job_is_macos(j))
                    .count() as u32;
                run.jobs_read = true;
                run.ghost = is_ghost_run(*list, created, jobs.is_empty(), now_ms);
            }
        }
        failed.map_or(Ok(()), Err)
    }
}

/// How long a run keeps the jobs read for it: then they are asked for again (of another
/// workflow's run, sooner if it moved between the lists).
const JOBS_AGAIN_MS: u64 = 180_000;

/// Seconds between looks at the account's other workflows.
const OTHER_WORKFLOWS_EVERY_S: u64 = 60;

/// Keep the broker told what the account's other workflows have on GitHub's runners, every
/// minute (longer when the GitHub quota is running short, and not at all while it is used up).
/// Nothing runs where no project names a GitHub repository.
pub fn spawn_other_workflows(d: &Arc<Daemon>) {
    if forced_for_tests() || account_repos(d).is_empty() {
        return;
    }
    let mut seen = AccountJobs::default();
    let mut reconciler = Reconciler::default();
    let mut every = OTHER_WORKFLOWS_EVERY_S;
    crate::bg::spawn_loop(d, "other-workflows", move |weak| {
        crate::bg::sleep(Duration::from_secs(every));
        let Some(d) = weak.upgrade() else {
            return false;
        };
        if let Some(w) = github_budget::wait_s() {
            // The quota is used up: the count stands as it is until the reset.
            every = w.min(60);
            return true;
        }
        every = github_budget::paced(OTHER_WORKFLOWS_EVERY_S, Priority::Background);
        let http: Arc<dyn Http> = Arc::new(Curl {
            timeout_s: 30,
            http2: false,
        });
        let sources: Vec<(AccountRepo, GitHub)> = account_repos(&d)
            .into_iter()
            .filter_map(|r| {
                let token = TokenRef::parse(&r.token).ok()?;
                let gh = GitHub::new(http.clone(), &r.api, &r.repo, token);
                Some((r, gh))
            })
            .collect();
        let now = crate::daemon::now_ms();
        let mut other = seen.poll(&sources, now);
        shrink_adopted(&d.broker, &seen.own_done());
        let env = DaemonReconcileEnv {
            d: &d,
            sources: &sources,
            now,
        };
        let complete = !other.stale && other.not_counted.is_empty();
        let view = reconciler.pass(&d.broker, &seen.own_jobs(), &mut other, complete, &env, now);
        *RECONCILE_VIEW.lock().unwrap_or_else(|e| e.into_inner()) = Some(view);
        d.broker.set_other_jobs(other);
        true
    });
}

// ---- the reconcile against GitHub's job list ---------------------------------------------------

/// What GitHub's job list says of one of MASON's own runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OwnJobs {
    pub repo: String,
    pub done: u32,
    pub queued: u32,
    pub running: u32,
    /// Of the queued and running ones, the jobs on macOS runners.
    pub macos: u32,
    /// The jobs were read at least once.
    pub jobs_read: bool,
    /// Queued with no job for [`GHOST_AGE_S`]: GitHub will never run it.
    pub ghost: bool,
    /// GitHub says the run is completed (asked by run id): its hold goes to 0.
    pub completed: bool,
}

impl OwnJobs {
    /// Jobs queued or in progress.
    pub fn live(&self) -> u32 {
        self.queued + self.running
    }
    /// Does the run count: its jobs are known, it is not a ghost and it has live jobs.
    fn counts(&self) -> bool {
        self.jobs_read && !self.ghost && self.live() > 0
    }
}

/// A hold of runner units for a remote run: a lease's grant or an adopted run.
#[derive(Clone)]
pub enum HoldTarget {
    Lease(Grant),
    /// The broker's holder id.
    Adopted(u64),
}

/// One remote hold, with the GitHub run it is for when that is known.
#[derive(Clone)]
pub struct HoldRef {
    pub run_id: Option<u64>,
    pub label: String,
    /// The runner units held (`gha`, `gha-macos`).
    pub units: std::collections::BTreeMap<String, u32>,
    pub target: HoldTarget,
}

/// A hold to cut: the pools to `want`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shrink {
    pub run_id: u64,
    pub label: String,
    pub held: std::collections::BTreeMap<String, u32>,
    pub want: std::collections::BTreeMap<String, u32>,
}

/// A run of MASON's that no hold, lease or record names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unowned {
    pub run_id: u64,
    pub repo: String,
    pub queued: u32,
    pub running: u32,
    pub macos: u32,
}

/// What one reconcile decided. Pure.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub shrink: Vec<Shrink>,
    /// Every unowned run with jobs, the ones to cancel included.
    pub unowned: Vec<Unowned>,
    /// The unowned runs that have been unowned longer than the grace.
    pub cancel: Vec<u64>,
    /// `run <id> (<label>): held H, jobs J`, after the shrinks.
    pub mismatches: Vec<String>,
    /// Runner units the holds keep after the shrinks, and the jobs MASON's runs have live.
    pub held: u32,
    pub jobs: u32,
}

/// Decide the reconcile: cut each hold to the jobs GitHub still has live for its run (never
/// grow one), find the runs that nothing names (`records` are the run ids the records name) and
/// say which have been unowned for longer than `grace_ms` (`since` is the memory of when each was
/// first seen). `complete`: GitHub's lists were read in full, so a hold whose run is in neither
/// is shown as having no jobs. Pure.
pub fn reconcile_plan(
    holds: &[HoldRef],
    own: &std::collections::BTreeMap<u64, OwnJobs>,
    records: &std::collections::BTreeSet<u64>,
    since: &mut std::collections::BTreeMap<u64, u64>,
    complete: bool,
    grace_ms: u64,
    now_ms: u64,
) -> Plan {
    use mason_scheduler::{GHA, GHA_MACOS};
    let mut plan = Plan::default();
    let named: std::collections::BTreeSet<u64> = holds.iter().filter_map(|h| h.run_id).collect();
    for h in holds {
        let held_gha = h.units.get(GHA).copied().unwrap_or(0);
        let Some(rid) = h.run_id else {
            plan.held += held_gha;
            continue;
        };
        let Some(j) = own.get(&rid) else {
            plan.held += held_gha;
            if complete && held_gha > 0 {
                plan.mismatches
                    .push(format!("run {rid} ({}): held {held_gha}, jobs 0", h.label));
            }
            continue;
        };
        let mut after = held_gha;
        if j.counts() || j.completed {
            let mut want = std::collections::BTreeMap::new();
            let (gha_live, macos_live) = if j.completed {
                (0, 0)
            } else {
                (j.live(), j.macos)
            };
            for (pool, live) in [(GHA, gha_live), (GHA_MACOS, macos_live)] {
                if h.units.get(pool).copied().unwrap_or(0) > live {
                    want.insert(pool.to_string(), live);
                }
            }
            if let Some(w) = want.get(GHA) {
                after = *w;
            }
            if !want.is_empty() {
                plan.shrink.push(Shrink {
                    run_id: rid,
                    label: h.label.clone(),
                    held: h.units.clone(),
                    want,
                });
            }
        }
        plan.held += after;
        if j.jobs_read && !j.ghost && !j.completed && after != j.live() {
            plan.mismatches.push(format!(
                "run {rid} ({}): held {after}, jobs {}",
                h.label,
                j.live()
            ));
        }
    }
    let mut unowned_now = std::collections::BTreeSet::new();
    for (rid, j) in own {
        if j.counts() {
            plan.jobs += j.live();
        }
        if !j.counts() || named.contains(rid) || records.contains(rid) {
            continue;
        }
        unowned_now.insert(*rid);
        let first = *since.entry(*rid).or_insert(now_ms);
        if now_ms.saturating_sub(first) > grace_ms {
            plan.cancel.push(*rid);
        }
        plan.unowned.push(Unowned {
            run_id: *rid,
            repo: j.repo.clone(),
            queued: j.queued,
            running: j.running,
            macos: j.macos,
        });
        plan.held += j.live();
    }
    since.retain(|r, _| unowned_now.contains(r));
    plan
}

/// Passes in a row the held units and MASON's live jobs may differ by more than
/// [`DRIFT_TOLERANCE`] before `gha_drift` rises.
pub const DRIFT_PASSES: u32 = 5;
/// The difference the drift alert tolerates.
pub const DRIFT_TOLERANCE: u32 = 2;

/// Counts the passes in a row the held units and the live jobs differ by more than
/// [`DRIFT_TOLERANCE`].
#[derive(Clone, Debug, Default)]
pub struct DriftWatch {
    over: u32,
}

impl DriftWatch {
    /// One pass, after the shrinks and the unowned count acted. `true`: the alert is up.
    pub fn pass(&mut self, held: u32, jobs: u32) -> bool {
        if held.abs_diff(jobs) > DRIFT_TOLERANCE {
            self.over = self.over.saturating_add(1);
        } else {
            self.over = 0;
        }
        self.over >= DRIFT_PASSES
    }
}

/// What the status shows of the last reconcile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReconcileView {
    pub github_running: u32,
    pub github_queued: u32,
    pub held: u32,
    pub mismatches: Vec<String>,
    pub unowned: Vec<String>,
    /// The `gha_drift` alert text, while it is up.
    pub drift: Option<String>,
    /// The broker and the reconcile disagree on the runner units held, two passes running.
    pub holder_mismatch: Option<String>,
}

static RECONCILE_VIEW: Mutex<Option<ReconcileView>> = Mutex::new(None);

/// The last reconcile's view, for `mason status` (none before the first pass).
pub fn reconcile_view() -> Option<ReconcileView> {
    RECONCILE_VIEW
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// The `gha_drift` alert, while it is up: `(key, kind, text)`.
pub fn gha_drift_alert() -> Option<(String, String, String)> {
    let text = reconcile_view()?.drift?;
    Some(("gha_drift".into(), "environment".into(), text))
}

/// The `gha_holders` alert, while it is up: `(key, kind, text)`.
pub fn gha_holder_alert() -> Option<(String, String, String)> {
    let text = reconcile_view()?.holder_mismatch?;
    Some(("gha_holders".into(), "environment".into(), text))
}

/// What the reconcile asks of the outside world.
pub trait ReconcileEnv {
    /// The remote holds: leases' and adopted runs'.
    fn holds(&self) -> Vec<HoldRef>;
    /// The run ids the records name; `full`: every task's records, else the recent ones.
    fn records(&self, full: bool) -> std::collections::BTreeSet<u64>;
    /// Cancel an unowned run of `repo` and delete its ref; the ref, when it was cancelled.
    fn cancel(&self, repo: &str, run: u64) -> Option<String>;
    /// Of the run ids GitHub's live list does not show, the ones GitHub says are completed.
    fn completed(&self, _runs: &[u64]) -> std::collections::BTreeSet<u64> {
        Default::default()
    }
}

/// The reconcile's memory between passes.
#[derive(Default)]
pub struct Reconciler {
    since: std::collections::BTreeMap<u64, u64>,
    drift: DriftWatch,
    /// When each holder with no run id was first seen, by label.
    orphan_since: std::collections::BTreeMap<String, u64>,
    /// How long a holder with no run id is kept; 0: [`ORPHAN_WINDOW_MS`].
    pub orphan_ms: u64,
    /// Passes in a row the broker's runner units and the reconcile's holds differed.
    holder_mismatch_passes: u32,
    /// The jobs of other workflows the broker was last told of.
    last_other_running: u32,
    /// How long a run is unowned before it is cancelled; 0: [`RECONCILE_GRACE_MS`].
    pub grace_ms: u64,
}

/// A run nothing names is cancelled after this long (the record orphan window's floor).
pub const RECONCILE_GRACE_MS: u64 = 30 * 60 * 1000;

impl Reconciler {
    /// Release the holders that name no run once they have been seen for longer than the
    /// orphan window. `true`: one was released.
    fn release_orphans(
        &mut self,
        b: &crate::sched::Broker,
        holds: &[HoldRef],
        now_ms: u64,
    ) -> bool {
        let window = if self.orphan_ms == 0 {
            ORPHAN_WINDOW_MS
        } else {
            self.orphan_ms
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut released = false;
        for h in holds.iter().filter(|h| h.run_id.is_none()) {
            if h.units.values().all(|n| *n == 0) {
                continue;
            }
            seen.insert(h.label.clone());
            let first = *self.orphan_since.entry(h.label.clone()).or_insert(now_ms);
            if now_ms.saturating_sub(first) <= window {
                continue;
            }
            let want: std::collections::BTreeMap<String, u32> =
                h.units.keys().map(|k| (k.clone(), 0)).collect();
            let cut = match &h.target {
                HoldTarget::Lease(g) => g.shrink_to(&want),
                HoldTarget::Adopted(id) => b.shrink_remote_to(*id, &want),
            };
            tracing::warn!(key = %h.label, "a runner hold names no run past the orphan window: released it");
            released |= !cut.is_empty();
        }
        self.orphan_since.retain(|l, _| seen.contains(l));
        released
    }

    /// A reconcile that cancels a run once it has been unowned for longer than `grace_ms`.
    pub fn with_grace(grace_ms: u64) -> Self {
        Reconciler {
            grace_ms,
            ..Default::default()
        }
    }

    /// One pass, from GitHub's job list: cut the holds to the jobs still live, count the
    /// unowned runs in `other` and cancel the ones unowned past the grace. Returns what to show.
    pub fn pass(
        &mut self,
        b: &crate::sched::Broker,
        own: &std::collections::BTreeMap<u64, OwnJobs>,
        other: &mut crate::sched::OtherJobs,
        complete: bool,
        env: &dyn ReconcileEnv,
        now_ms: u64,
    ) -> ReconcileView {
        let grace = if self.grace_ms == 0 {
            RECONCILE_GRACE_MS
        } else {
            self.grace_ms
        };
        let mut holds = env.holds();
        if self.release_orphans(b, &holds, now_ms) {
            holds = env.holds();
        }
        // A held run GitHub's live list lacks is asked about: a completed one goes to 0 units.
        let missing: Vec<u64> = holds
            .iter()
            .filter_map(|h| h.run_id)
            .filter(|r| !own.contains_key(r))
            .collect();
        let owned;
        let own = if complete && !missing.is_empty() {
            let done = env.completed(&missing);
            if done.is_empty() {
                own
            } else {
                let mut m = own.clone();
                for r in done {
                    m.insert(
                        r,
                        OwnJobs {
                            jobs_read: true,
                            completed: true,
                            ..Default::default()
                        },
                    );
                }
                owned = m;
                &owned
            }
        } else {
            own
        };
        let mut plan = reconcile_plan(
            &holds,
            own,
            &env.records(false),
            &mut self.since,
            complete,
            grace,
            now_ms,
        );
        for sh in &plan.shrink {
            for h in holds.iter().filter(|h| h.run_id == Some(sh.run_id)) {
                let cut = match &h.target {
                    HoldTarget::Lease(g) => g.shrink_to(&sh.want),
                    HoldTarget::Adopted(id) => b.shrink_remote_to(*id, &sh.want),
                };
                for (pool, held, now) in cut {
                    tracing::info!(
                        key = %h.label, %pool, held, now, run = sh.run_id,
                        "GitHub has fewer jobs of the run than units held: gave back the rest"
                    );
                }
            }
        }
        let unowned_live: u32 = plan.unowned.iter().map(|u| u.queued + u.running).sum();
        let held_only = plan.held.saturating_sub(unowned_live);
        let broker_own = b
            .used(mason_scheduler::GHA)
            .saturating_sub(self.last_other_running);
        // A cancel is made only after a full walk of the records still names nothing.
        if !plan.cancel.is_empty() {
            let fresh = env.records(true);
            let mut cancelled = vec![];
            for rid in plan.cancel.clone() {
                if fresh.contains(&rid) {
                    continue;
                }
                let Some(u) = plan.unowned.iter().find(|u| u.run_id == rid) else {
                    continue;
                };
                if let Some(git_ref) = env.cancel(&u.repo, rid) {
                    tracing::warn!(run = rid, ref_name = %git_ref, "cancelled an own run no record names");
                    cancelled.push(rid);
                }
            }
            for rid in &cancelled {
                if let Some(u) = plan.unowned.iter().find(|u| u.run_id == *rid) {
                    plan.held = plan.held.saturating_sub(u.queued + u.running);
                    plan.jobs = plan.jobs.saturating_sub(u.queued + u.running);
                }
                self.since.remove(rid);
            }
            plan.unowned.retain(|u| !cancelled.contains(&u.run_id));
        }
        // The runs nothing names are counted against the pool at once.
        let mut parts = vec![];
        for u in &plan.unowned {
            other.gha_running += u.running;
            other.gha_queued += u.queued;
            other.macos_running += u.macos.min(u.running);
            other.macos_queued += u.macos.saturating_sub(u.running);
            parts.push(format!(
                "unowned run {} {} jobs",
                u.run_id,
                u.running + u.queued
            ));
        }
        if !parts.is_empty() {
            if !other.label.is_empty() {
                other.label.push_str(", ");
            }
            other.label.push_str(&parts.join(", "));
        }
        let mut view = ReconcileView {
            held: plan.held,
            mismatches: plan.mismatches.clone(),
            unowned: plan
                .unowned
                .iter()
                .map(|u| format!("unowned run {}: {} jobs", u.run_id, u.queued + u.running))
                .collect(),
            ..Default::default()
        };
        for j in own.values().filter(|j| j.jobs_read && !j.ghost) {
            view.github_running += j.running;
            view.github_queued += j.queued;
        }
        self.last_other_running = other.gha_running;
        if broker_own != held_only {
            self.holder_mismatch_passes = self.holder_mismatch_passes.saturating_add(1);
        } else {
            self.holder_mismatch_passes = 0;
        }
        if self.holder_mismatch_passes >= 2 {
            let names: Vec<String> = holds
                .iter()
                .map(|h| {
                    format!(
                        "{} ({} units, run {})",
                        h.label,
                        h.units.get(mason_scheduler::GHA).copied().unwrap_or(0),
                        h.run_id.map_or("none".to_string(), |r| r.to_string())
                    )
                })
                .collect();
            view.holder_mismatch = Some(format!(
                "the broker holds {broker_own} runner units and the reconcile's holds are {held_only}; holders: {}",
                if names.is_empty() { "none".into() } else { names.join(", ") }
            ));
        }
        if self.drift.pass(plan.held, plan.jobs) {
            let runs: Vec<String> = plan
                .mismatches
                .iter()
                .cloned()
                .chain(view.unowned.iter().cloned())
                .collect();
            view.drift = Some(format!(
                "MASON holds {} runner units and GitHub runs {} of its jobs: {}",
                plan.held,
                plan.jobs,
                runs.join("; ")
            ));
        }
        view
    }
}

/// Cancel one of MASON's own runs that nothing names (refused for a run on any other ref);
/// the run, when it is cancelled or GitHub has finished it already.
pub fn cancel_unowned_run(gh: &GitHub, run: u64) -> Option<ActionRun> {
    let (r, _) = gh.run_changed(run, None).ok()??;
    if r.status != "completed" {
        gh.cancel_own_run(&r).ok()?;
    }
    Some(r)
}

struct DaemonReconcileEnv<'a> {
    d: &'a Arc<Daemon>,
    sources: &'a [(AccountRepo, GitHub)],
    now: u64,
}

impl ReconcileEnv for DaemonReconcileEnv<'_> {
    fn holds(&self) -> Vec<HoldRef> {
        let mut out = vec![];
        for h in lease_holds() {
            let units: std::collections::BTreeMap<String, u32> = h
                .grant
                .units()
                .into_iter()
                .filter(|(k, _)| mason_scheduler::is_gha_pool(k))
                .collect();
            out.push(HoldRef {
                run_id: State::load(&h.record).and_then(|s| s.run_id),
                label: h.label.clone(),
                units,
                target: HoldTarget::Lease(h.grant.clone()),
            });
        }
        for (id, _key, record, units) in self.d.broker.adopted_remote_held() {
            out.push(HoldRef {
                run_id: State::load(&record).and_then(|s| s.run_id),
                label: out_label(&record),
                units,
                target: HoldTarget::Adopted(id),
            });
        }
        out
    }

    fn records(&self, full: bool) -> std::collections::BTreeSet<u64> {
        let roots = record_roots(
            self.d,
            self.now,
            full,
            standing_record_roots(&self.d.cfg.landing_dir(), &self.d.cfg.data_dir),
        );
        named_run_ids(&roots)
    }

    fn completed(&self, runs: &[u64]) -> std::collections::BTreeSet<u64> {
        runs.iter()
            .copied()
            .filter(|run| {
                self.sources.iter().any(|(_, gh)| {
                    matches!(gh.run_changed(*run, None), Ok(Some((r, _))) if r.status == "completed")
                })
            })
            .collect()
    }

    fn cancel(&self, repo: &str, run: u64) -> Option<String> {
        let gh = &self.sources.iter().find(|(r, _)| r.repo == repo)?.1;
        // A record that still names the run (a released one) learns who cancels it, so its
        // no-artifact message does not say "not by MASON".
        let roots = record_roots(
            self.d,
            self.now,
            true,
            standing_record_roots(&self.d.cfg.landing_dir(), &self.d.cfg.data_dir),
        );
        note_cancel(&roots, Some(run), None, RECONCILE_CANCEL_BY);
        let r = cancel_unowned_run(gh, run)?;
        // The ref goes with it, through a project whose remote is this repository.
        for p in self.d.projects().values() {
            let Some(rc) = &p.services.remote else {
                continue;
            };
            if rc.repo != repo {
                continue;
            }
            if let Some(site) = site_for(self.d, &p.id, &p.path) {
                let target = format!("refs/heads/{}", r.branch);
                if git::run(&site.cwd, &["push", &site.remote, "--delete", &target]).is_ok() {
                    delete_ref_caches(&site, &target);
                }
                break;
            }
        }
        Some(r.branch)
    }
}

// ---- the snapshot -----------------------------------------------------------------------------

/// The toolchains a run of `suite` needs (`rust`, `java`, `swift`); the workflow sets up only
/// these. MASON's own suites: `swift*` and `ios*` need Xcode, `compose*` and `android*` need Java
/// and Gradle; every other suite, and a check with no suite, is Rust.
pub fn toolchains(suite: &str) -> Vec<&'static str> {
    if suite.starts_with("swift") || suite.starts_with("ios") {
        vec!["swift"]
    } else if suite.starts_with("compose") || suite.starts_with("android") {
        vec!["java"]
    } else {
        vec!["rust"]
    }
}

/// The Xcode version a command asks for (`DEVELOPER_DIR=/Applications/Xcode_16.4.app`): `16.4`.
/// The runner prefers it and falls back to the image's default Xcode when it is not installed.
pub fn xcode_requested(cmd: &str) -> Option<String> {
    let rest = &cmd[cmd.find("Xcode")? + "Xcode".len()..];
    let rest = rest.strip_prefix(['_', '-', ' '])?;
    let v: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let v = v.trim_end_matches('.').to_string();
    (!v.is_empty()).then_some(v)
}

/// How long to wait before the next try after `n` runs in a row failed for the environment:
/// the base doubled each time, up to 64 times the base.
pub fn env_backoff(base: Duration, n: u32) -> Duration {
    base * (1u32 << n.min(6))
}

/// The `MASON_SKIP_TESTS` value: the host kind on the first line, then one name per line.
pub fn skip_env_value(kind: &str, names: &[String]) -> String {
    let mut v = kind.to_string();
    for n in names {
        v.push('\n');
        v.push_str(n);
    }
    v
}

/// The tests a run's test groups leave out, one name per line (`.mason/run.json` `leave`).
pub const LEAVE_TESTS_ENV: &str = "MASON_LEAVE_TESTS";

/// The file a landing run on this Mac reads the names it leaves out from, in the form of
/// `.mason/run.json` (`scripts/test-shard.py`).
pub const RUN_JSON_ENV: &str = "MASON_RUN_JSON";

/// Move the leave list out of a spec's env into `spec.leave`.
pub fn take_leave(spec: &mut RunSpec) {
    // The list file is this machine's: a runner reads the names from its own `run.json`.
    spec.env.retain(|(k, _)| k != RUN_JSON_ENV);
    let Some(at) = spec.env.iter().position(|(k, _)| k == LEAVE_TESTS_ENV) else {
        return;
    };
    let (_, v) = spec.env.remove(at);
    // A run that is not split reads them too: a landing command does not carry the names.
    if spec.shard_command.is_some() || spec.command.contains("test-shard.py") {
        spec.leave = v.lines().map(str::to_string).collect();
    }
}

/// Move the skip list out of a spec's env into `spec.skip`, when it was made for `kind`.
pub fn take_skip(spec: &mut RunSpec, kind: &str) {
    let Some(at) = spec.env.iter().position(|(k, _)| k == SKIP_TESTS_ENV) else {
        return;
    };
    let (_, v) = spec.env.remove(at);
    let mut lines = v.lines();
    if lines.next() == Some(kind) && spec.shard_command.is_some() {
        let skip: Vec<String> = lines.map(str::to_string).collect();
        let union: std::collections::BTreeSet<&String> =
            spec.shard_lists.iter().flatten().collect();
        spec.skip = skip
            .into_iter()
            .filter(|n| union.is_empty() || union.contains(n))
            .collect();
    }
}

/// `.mason/run.json`: what the runner is told, from the pinned definition.
pub fn run_json(spec: &RunSpec) -> String {
    let env: serde_json::Map<String, serde_json::Value> = spec
        .env
        .iter()
        // Only MASON's own facts go to a runner; the value is public in a public repository.
        .filter(|(k, _)| {
            k.starts_with("MASON_") && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
        .collect();
    // Colourless, so the daemon's line parsers read cargo's `--> file:line` as written.
    let mut env = env;
    env.insert("CARGO_TERM_COLOR".into(), "never".into());
    env.insert("NO_COLOR".into(), "1".into());
    // ci.yml's exit-scripts job skips the Swift and Compose builds; a remote run does too.
    if spec.suite.starts_with("exit-scripts") {
        for k in ["MASON_SKIP_SWIFT", "MASON_SKIP_COMPOSE"] {
            env.entry(k.to_string())
                .or_insert_with(|| serde_json::Value::String("1".into()));
        }
    }
    // A cargo-workspace run on GitHub bounds each test executable (scripts/test-shard.py reads
    // it), so one hung executable cannot take the whole 58 min step; its output is kept.
    if spec.suite == "cargo-workspace" {
        env.entry("MASON_TEST_EXE_LIMIT_S".to_string())
            .or_insert_with(|| serde_json::Value::String("1500".into()));
    }
    // The `run` step stops a couple of minutes before MASON cancels the run, so the upload step
    // still runs and the output so far reaches us (#776).
    let timeout_min = step_timeout_min(spec.limit);
    serde_json::json!({
        "toolchains": toolchains(&spec.suite),
        "run": spec.id,
        "project": spec.project,
        "suite": spec.suite,
        "build": spec.build,
        "command": spec.command,
        "rerun": spec.rerun,
        "results_file": spec.results_file,
        "limit_s": spec.limit.as_secs(),
        "timeout_min": timeout_min,
        "runs_on": spec.runs_on,
        "xcode": xcode_requested(&spec.command),
        "env": env,
        "shards": spec.shards.max(1),
        "matrix": spec.active(),
        "shard_lists": spec.shard_lists,
        "first": spec.first,
        "skip": spec.skip,
        "leave": spec.leave,
        "shard_command": spec.shard_command,
    })
    .to_string()
}

fn git_in(cwd: &Path, index: &Path, args: &[&str], stdin: Option<&[u8]>) -> Result<String, String> {
    use std::io::Write;
    let mut cmd = git::command_in(cwd);
    cmd.args(["-c", "user.name=MASON", "-c", "user.email=mason@localhost"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(cwd)
        .env("GIT_INDEX_FILE", index)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("cannot run git: {e}"))?;
    if let (Some(bytes), Some(mut si)) = (stdin, child.stdin.take()) {
        si.write_all(bytes).map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A commit of what a local run in `wt` would see, plus the trust overlay (see the module
/// docs). The worktree, its index and `HEAD` are not touched: the files are added to a
/// temporary index. Returns the commit's SHA.
pub fn snapshot(
    wt: &Path,
    base_ref: &str,
    workflow: Option<&str>,
    run_json: &str,
    message: &str,
) -> Result<String, String> {
    snapshot_with(wt, base_ref, workflow, false, run_json, message)
}

/// The `diff-tree --raw` lines of `.github/workflows` between `from` and `to`.
const WORKFLOW_DIFF: [&str; 4] = ["diff-tree", "-r", "--no-renames", "--raw"];

/// What a `diff-tree --raw` listing of the workflows holds, one line per file: `mode blob path`,
/// or `D path`. The old side is left out, so a base that moved under the same files reads the same.
fn workflow_lines(raw: &str) -> String {
    let mut out = String::new();
    for line in raw.lines() {
        // ":100644 100644 <old> <new> M\t<path>"
        let Some((meta, name)) = line.split_once('\t') else {
            continue;
        };
        let f: Vec<&str> = meta.trim_start_matches(':').split_whitespace().collect();
        let (Some(mode), Some(sha), Some(kind)) = (f.get(1), f.get(3), f.get(4)) else {
            continue;
        };
        if kind.starts_with('D') {
            out.push_str(&format!("D {name}\n"));
        } else {
            out.push_str(&format!("{mode} {sha} {name}\n"));
        }
    }
    out
}

/// The workflow files the commit `rev` changes since its merge base with `base_ref`, as
/// [`workflow_lines`]. Empty: none.
pub(crate) fn workflow_content_at(
    repo: &Path,
    base_ref: &str,
    rev: &str,
) -> Result<String, String> {
    let mb = git::run(repo, &["merge-base", base_ref, rev]).map_err(|e| e.to_string())?;
    let mut args = WORKFLOW_DIFF.to_vec();
    args.extend([mb.trim(), rev, "--", ".github/workflows"]);
    let raw = git::run(repo, &args).map_err(|e| e.to_string())?;
    Ok(workflow_lines(&raw))
}

/// [`workflow_content_at`] of what a snapshot of the worktree `wt` would hold, its uncommitted
/// and untracked files included. The worktree and its index are not touched.
pub(crate) fn workflow_content(wt: &Path, base_ref: &str) -> Result<String, String> {
    with_temp_index(|index| {
        let g = |args: &[&str]| git_in(wt, index, args, None);
        g(&["read-tree", "HEAD"])?;
        // `add` refuses a path that is neither on disk nor in the index.
        if wt.join(".github/workflows").exists() {
            g(&["add", "-A", "--", ".github/workflows"])?;
        } else {
            g(&[
                "rm",
                "-r",
                "--cached",
                "-q",
                "--ignore-unmatch",
                "--",
                ".github/workflows",
            ])?;
        }
        let tree = g(&["write-tree"])?;
        let mb = g(&["merge-base", base_ref, "HEAD"])?;
        let mut args = WORKFLOW_DIFF.to_vec();
        args.extend([mb.as_str(), tree.as_str(), "--", ".github/workflows"]);
        Ok(workflow_lines(&g(&args)?))
    })
}

/// `f` with the path of an index file of its own, removed afterwards.
fn with_temp_index<T>(f: impl FnOnce(&Path) -> Result<T, String>) -> Result<T, String> {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = std::env::temp_dir().join(format!(
        "mason-snapshot-{}-{}-{}",
        std::process::id(),
        now_ms(),
        N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let r = f(&tmp.join("index"));
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

/// Starts the refusal of a snapshot whose workflow files are not the ones approved.
const WORKFLOWS_MOVED: &str = "the branch's workflow files changed since they were approved";

/// [`snapshot`], and with `branch_workflows` the workflow files the branch itself changed
/// (added, edited or deleted since its merge base with `base_ref`) are kept as the branch has
/// them, so a workflow fix is proven by its own run. Every other workflow file is still the base
/// branch's, and a kept one that runs on `mason/run/**` is refused like a base one. Only for a
/// task whose protected changes a person approved (decision 2019).
pub fn snapshot_with(
    wt: &Path,
    base_ref: &str,
    workflow: Option<&str>,
    branch_workflows: bool,
    run_json: &str,
    message: &str,
) -> Result<String, String> {
    snapshot_gated(
        wt,
        base_ref,
        workflow,
        &if branch_workflows {
            BranchWorkflows::Branch
        } else {
            BranchWorkflows::Base
        },
        &[],
        run_json,
        message,
    )
}

/// [`snapshot_with`], and with `gates` (globs, `[testing] gates`) the base branch's files that
/// match them are put under `.mason-gates/` as the base has them, whatever the worktree did to
/// them: the run's `MASON_GATES` points there, so the suite commands run the base's scripts
/// (#2380). Anything the worktree has under `.mason-gates/` is dropped.
pub fn snapshot_gated(
    wt: &Path,
    base_ref: &str,
    workflow: Option<&str>,
    branch_workflows: &BranchWorkflows,
    gates: &[String],
    run_json: &str,
    message: &str,
) -> Result<String, String> {
    with_temp_index(|index| {
        let g = |args: &[&str], stdin: Option<&[u8]>| git_in(wt, index, args, stdin);
        g(&["read-tree", "HEAD"], None)?;
        // Everything a local run would see: modified, deleted, new and untracked files (not the
        // ignored ones, which a local run's checkout does not carry either).
        g(&["add", "-A"], None)?;
        // What the branch has of workflows, before the base's replace them.
        let branch_tree = if *branch_workflows != BranchWorkflows::Base && workflow.is_some() {
            Some(g(&["write-tree"], None)?)
        } else {
            None
        };
        // A run for a node has no workflow: the node runs the command itself and nothing of
        // GitHub's is involved, so the tree is what a local run would see, as it is.
        if let Some(workflow) = workflow {
            // No workflow of the task's runs on these refs...
            g(
                &[
                    "rm",
                    "-r",
                    "--cached",
                    "-q",
                    "--ignore-unmatch",
                    "--",
                    ".github/workflows",
                ],
                None,
            )?;
            // ...except the base branch's own copy of ours.
            let path = format!(".github/workflows/{workflow}");
            let blob = g(&["rev-parse", &format!("{base_ref}:{path}")], None)
                .map_err(|e| format!("the base branch ({base_ref}) has no {path}: {e}"))?;
            // A run starts by dispatch; a workflow that also runs on the push would start it twice.
            let own = g(&["cat-file", "blob", &blob], None)?;
            if mason_adapters::runref::fires_on(
                &mason_adapters::runref::push_trigger(&own),
                "mason/run/x",
            ) {
                return Err(format!(
                    "the base branch ({base_ref}) has {path}, which runs on `mason/run/**`; a run is started by dispatch, so the push would start it twice (see `mason doctor`)"
                ));
            }
            g(
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("100644,{blob},{path}"),
                ],
                None,
            )?;
            // And the base branch's copy of every other workflow (tests read `ci.yml`), never the
            // task's. None of them may run on `mason/run/**`: it would run with our secrets.
            let listing = g(
                &["ls-tree", "-r", base_ref, "--", ".github/workflows"],
                None,
            )?;
            for line in listing.lines() {
                let Some((meta, name)) = line.split_once('\t') else {
                    continue;
                };
                let mut m = meta.split_whitespace();
                let (mode, kind, sha) = (m.next(), m.next(), m.next());
                if name == path || kind != Some("blob") {
                    continue;
                }
                let (Some(mode), Some(sha)) = (mode, sha) else {
                    continue;
                };
                if name.ends_with(".yml") || name.ends_with(".yaml") {
                    let text = g(&["cat-file", "blob", sha], None)?;
                    if mason_adapters::runref::fires_on(
                        &mason_adapters::runref::push_trigger(&text),
                        "mason/run/x",
                    ) {
                        return Err(format!(
                            "the base branch ({base_ref}) has {name}, which runs on `mason/run/**`; a remote run would start it with the repository's secrets (see `mason doctor`)"
                        ));
                    }
                }
                g(
                    &[
                        "update-index",
                        "--add",
                        "--cacheinfo",
                        &format!("{mode},{sha},{name}"),
                    ],
                    None,
                )?;
            }
        }
        if !gates.is_empty() {
            g(
                &[
                    "rm",
                    "-r",
                    "--cached",
                    "-q",
                    "--ignore-unmatch",
                    "--",
                    crate::gates::REMOTE_DIR,
                ],
                None,
            )?;
            for (path, blob, mode) in crate::gates::files_of(wt, base_ref, gates)? {
                g(
                    &[
                        "update-index",
                        "--add",
                        "--cacheinfo",
                        &format!("{mode},{blob},{}/{path}", crate::gates::REMOTE_DIR),
                    ],
                    None,
                )?;
            }
        }
        // The workflows the branch changed come back over the base's (decision 2019).
        if let Some(tree) = &branch_tree {
            let mb = g(&["merge-base", base_ref, "HEAD"], None).map_err(|e| {
                format!(
                    "no merge base with {base_ref} to tell which workflows the branch changed: {e}"
                )
            })?;
            let changes = g(
                &[
                    "diff-tree",
                    "-r",
                    "--no-renames",
                    "--raw",
                    &mb,
                    tree,
                    "--",
                    ".github/workflows",
                ],
                None,
            )?;
            // The very listing that is kept below is the one checked against the approval.
            if let BranchWorkflows::Approved(approved) = branch_workflows {
                let now = workflow_lines(&changes);
                if !now.is_empty() && now != *approved {
                    return Err(format!("{WORKFLOWS_MOVED}; the run is placed again"));
                }
            }
            for line in changes.lines() {
                // ":100644 100644 <old> <new> M\t<path>"
                let Some((meta, name)) = line.split_once('\t') else {
                    continue;
                };
                let f: Vec<&str> = meta.trim_start_matches(':').split_whitespace().collect();
                let (Some(mode), Some(sha), Some(kind)) = (f.get(1), f.get(3), f.get(4)) else {
                    continue;
                };
                if kind.starts_with('D') {
                    g(
                        &["rm", "--cached", "-q", "--ignore-unmatch", "--", name],
                        None,
                    )?;
                    continue;
                }
                if name.ends_with(".yml") || name.ends_with(".yaml") {
                    let text = g(&["cat-file", "blob", sha], None)?;
                    if mason_adapters::runref::fires_on(
                        &mason_adapters::runref::push_trigger(&text),
                        "mason/run/x",
                    ) {
                        return Err(format!(
                            "the branch changes {name}, which runs on `mason/run/**`; a remote run would start it with the repository's secrets"
                        ));
                    }
                }
                g(
                    &[
                        "update-index",
                        "--add",
                        "--cacheinfo",
                        &format!("{mode},{sha},{name}"),
                    ],
                    None,
                )?;
            }
        }
        let spec_blob = g(&["hash-object", "-w", "--stdin"], Some(run_json.as_bytes()))?;
        g(
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("100644,{spec_blob},.mason/run.json"),
            ],
            None,
        )?;
        // The runner's checkout is shallow and has no base, so the change's file list is made
        // here, where the history is (s759): the files that differ from the merge base with the
        // base branch, the dirty worktree included. Without a merge base there is no list, and
        // the scripts that read it fall back to git.
        if let Ok(mb) = g(&["merge-base", base_ref, "HEAD"], None) {
            let tree = g(&["write-tree"], None)?;
            let files = g(
                &[
                    "diff-tree",
                    "-r",
                    "--name-only",
                    "--no-renames",
                    "--diff-filter=ACDMRT",
                    &mb,
                    &tree,
                ],
                None,
            )?;
            let mut text = files;
            if !text.is_empty() {
                text.push('\n');
            }
            let blob = g(&["hash-object", "-w", "--stdin"], Some(text.as_bytes()))?;
            g(
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("100644,{blob},.mason/changed-files.txt"),
                ],
                None,
            )?;
            let base_blob = g(
                &["hash-object", "-w", "--stdin"],
                Some(format!("{mb}\n").as_bytes()),
            )?;
            g(
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("100644,{base_blob},.mason/base-sha"),
                ],
                None,
            )?;
            // The exit scripts the coverage map selects for this change (decision 1658): the
            // runner cannot read the map, so the daemon decides here, where the history is.
            // A command that names its scripts (a develop check's own, decision 1709, or a fast
            // track) needs no selection.
            if run_json.contains("run-changed-exit-scripts")
                && !run_json.contains("MASON_EXIT_ONLY=")
            {
                let tree = g(&["write-tree"], None)?;
                let map = crate::exitcov::load_fresh(crate::exitcov::now_secs());
                if let Ok((sel, _)) = crate::exitcov::decide(&g, map.as_ref(), &mb, &tree, None) {
                    tracing::info!("{}", sel.summary());
                    let sel_blob = g(
                        &["hash-object", "-w", "--stdin"],
                        Some(sel.render().as_bytes()),
                    )?;
                    g(
                        &[
                            "update-index",
                            "--add",
                            "--cacheinfo",
                            &format!("100644,{sel_blob},{}", crate::exitcov::SELECTION_FILE),
                        ],
                        None,
                    )?;
                }
            }
        }
        let tree = g(&["write-tree"], None)?;
        g(&["commit-tree", &tree, "-p", "HEAD", "-m", message], None)
    })
}

// ---- the record -------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct State {
    ref_name: String,
    sha: String,
    tree_key: String,
    pushed_ms: u64,
    run_id: Option<u64>,
    url: String,
    created_at: String,
    picked_ms: Option<u64>,
    pickup_s: Option<u64>,
    runs_on: String,
    collected: bool,
    /// The run was seen `completed`: a 304 later (its ETag does not change after the end) still
    /// means "completed", so a failed artifact download is tried again (#1541).
    completed: bool,
    completed_ms: Option<u64>,
    /// Failed reads of a finished coverage map's artifacts ([`collect_finished_map`]).
    dl_fails: u32,
    /// Per artifact not yet downloaded: the downloads that failed (an error, not "no such
    /// artifact") since the run ended, and when the first did.
    dl_by: BTreeMap<String, (u32, u64)>,
    /// GitHub finished the run while no thread of ours was collecting it, and its units were
    /// given back (#787). The record is still attachable: a later call for the same run
    /// clears this and collects the result from GitHub.
    released: bool,
    ref_deleted: bool,
    /// The workflow was dispatched on the ref (once; a restarted daemon finds the run by SHA).
    dispatched: bool,
    /// The run was stopped (or its dispatch failed after GitHub may have taken it) while GitHub
    /// had not yet listed it, so it could not be cancelled. The record and ref stay for the
    /// reaper, which cancels the run once it is listed ([`settle_pending`]).
    cancel_pending: bool,
    /// Who made the cancel MASON sent for this run: "shutdown", "backstop", "limit", "owner" or
    /// "pickup". A finished map abandoned without sending a cancel uses "stale".
    cancelled_by: String,
    code: i32,
    signal: i32,
    timed_out: bool,
    ran_ms: Option<u64>,
    /// Where the run ended ("build" or "run"), empty when not said.
    phase: String,
    /// The run step's time in s, from `result.json`.
    run_s: Option<u64>,
    /// The run step's `timeout-minutes`.
    timeout_min: Option<u64>,
    /// The runner's `OS/ARCH` from `result.json`, empty when not said.
    platform: String,
    /// The shards of the run, 1-based; empty for a run that is not sharded.
    shards: Vec<u32>,
    /// What each collected shard sent besides its output (`<id>.shard-<k>.log`), so a daemon
    /// that restarts after the run was collected still has its parts: `k:listed:code:signal`.
    parts: Vec<(u32, u32, i32, i32, u64, u64)>,
}

impl State {
    /// The jobs of the run still queued or in progress: its shards less those whose part was
    /// collected already (their runners are free). At least one while the run is out.
    fn jobs_out(&self) -> u32 {
        let total = self.shards.len().max(1);
        let done = self
            .shards
            .iter()
            .filter(|k| self.parts.iter().any(|p| p.0 == **k))
            .count();
        (total - done).max(1) as u32
    }

    fn save(&self, path: &Path) {
        let opt = |o: Option<u64>| o.map(|n| n.to_string()).unwrap_or_default();
        let _ = write_kv(
            path,
            &[
                ("ref", self.ref_name.clone()),
                ("sha", self.sha.clone()),
                ("tree_key", self.tree_key.clone()),
                ("pushed_ms", self.pushed_ms.to_string()),
                ("run_id", opt(self.run_id)),
                ("url", self.url.clone()),
                ("created_at", self.created_at.clone()),
                ("picked_ms", opt(self.picked_ms)),
                ("pickup_s", opt(self.pickup_s)),
                ("runs_on", self.runs_on.clone()),
                ("collected", (self.collected as u8).to_string()),
                ("completed", (self.completed as u8).to_string()),
                ("completed_ms", opt(self.completed_ms)),
                ("dl_fails", self.dl_fails.to_string()),
                (
                    "dl_by",
                    self.dl_by
                        .iter()
                        .map(|(name, (n, first))| format!("{name}:{n}:{first}"))
                        .collect::<Vec<_>>()
                        .join(","),
                ),
                ("released", (self.released as u8).to_string()),
                ("ref_deleted", (self.ref_deleted as u8).to_string()),
                ("dispatched", (self.dispatched as u8).to_string()),
                ("cancel_pending", (self.cancel_pending as u8).to_string()),
                ("cancelled_by", self.cancelled_by.clone()),
                ("code", self.code.to_string()),
                ("signal", self.signal.to_string()),
                ("timed_out", (self.timed_out as u8).to_string()),
                ("ran_ms", opt(self.ran_ms)),
                ("phase", self.phase.clone()),
                ("run_s", opt(self.run_s)),
                ("timeout_min", opt(self.timeout_min)),
                ("platform", self.platform.clone()),
                (
                    "parts",
                    self.parts
                        .iter()
                        .map(|p| format!("{}:{}:{}:{}:{}:{}", p.0, p.1, p.2, p.3, p.4, p.5))
                        .collect::<Vec<_>>()
                        .join(","),
                ),
                (
                    "shards",
                    self.shards
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(","),
                ),
            ],
        );
    }

    fn load(path: &Path) -> Option<State> {
        let kv = read_kv(path).ok()?;
        let s = |k: &str| kv.get(k).cloned().unwrap_or_default();
        let n = |k: &str| kv.get(k).and_then(|v| v.parse::<u64>().ok());
        let flag = |k: &str| kv.get(k).is_some_and(|v| v == "1");
        let sha = s("sha");
        if sha.is_empty() {
            return None;
        }
        Some(State {
            ref_name: s("ref"),
            sha,
            tree_key: s("tree_key"),
            pushed_ms: n("pushed_ms").unwrap_or(0),
            run_id: n("run_id"),
            url: s("url"),
            created_at: s("created_at"),
            picked_ms: n("picked_ms"),
            pickup_s: n("pickup_s"),
            runs_on: s("runs_on"),
            collected: flag("collected"),
            completed: flag("completed"),
            completed_ms: n("completed_ms"),
            dl_fails: s("dl_fails").parse().unwrap_or(0),
            dl_by: s("dl_by")
                .split(',')
                .filter_map(|e| {
                    let mut f = e.split(':');
                    let name = f.next()?.to_string();
                    Some((name, (f.next()?.parse().ok()?, f.next()?.parse().ok()?)))
                })
                .collect(),
            released: flag("released"),
            ref_deleted: flag("ref_deleted"),
            dispatched: flag("dispatched"),
            cancel_pending: flag("cancel_pending"),
            cancelled_by: s("cancelled_by"),
            code: s("code").parse().unwrap_or(0),
            signal: s("signal").parse().unwrap_or(0),
            timed_out: flag("timed_out"),
            ran_ms: n("ran_ms"),
            phase: s("phase"),
            run_s: n("run_s"),
            timeout_min: n("timeout_min"),
            platform: s("platform"),
            shards: s("shards")
                .split(',')
                .filter_map(|v| v.parse().ok())
                .collect(),
            parts: s("parts")
                .split(',')
                .filter_map(|p| {
                    let f: Vec<&str> = p.split(':').collect();
                    let n = |i: usize| f.get(i).and_then(|v| v.parse::<i64>().ok());
                    Some((
                        n(0)? as u32,
                        n(1)? as u32,
                        n(2)? as i32,
                        n(3)? as i32,
                        n(4)? as u64,
                        n(5)? as u64,
                    ))
                })
                .collect(),
        })
    }

    fn where_text(&self) -> String {
        let mut t = format!("ran on GitHub ({})", self.runs_on);
        if !self.url.is_empty() {
            t.push_str(&format!(", run {}", self.url));
        }
        if let Some(s) = self.pickup_s {
            t.push_str(&format!(", picked up after {s} s"));
        }
        t
    }
}

/// The ref a run is pushed to: one per run, never reused.
pub fn ref_name(project: &str, id: &str) -> String {
    let clean = |s: &str| {
        s.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                    c
                } else {
                    '-'
                }
            })
            .collect::<String>()
    };
    format!("mason/run/{}/{}", clean(project), clean(id))
}

/// `2026-11-20T10:00:06Z` as seconds since the epoch.
pub fn parse_iso(s: &str) -> Option<u64> {
    let (date, time) = s.trim().trim_end_matches('Z').split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time
        .split(':')
        .map(|x| x.split('.').next()?.parse::<i64>().ok());
    let (h, mi, sec) = (t.next()??, t.next()??, t.next()??);
    // Days from civil (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    u64::try_from(days * 86400 + h * 3600 + mi * 60 + sec).ok()
}

// ---- stale run refs ---------------------------------------------------------------------------

/// A run ref older than this with no live record is a leftover of a crash or a killed run.
pub const STALE_REF_AGE_S: u64 = 24 * 3600;
/// The sweep looks at the remote this often, not on every pass.
const STALE_SWEEP_EVERY_MS: u64 = 30 * 60 * 1000;

/// The refs the run records under `roots` name as still in use: pushed, not collected, not
/// deleted. Records sit next to a run's log, in a task's directory or a landing directory.
pub fn live_run_refs(roots: &[PathBuf]) -> std::collections::HashSet<String> {
    live_refs_of(&load_records(roots))
}

/// The refs of the loaded records that are still in use (pushed, not collected, not deleted).
fn live_refs_of(records: &[(PathBuf, State)]) -> std::collections::HashSet<String> {
    records
        .iter()
        .filter(|(_, st)| !st.ref_deleted && !st.collected)
        .map(|(_, st)| st.ref_name.clone())
        .collect()
}

/// Every record under `roots`, loaded once.
fn load_records(roots: &[PathBuf]) -> Vec<(PathBuf, State)> {
    run_records(roots)
        .into_iter()
        .filter_map(|p| State::load(&p).map(|st| (p, st)))
        .collect()
}

/// What the run records say about each run ref, for the sweep: the refs of runs still out
/// (`live`) and, for the others, when the ref was pushed (`finished`, seconds). A run is out
/// until its record says it was collected, released, completed or its ref deleted; a run whose
/// cancel is pending stays out, since the reaper still has to cancel it. Any running record of
/// a ref makes the ref live.
#[derive(Debug, Default, Clone)]
pub struct RunRefRecords {
    pub live: std::collections::HashSet<String>,
    pub finished: std::collections::HashMap<String, u64>,
}

pub fn run_ref_records(roots: &[PathBuf]) -> RunRefRecords {
    let mut out = RunRefRecords::default();
    for rec in run_records(roots) {
        let Some(st) = State::load(&rec) else {
            continue;
        };
        if st.ref_name.is_empty() {
            continue;
        }
        let ended = st.collected || st.released || st.completed || st.ref_deleted;
        if !ended || (st.cancel_pending && !st.ref_deleted) {
            out.live.insert(st.ref_name);
        } else {
            let t = out.finished.entry(st.ref_name).or_insert(0);
            *t = (*t).max(st.pushed_ms / 1000);
        }
    }
    let live = out.live.clone();
    out.finished.retain(|r, _| !live.contains(r));
    out
}

/// Delete the stale run refs among `refs` (`(ref name, sha)` as the remote lists them): older
/// than [`STALE_REF_AGE_S`] and not in `live`. The age is `time_of` (the commit's time); when
/// that is unknown, a ref whose record says the run ended (`finished`, ref -> push time) is aged
/// by the record, and a ref with no record is kept. `delete` removes one and says whether it
/// did. Each deletion is logged. Returns the refs deleted.
pub fn sweep_run_refs(
    refs: &[(String, String)],
    live: &std::collections::HashSet<String>,
    finished: &std::collections::HashMap<String, u64>,
    now_s: u64,
    time_of: &dyn Fn(&str) -> Option<u64>,
    delete: &mut dyn FnMut(&str) -> bool,
) -> Vec<String> {
    let aged: Vec<(String, Option<u64>)> = refs
        .iter()
        .filter(|(r, _)| !live.contains(r))
        .map(|(r, sha)| (r.clone(), time_of(sha).or_else(|| finished.get(r).copied())))
        .collect();
    let mut gone = vec![];
    for r in mason_adapters::runref::stale_refs(&aged, live, now_s, STALE_REF_AGE_S) {
        if delete(&r) {
            tracing::info!(ref_name = %r, "deleted a stale run ref (older than 24 h, no live run record)");
            gone.push(r);
        }
    }
    gone
}

/// A branch on the remote that the pipeline did not create, reported and never deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForeignBranch {
    pub name: String,
    /// `Some(true)` merged into the base, `Some(false)` not, `None` when the commit is not here.
    pub merged: Option<bool>,
    /// The command the owner can run to delete it.
    pub delete_command: String,
}

/// The branches in `heads` (`(name, sha)`) that are neither the base nor under `mason/`.
pub fn foreign_branches(
    heads: &[(String, String)],
    base_branch: &str,
    remote: &str,
    merged: &dyn Fn(&str) -> Option<bool>,
) -> Vec<ForeignBranch> {
    heads
        .iter()
        .filter(|(n, _)| {
            n != base_branch && n != "develop" && n != "main" && !n.starts_with("mason/")
        })
        .map(|(n, sha)| ForeignBranch {
            name: n.clone(),
            merged: merged(sha),
            delete_command: format!("git push {remote} --delete {n}"),
        })
        .collect()
}

/// What one pass over a remote did.
#[derive(Debug, Default)]
pub struct RemoteSweep {
    pub deleted: Vec<String>,
    pub foreign: Vec<ForeignBranch>,
}

/// One pass over the remote at `cwd`: delete its stale run refs ([`sweep_run_refs`]) and list the
/// branches that are not the pipeline's. `None` when the remote cannot be listed.
#[allow(clippy::too_many_arguments)]
pub fn sweep_remote(
    cwd: &Path,
    remote: &str,
    base_ref: &str,
    records: &RunRefRecords,
    now_s: u64,
    time_of: &dyn Fn(&str) -> Option<u64>,
    after_delete: &dyn Fn(&str),
) -> Option<RemoteSweep> {
    let listing = git::run(cwd, &["ls-remote", "--heads", remote]).ok()?;
    let heads: Vec<(String, String)> = listing
        .lines()
        .filter_map(|l| {
            let (sha, r) = l.split_once('\t')?;
            Some((r.strip_prefix("refs/heads/")?.to_string(), sha.to_string()))
        })
        .collect();
    let runs: Vec<(String, String)> = heads
        .iter()
        .filter(|(n, _)| n.starts_with("mason/run/"))
        .cloned()
        .collect();
    let deleted = sweep_run_refs(
        &runs,
        &records.live,
        &records.finished,
        now_s,
        time_of,
        &mut |r| {
            let ok = git::run(
                cwd,
                &["push", remote, "--delete", &format!("refs/heads/{r}")],
            )
            .is_ok();
            if ok {
                after_delete(r);
            }
            ok
        },
    );
    let base_branch = base_ref.rsplit('/').next().unwrap_or(base_ref);
    let foreign = foreign_branches(&heads, base_branch, remote, &|sha| {
        let o = git::command_in(cwd)
            .args(["merge-base", "--is-ancestor", sha, base_ref])
            .output()
            .ok()?;
        match o.status.code() {
            Some(0) => Some(true),
            Some(1) => Some(false),
            _ => None,
        }
    });
    Some(RemoteSweep { deleted, foreign })
}

/// The safety sweep's part: for each project with `[remote_runs]`, delete its stale run refs. At most
/// every half hour; a remote that cannot be reached is tried again next time.
pub fn sweep_stale_refs(d: &Arc<Daemon>) {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if !any_remote(d) {
        return;
    }
    let now = now_ms();
    let last = LAST.load(std::sync::atomic::Ordering::SeqCst);
    if last != 0 && now.saturating_sub(last) < STALE_SWEEP_EVERY_MS {
        return;
    }
    LAST.store(now, std::sync::atomic::Ordering::SeqCst);
    // Off the sweep's thread: it lists the remote and asks GitHub for each ref's age.
    let d = d.clone();
    std::thread::spawn(move || {
        let _caller = github_budget::as_caller("remote-sweep");
        sweep_stale_refs_now(&d, now)
    });
}

fn sweep_stale_refs_now(d: &Daemon, now: u64) {
    // Narrowed to the recent tasks except once an hour: a ref is deleted when no record names it
    // live, so the view must stay complete; the last full walk's records are merged in.
    static WALK: std::sync::LazyLock<Mutex<Backstop<RunRefRecords>>> =
        std::sync::LazyLock::new(|| Mutex::new(Backstop::new(RunRefRecords::default())));
    let full = WALK.lock().unwrap_or_else(|e| e.into_inner()).full_due(now);
    let roots = record_roots(
        d,
        now,
        full,
        standing_record_roots(&d.cfg.landing_dir(), &d.cfg.data_dir),
    );
    let mut records = run_ref_records(&roots);
    {
        let mut w = WALK.lock().unwrap_or_else(|e| e.into_inner());
        if full {
            w.cached = records.clone();
            w.full_done(now);
        } else {
            records = merge_run_ref_records(records, &w.cached);
        }
    }
    let projects: Vec<String> = d
        .projects()
        .values()
        .filter(|p| p.services.remote.is_some())
        .map(|p| p.id.clone())
        .collect();
    let mut report = String::new();
    for id in projects {
        let Some(p) = project_cfg(d, &id) else {
            continue;
        };
        let Some(site) = site_for(d, &id, &p.path) else {
            continue;
        };
        let Some(out) = sweep_remote(
            &site.cwd,
            &site.remote,
            &site.base_ref,
            &records,
            now / 1000,
            &|sha| site.gh.commit_time(sha),
            &|r| delete_ref_caches(&site, &format!("refs/heads/{r}")),
        ) else {
            continue;
        };
        if !out.deleted.is_empty() {
            tracing::info!(project = %id, count = out.deleted.len(), "swept stale run refs");
        }
        for f in &out.foreign {
            let state = match f.merged {
                Some(true) => "merged into the base",
                Some(false) => "not merged",
                None => "merge state unknown",
            };
            report.push_str(&format!(
                "{id}: {} ({state}): {}\n",
                f.name, f.delete_command
            ));
        }
    }
    // Housekeeping report for the owner: never deleted by the pipeline.
    let _ = std::fs::write(d.cfg.data_dir.join("foreign-branches.txt"), report);
}

// ---- running ----------------------------------------------------------------------------------

// `Finished` is passed by value everywhere a run ends; boxing it would touch every caller.
#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Outcome {
    Done(Finished),
    /// The owner skipped or forced, or the task is gone: the run was cancelled.
    Stopped(StopWhy),
}

pub(crate) fn cancellation_pending(dir: &Path, id: &str) -> bool {
    State::load(&record_path(dir, id)).is_some_and(|st| st.cancel_pending)
}

pub(crate) fn record_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.remote"))
}

/// Delete the Actions caches a deleted run ref saved (best effort: they would only crowd the
/// repository's 10 GB limit, and GitHub evicts them after 7 days anyway).
fn delete_ref_caches(site: &Site, git_ref: &str) {
    if let Err(e) = site.gh.delete_caches_for_ref(git_ref) {
        tracing::warn!(ref_name = %git_ref, "could not delete the run ref's caches: {e}");
    }
}

/// Delete the run's ref (best effort, remembered in the record).
fn delete_ref(site: &Site, st: &mut State, rec: &Path) {
    if st.ref_deleted {
        return;
    }
    let target = format!("refs/heads/{}", st.ref_name);
    let r = git::run(&site.cwd, &["push", &site.remote, "--delete", &target]);
    // A ref that is already gone is as good as deleted.
    if r.is_ok()
        || r.as_ref()
            .is_err_and(|e| e.stderr.contains("does not exist"))
    {
        st.ref_deleted = true;
        delete_ref_caches(site, &target);
    } else if let Err(e) = r {
        tracing::warn!(ref_name = %st.ref_name, "could not delete the run ref: {e}");
    }
    st.save(rec);
}

/// Cancel the run of `st`. `true`: nothing is left to cancel (no run was ever started) or every
/// run found was cancelled. `false`: a run may be out that could not be reached, because GitHub
/// has not listed it yet (a dispatch answers no run id), the look failed, or the cancel was
/// refused; the caller keeps the record so the reaper tries again ([`retire`]).
fn cancel(site: &Site, st: &State) -> bool {
    let runs = match st.run_id {
        Some(id) => vec![ActionRun {
            id,
            branch: st.ref_name.clone(),
            // The record says GitHub finished the run: it needs no cancel, and GitHub answers a
            // cancel of it with 409 every time (a record stuck as `cancel_pending` asked every
            // two minutes for hours, 2026-12-16).
            status: if st.completed {
                "completed".into()
            } else {
                String::new()
            },
            ..Default::default()
        }],
        None if !st.dispatched && !st.cancel_pending => return true,
        None => match site.gh.runs_for_sha(&st.sha) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(ref_name = %st.ref_name, "could not look for the run to cancel: {e}");
                return false;
            }
        },
    };
    let mine: Vec<&ActionRun> = runs.iter().filter(|r| r.branch == st.ref_name).collect();
    if mine.is_empty() {
        return false;
    }
    let mut all = true;
    // A run GitHub already finished needs no cancel (and would refuse one).
    for r in mine.into_iter().filter(|r| r.status != "completed") {
        if let Err(e) = site.gh.cancel_own_run(r) {
            if cancel_refused_as_over(&e.detail) {
                continue;
            }
            tracing::warn!(run = r.id, "could not cancel the run: {e}");
            all = false;
        }
    }
    all
}

/// Is a refused cancel GitHub's way of saying the run is already over ("Cannot cancel a workflow
/// run that is completed")? Then there is nothing left to cancel. Pure.
pub fn cancel_refused_as_over(detail: &str) -> bool {
    detail.contains("HTTP 409") && detail.contains("run that is completed")
}

/// Stop following a run that is, or may be, out: cancel it, delete its ref and end its record.
/// When the run cannot be reached yet the record and the ref stay, marked `cancel_pending`, for
/// the reaper ([`settle_pending`]): a record is never dropped while a dispatch may have made a
/// run nothing else would find.
fn retire(site: &Site, st: &mut State, rec: &Path) {
    retire_by(site, st, rec, "pickup")
}

/// [`retire`] for a stop: a detached stop leaves the run and its record alone.
fn retire_for(site: &Site, st: &mut State, rec: &Path, why: StopWhy) {
    if why == StopWhy::Detached {
        return;
    }
    retire_by(site, st, rec, why.by())
}

/// [`retire`], recording `by` as who cancelled the run.
fn retire_by(site: &Site, st: &mut State, rec: &Path, by: &str) {
    st.cancelled_by = by.to_string();
    st.save(rec);
    if !cancel(site, st) {
        st.cancel_pending = true;
        st.save(rec);
        tracing::info!(
            ref_name = %st.ref_name,
            "the run is not listed on GitHub yet: kept its record to cancel it later"
        );
        return;
    }
    delete_ref(site, st, rec);
    let _ = std::fs::remove_file(rec);
}

const MAP_MAX_AGE_MS: u64 = 6 * 3600 * 1000;
const MAP_MAX_FAILURES: u32 = 3;

fn give_up_map(rec: &Path, st: &mut State, reason: &str) {
    st.cancelled_by = "stale".into();
    st.save(rec);
    let _ = std::fs::write(rec.with_file_name("refresh"), "");
    tracing::warn!(run_id = ?st.run_id, %reason, "coverage map: giving up finished run");
}

/// Only read existing artifacts. The ordinary executor can dispatch replacement shards,
/// which would require a lease. Return false when the run still needs a runner.
pub(crate) fn collect_finished_map(site: &Site, dir: &Path, tip: &str) -> bool {
    use crate::covmap;
    let id = format!("covmap-{}", &tip[..12]);
    let rec = record_path(&dir.join("remote"), &id);
    let Some(mut st) = State::load(&rec) else {
        return false;
    };
    let Some(run) = st.run_id else { return false };
    if !st.completed && !st.released {
        match site.gh.run_changed(run, None) {
            Ok(Some((r, _))) if r.status == "completed" => {}
            Ok(Some(_)) => return false,
            Err(e) if e.kind == ErrorKind::NotFound => {
                st.released = true;
                give_up_map(&rec, &mut st, "GitHub no longer has the run");
                delete_ref(site, &mut st, &rec);
                return true;
            }
            _ => return true, // status unknown, try again next pass
        }
    }
    st.completed = true;
    st.released = true;
    st.completed_ms.get_or_insert(site.clock.now_ms());
    st.save(&rec);
    delete_ref(site, &mut st, &rec);
    let zip = rec.with_extension("zip");
    let mut map: Option<covmap::CoverageMap> = None;
    let mut error = None;
    let shards = if st.shards.is_empty() {
        &[1][..]
    } else {
        &st.shards
    };
    let mut kept = 0;
    for &k in shards {
        let name = artifact_name(!st.shards.is_empty(), k);
        match site.gh.download_artifact(run, &name, &zip) {
            Ok(false) => continue,
            Err(e) => {
                error = Some(e.to_string());
                continue;
            }
            Ok(true) => {}
        }
        // Read just the expected member, including from a cut-off shard without result.json.
        let part = Command::new(unzip_program())
            .arg("-p")
            .arg(&zip)
            .arg(format!("results/{}", covmap::results_name(k)))
            .output()
            .map_err(|e| e.to_string())
            .and_then(|o| {
                if !o.status.success() {
                    return Err(format!("cannot unpack {name}: {}", o.status));
                }
                covmap::accept(
                    std::str::from_utf8(&o.stdout).map_err(|e| e.to_string())?,
                    tip,
                )
            });
        let _ = std::fs::remove_file(&zip);
        match part {
            Ok(part) => {
                kept += 1;
                match &mut map {
                    Some(m) => m.absorb(&part),
                    None => map = Some(part),
                }
            }
            Err(e) => error = Some(e),
        }
    }
    if let Some(m) = map {
        if let Err(e) = covmap::save_adopted(dir, &site.cwd, m, kept < shards.len()) {
            tracing::warn!("coverage map: cannot save adopted map: {e}");
            return true;
        }
        st.collected = true;
        st.save(&rec);
    } else if let Some(e) = error {
        st.dl_fails = st.dl_fails.saturating_add(1);
        if st.dl_fails >= MAP_MAX_FAILURES {
            give_up_map(&rec, &mut st, &format!("three failed artifact reads: {e}"));
        } else {
            st.save(&rec);
        }
    } else {
        give_up_map(&rec, &mut st, "all artifacts missing or expired");
    }
    true
}

/// The ids of the runs recorded in `dir` (named `<prefix>...`) that a daemon left going: not
/// collected, not cancelled, ref not deleted. Oldest record first. A later start attaches to
/// them by running the same id again ([`execute`] finds the record).
pub fn live_run_ids(dir: &Path, prefix: &str) -> Vec<String> {
    live_run_ids_at(dir, prefix, now_ms())
}

fn live_run_ids_at(dir: &Path, prefix: &str, now: u64) -> Vec<String> {
    let mut found: Vec<(u64, String)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let id = record_id(&p)?;
            if !id.starts_with(prefix) || p.extension()? != "remote" {
                return None;
            }
            let mut st = State::load(&p)?;
            let map = id.starts_with("covmap-");
            if map && !st.cancelled_by.is_empty() {
                return None;
            }
            let unread_map =
                map && st.released && st.run_id.is_some() && !st.collected && !st.cancel_pending;
            if unread_map {
                // Older reapers wrote the record at release without a completion timestamp.
                let ended = st
                    .completed_ms
                    .or_else(|| {
                        Some(
                            e.metadata()
                                .ok()?
                                .modified()
                                .ok()?
                                .duration_since(std::time::UNIX_EPOCH)
                                .ok()?
                                .as_millis() as u64,
                        )
                    })
                    .unwrap_or(st.pushed_ms);
                if now.saturating_sub(ended) > MAP_MAX_AGE_MS {
                    give_up_map(&p, &mut st, "completed over six hours ago");
                    return None;
                }
                if st.dl_fails >= MAP_MAX_FAILURES {
                    give_up_map(&p, &mut st, "three failed artifact reads");
                    return None;
                }
            }
            (!st.collected
                && !st.cancel_pending
                && (!st.ref_deleted || unread_map)
                && !st.ref_name.is_empty())
            .then_some((st.pushed_ms, id))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, id)| id).collect()
}

/// The id a run's ref is named from: `<tag>-<id>`, or just the id without a tag.
fn tagged_id(tag: &str, id: &str) -> String {
    if tag.is_empty() {
        id.to_string()
    } else {
        format!("{tag}-{id}")
    }
}

/// This coordinator's tag, kept in `<data_dir>/run-owner` and made on first use. It is what
/// tells this coordinator's runs from another's on a shared repository.
pub fn coordinator_tag(data_dir: &Path) -> String {
    let path = data_dir.join("run-owner");
    if let Ok(t) = std::fs::read_to_string(&path) {
        let t = t.trim();
        if !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric()) {
            return t.to_string();
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tag = format!(
        "c{:08x}",
        (nanos ^ (std::process::id() as u128) << 20) as u32
    );
    let _ = std::fs::create_dir_all(data_dir);
    let _ = std::fs::write(&path, format!("{tag}\n"));
    tag
}

/// How long a run cut off at its limit is given, after the cancel, to end and show its artifact.
const CANCEL_ARTIFACT_WAIT_MS: u64 = 180_000;

/// The output a cancelled run uploaded, or nothing when no artifact comes within
/// [`CANCEL_ARTIFACT_WAIT_MS`] (or the run is unknown).
fn output_after_cancel(site: &Site, st: &State, scratch: &Path) -> (Vec<u8>, Files) {
    let Some(id) = st.run_id else {
        return (vec![], vec![]);
    };
    let deadline = site.clock.now_ms().saturating_add(CANCEL_ARTIFACT_WAIT_MS);
    let names: Vec<(u32, String)> = if st.shards.is_empty() {
        vec![(1, ARTIFACT.to_string())]
    } else {
        st.shards
            .iter()
            .map(|k| (*k, artifact_name(true, *k)))
            .collect()
    };
    loop {
        let done =
            matches!(site.gh.run_changed(id, None), Ok(Some((r, _))) if r.status == "completed");
        if done {
            let mut out = vec![];
            let mut results: Files = vec![];
            for (k, name) in &names {
                let _ = std::fs::remove_dir_all(scratch);
                if std::fs::create_dir_all(scratch).is_err() {
                    continue;
                }
                let zip = scratch.join(format!("cut-{k}.zip"));
                if !matches!(site.gh.download_artifact(id, name, &zip), Ok(true)) {
                    continue;
                }
                // The result files of a shard that finished before the cut (#2857).
                let into = scratch.join(format!("cut-files-{k}"));
                let _ = Command::new(unzip_program())
                    .args(["-q", "-o"])
                    .arg(&zip)
                    .args(["results/*", "-d"])
                    .arg(&into)
                    .output();
                results.extend(regular_files(&into.join("results")));
                // Only `output.log`: a cut-off run may have no `result.json`.
                if let Ok(o) = Command::new(unzip_program())
                    .args(["-p"])
                    .arg(&zip)
                    .arg("output.log")
                    .output()
                {
                    if o.status.success() {
                        // A shard of a split run says whether it ended on its own: a result
                        // in its artifact means it ran everything it was given.
                        if !st.shards.is_empty() {
                            let ended = Command::new(unzip_program())
                                .args(["-p"])
                                .arg(&zip)
                                .arg("result.json")
                                .output()
                                .is_ok_and(|r| r.status.success());
                            out.extend(crate::cutrerun::shard_heading(*k, ended).into_bytes());
                        }
                        out.extend(o.stdout);
                    }
                }
            }
            if !out.is_empty() || !results.is_empty() {
                return (out, results);
            }
        }
        if site.clock.now_ms() >= deadline {
            return (vec![], vec![]);
        }
        site.clock.sleep(5_000);
    }
}

fn unzip_program() -> &'static str {
    if Path::new("/usr/bin/unzip").exists() {
        "/usr/bin/unzip"
    } else {
        "unzip"
    }
}

/// What `read_artifact` says of an artifact the runner made no `result.json` for.
const NO_RESULT_JSON: &str = "the artifact has no result.json";

/// The minutes the workflow's `run` step may take of a run limited to `limit`: a couple of
/// minutes less, so the upload step still runs (#776).
fn step_timeout_min(limit: Duration) -> u64 {
    limit.as_secs().div_ceil(60).saturating_sub(2).max(1)
}

/// Did a job of the run stay on its runner for the whole of the `run` step's allowance? Such a
/// job was stopped by GitHub at the step limit, before it could write `result.json` (and before
/// MASON's own limit, which is two minutes later). The job's own start and end say so; a job
/// with no end time is measured to `now` from when the run was picked up.
fn hit_step_limit(
    jobs: &[mason_adapters::github::ActionJob],
    picked_ms: Option<u64>,
    now_ms: u64,
    limit: Duration,
) -> bool {
    let allowed_s = step_timeout_min(limit) * 60;
    jobs.iter().filter(|j| is_run_job(&j.name)).any(|j| {
        let started = j.started_at.as_deref().and_then(parse_iso);
        let ended = j.completed_at.as_deref().and_then(parse_iso);
        match (started, ended) {
            (Some(a), Some(b)) => b.saturating_sub(a) >= allowed_s,
            _ => picked_ms.is_some_and(|p| now_ms.saturating_sub(p) / 1000 >= allowed_s),
        }
    })
}

/// What the artifact holds.
struct Artifact {
    /// 1-based; 1 for a run that is not sharded.
    shard: u32,
    output: Vec<u8>,
    code: i32,
    signal: i32,
    build_s: u64,
    run_s: u64,
    /// `"build"` or `"run"`: where the run ended; absent from older runners.
    phase: Option<String>,
    /// The runner's OS (`RUNNER_OS`) and architecture (`RUNNER_ARCH`); absent from older runners.
    os: Option<String>,
    arch: Option<String>,
    /// The results file(s) the suite names, as paths relative to the worktree.
    results: Vec<(PathBuf, Vec<u8>)>,
}

/// Every regular file under `root` (symlinks are skipped), as a path relative to it made of
/// plain components only.
fn regular_files(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = vec![];
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(root.join(&rel)) else {
            continue;
        };
        for e in rd.flatten() {
            let r = rel.join(e.file_name());
            let Ok(m) = std::fs::symlink_metadata(e.path()) else {
                continue;
            };
            if m.is_dir() {
                stack.push(r);
            } else if m.is_file()
                && r.components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                if let Ok(b) = std::fs::read(e.path()) {
                    out.push((r, b));
                }
            }
        }
    }
    out.sort();
    out
}

fn read_artifact(zip: &Path, into: &Path) -> Result<Artifact, String> {
    let o = Command::new(unzip_program())
        .args(["-q", "-o"])
        .arg(zip)
        .args(["output.log", "result.json", "results/*", "-d"])
        .arg(into)
        .output()
        .map_err(|e| format!("cannot run unzip: {e}"))?;
    // unzip exits 11 when some named member is absent (`results/*` is optional).
    if !o.status.success() && o.status.code() != Some(11) {
        return Err(format!(
            "unzip: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    let regular = |name: &str| -> Option<Vec<u8>> {
        let p = into.join(name);
        let m = std::fs::symlink_metadata(&p).ok()?;
        if !m.is_file() {
            return None;
        }
        std::fs::read(p).ok()
    };
    let output = regular("output.log").ok_or("the artifact has no output.log")?;
    let meta = regular("result.json").ok_or(NO_RESULT_JSON)?;
    let v: serde_json::Value =
        serde_json::from_slice(&meta).map_err(|e| format!("result.json: {e}"))?;
    Ok(Artifact {
        shard: 1,
        output,
        code: v["code"].as_i64().ok_or("result.json has no code")? as i32,
        signal: v["signal"].as_i64().unwrap_or(0) as i32,
        build_s: v["build_s"].as_u64().unwrap_or(0),
        run_s: v["run_s"].as_u64().unwrap_or(0),
        phase: v["phase"]
            .as_str()
            .filter(|p| matches!(*p, "build" | "run"))
            .map(str::to_string),
        os: v["os"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        arch: v["arch"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        results: regular_files(&into.join("results")),
    })
}

/// The `output.log` of an artifact that was read into `into` (the one a cut-off run uploads
/// without a `result.json`).
fn cut_output(into: &Path) -> Vec<u8> {
    std::fs::read(into.join("output.log")).unwrap_or_default()
}

/// Files as (path relative to the worktree, bytes).
type Files = Vec<(PathBuf, Vec<u8>)>;

/// The result files of a cut-off artifact read into `into` (what a shard wrote before the cut).
fn cut_results(into: &Path) -> Files {
    regular_files(&into.join("results"))
}

/// Put result files where a local run would have left them.
fn write_results(cwd: &Path, files: &Files) {
    for (rel, bytes) in files {
        let p = cwd.join(rel);
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(p, bytes);
    }
}

/// A run that was stopped at the limit (MASON's, or the workflow step's): recorded as timed out
/// with the output kept and a closing line naming the tests that never finished, so the
/// failing-names and still-running logic see it as it sees a cut-off run. `kept` is the output
/// so far; `note` is the cut-off line.
fn record_cut(
    site: &Site,
    st: &mut State,
    log: &Path,
    rec: &Path,
    kept: &[u8],
    results: &Files,
    note: &str,
) -> Outcome {
    // What the shards that finished before the cut uploaded stays, for the caller to use (#2857).
    write_results(&site.cwd, results);
    st.timed_out = true;
    st.code = -1;
    st.signal = 9;
    st.collected = true;
    let mut text = String::from_utf8_lossy(kept).into_owned();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(note);
    text.push('\n');
    let hung = crate::suites::still_running(&text);
    if !hung.is_empty() {
        text.push_str(&format!(
            "Tests that started and never finished: {}\n",
            hung.join(", ")
        ));
    }
    let _ = std::fs::write(log, &text);
    st.save(rec);
    delete_ref(site, st, rec);
    Outcome::Done(finished_from(st, log))
}

fn finished_from(st: &State, log: &Path) -> Finished {
    let parts = st
        .parts
        .iter()
        .map(|p| Part {
            shard: p.0,
            listed: p.1,
            code: p.2,
            signal: p.3,
            run_s: p.4,
            build_s: p.5,
            output: crate::jobs::read_lossy(&part_log(log, p.0)).unwrap_or_default(),
        })
        .collect();
    Finished {
        code: st.code,
        signal: st.signal,
        output: crate::jobs::read_lossy(log).unwrap_or_default(),
        timed_out: st.timed_out,
        stop: None,
        ran_ms: st.ran_ms,
        phase: Some(st.phase.clone()).filter(|p| !p.is_empty()),
        run_s: st.run_s,
        timeout_min: st.timeout_min,
        platform: Some(st.platform.clone()).filter(|p| !p.is_empty()),
        ran_on: st.where_text(),
        parts,
        missing: vec![],
    }
}

/// The result of the run `<id>.remote` in `dir` records, when it was collected whole, ran on
/// the tree `tree_key` and is a result about the code ([`no_result`]).
pub fn collected(dir: &Path, id: &str, tree_key: &str) -> Option<Finished> {
    let st = State::load(&record_path(dir, id))?;
    if !st.collected || st.tree_key != tree_key {
        return None;
    }
    let r = Ok(Outcome::Done(finished_from(
        &st,
        &dir.join(format!("{id}.log")),
    )));
    match (no_result(&r, Duration::ZERO), r) {
        (None, Ok(Outcome::Done(f))) => Some(f),
        _ => None,
    }
}

/// Remove the record `<id>.remote` in `dir` when its run was collected, with its `<id>.where`
/// and shard logs: a run starting afresh under `id` writes its own `<id>.log`, which the record
/// must not be read with. A record that is not collected stays: its run may be live. The record
/// goes last, so a removal that failed is tried again.
pub(crate) fn discard_collected(dir: &Path, id: &str) -> Result<(), String> {
    let rec = record_path(dir, id);
    let Some(st) = State::load(&rec).filter(|st| st.collected) else {
        return Ok(());
    };
    let log = dir.join(format!("{id}.log"));
    remove_old(&dir.join(format!("{id}.where")))?;
    for p in &st.parts {
        remove_old(&part_log(&log, p.0))?;
    }
    remove_old(&rec)
}

/// Remove a file an earlier run left; one that is not there is removed already.
pub(crate) fn remove_old(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(format!("cannot remove {}: {e}", path.display()))
        }
        _ => Ok(()),
    }
}

/// The file a collected shard's output is kept in, beside the run's log.
fn part_log(log: &Path, shard: u32) -> PathBuf {
    log.with_extension(format!("shard-{shard}.log"))
}

/// What [`ensure_units_held`] decided.
#[derive(Debug, PartialEq, Eq)]
enum Held {
    /// The grant holds the units: push.
    Yes,
    /// Told to stop while it waited for them again.
    Stopped,
    /// The grant holds none and has no lease to ask with: nothing is pushed (#3116).
    NoLease,
}

/// A run is pushed only while its grant holds its units (#1957): a grant that has a lease behind
/// it and gave them back asks again first. [`Held::Stopped`]: told to stop while it waited. A grant
/// with no lease behind it cannot ask, and its run is not pushed: an unheld run oversubscribes the
/// pool until the reconcile finds it. The refusal is logged with the caller that made the grant.
fn ensure_units_held(
    grant: &Grant,
    st: &State,
    id: &str,
    stop: &dyn Fn() -> Option<StopWhy>,
) -> Held {
    let units = units_for(&st.runs_on, st.shards.len().max(1) as u32);
    if grant.holds_for(&units) {
        return Held::Yes;
    }
    if grant.giver().is_some() {
        return if grant.regain(units, stop) {
            Held::Yes
        } else {
            Held::Stopped
        };
    }
    tracing::warn!(
        id,
        caller = grant.origin(),
        ?units,
        "refusing to push a run whose grant holds no runner units and has no lease to ask with"
    );
    Held::NoLease
}

/// Run `spec` on GitHub, or collect the run a record in `dir` says is already made. `stop` is
/// polled while the run waits and runs: `Some` cancels it. The log is written to
/// `<dir>/<id>.log`, and the results file (when the suite has one) to `site.cwd`, where a
/// local run would have left it.
pub fn execute(
    site: &Site,
    spec: &RunSpec,
    dir: &Path,
    stop: &dyn Fn() -> Option<StopWhy>,
    grant: &Grant,
) -> Result<Outcome, Fail> {
    let mut live = Live::default();
    let began = site.clock.now_ms();
    let rec = record_path(dir, &spec.id);
    crate::remote_runs::follow(&rec, &spec.id, began);
    let out = execute_watched(site, spec, dir, stop, grant, &mut live);
    // The entry can outlive this watch (another attempt, a wait for units): say why it ended.
    let why = match &out {
        Ok(Outcome::Done(_)) => "the run ended".to_string(),
        Ok(Outcome::Stopped(why)) => format!("the step stopped ({})", why.by()),
        Err(Fail::Environmental(why) | Fail::Error(why)) => why.clone(),
    };
    crate::remote_runs::gave_up(&rec, &why, site.clock.now_ms());
    let watched = site.clock.now_ms().saturating_sub(began);
    note_queued_ms(runner_queue_ms(&live.jobs, live.created_s, watched));
    out
}

/// [`execute`], leaving in `live` the last view of the run's jobs.
fn execute_watched(
    site: &Site,
    spec: &RunSpec,
    dir: &Path,
    stop: &dyn Fn() -> Option<StopWhy>,
    grant: &Grant,
    live: &mut Live,
) -> Result<Outcome, Fail> {
    let _caller = github_budget::as_caller("remote-run");
    let _ = std::fs::create_dir_all(dir);
    let rec = record_path(dir, &spec.id);
    let log = dir.join(format!("{}.log", spec.id));
    // A replacement map can have the same tip and tree key as the expired run.
    let mut loaded = State::load(&rec)
        .filter(|st| !(spec.id.starts_with("covmap-") && st.cancelled_by == "stale"));
    // A run is reused only for the tree and command it ran. A record for another key (or an old
    // one with none) is superseded: its run is cancelled if live, its ref and record go, and the
    // run starts again.
    if let Some(old) = loaded.take() {
        if old.tree_key != spec.tree_key {
            tracing::info!(
                id = %spec.id,
                old_tree = %old.tree_key,
                new_tree = %spec.tree_key,
                "not reusing the earlier run: it was made on another tree"
            );
            let mut old = old;
            if !old.collected {
                old.cancelled_by = "superseded".into();
                cancel(site, &old);
            }
            delete_ref(site, &mut old, &rec);
            let _ = std::fs::remove_file(&rec);
            let _ = std::fs::remove_file(dir.join(format!("{}.log", spec.id)));
        } else {
            loaded = Some(old);
        }
    }
    let (mut st, resumed) = match loaded {
        Some(s) => (s, true),
        None => {
            let name = ref_name(&spec.project, &tagged_id(&site.owner_tag, &spec.id));
            let sha = snapshot_gated(
                &site.cwd,
                &site.base_ref,
                Some(&site.workflow),
                &site.branch_workflows,
                &crate::gates::globs_of(&spec.env),
                &run_json(spec),
                &format!("mason run {} ({})", spec.id, spec.suite),
            )
            .map_err(|e| {
                if e.contains("the base branch") || e.starts_with(WORKFLOWS_MOVED) {
                    Fail::Environmental(e)
                } else {
                    Fail::Error(format!("cannot snapshot the worktree: {e}"))
                }
            })?;
            let st = State {
                ref_name: name,
                sha,
                tree_key: spec.tree_key.clone(),
                pushed_ms: site.clock.now_ms(),
                runs_on: spec.runs_on.clone(),
                shards: if spec.sharded() {
                    spec.active()
                } else {
                    vec![]
                },
                ..Default::default()
            };
            // The record first: a daemon that dies between here and the push finds the run.
            st.save(&rec);
            (st, false)
        }
    };
    if st.released {
        // Attached again after the reaper gave its units back: the run is collected as usual.
        st.released = false;
        st.save(&rec);
    }
    if st.collected {
        delete_ref(site, &mut st, &rec);
        return Ok(Outcome::Done(finished_from(&st, &log)));
    }
    if !resumed {
        // Skipped (or the step has its result) before anything is sent: nothing to take down.
        if let Some(why) = stop() {
            let _ = std::fs::remove_file(&rec);
            return Ok(Outcome::Stopped(why));
        }
        match ensure_units_held(grant, &st, &spec.id, stop) {
            Held::Yes => {}
            Held::Stopped => {
                let _ = std::fs::remove_file(&rec);
                return Ok(Outcome::Stopped(stop().unwrap_or(StopWhy::Skipped)));
            }
            Held::NoLease => {
                let _ = std::fs::remove_file(&rec);
                return Err(Fail::Environmental(format!(
                    "no node or GitHub runner can take the run yet: not pushing {}, no runner \
                     units are held for it and there is no lease to ask for them (made by {})",
                    spec.id,
                    grant.origin()
                )));
            }
        }
        if let Err(e) = push(site, &st) {
            let _ = std::fs::remove_file(&rec);
            return Err(Fail::Environmental(format!(
                "could not push {}: {e}",
                st.ref_name
            )));
        }
        // The push can take minutes of retries: look again before the run is started.
        if let Some(why) = stop() {
            retire_for(site, &mut st, &rec, why);
            return Ok(Outcome::Stopped(why));
        }
        if let Err(e) = dispatch(site, spec, &mut st, &rec) {
            // The ref is there; no run was started unless GitHub took the dispatch and the
            // answer was lost (`cancel_pending`): then the run is cancelled when it is found.
            retire(site, &mut st, &rec);
            return Err(Fail::Environmental(format!(
                "could not start {} on GitHub: {e}",
                st.ref_name
            )));
        }
    } else if !st.dispatched && st.run_id.is_none() {
        if let Some(why) = stop() {
            retire_for(site, &mut st, &rec, why);
            return Ok(Outcome::Stopped(why));
        }
        // A daemon that died between the push and the dispatch: start the run, unless GitHub
        // already has one for this commit.
        let known = site
            .gh
            .runs_for_sha(&st.sha)
            .map(|v| v.iter().any(|r| r.branch == st.ref_name));
        match known {
            Ok(true) => {
                st.dispatched = true;
                st.save(&rec);
            }
            _ => {
                let _ = push(site, &st);
                if let Some(why) = stop() {
                    retire_for(site, &mut st, &rec, why);
                    return Ok(Outcome::Stopped(why));
                }
                if let Err(e) = dispatch(site, spec, &mut st, &rec) {
                    retire(site, &mut st, &rec);
                    return Err(Fail::Environmental(format!(
                        "could not start {} on GitHub: {e}",
                        st.ref_name
                    )));
                }
            }
        }
    }
    let mut poller = run_poller(site.poll_s);
    let mut outage_since: Option<u64> = None;
    // MASON's limit, the pickup timeout, the spill and the move to a node are judged only on a
    // fresh view of the run: not before this process has read it, nor after a poll that failed
    // (the quota, or GitHub not reached), when it may have been picked up or have ended unseen.
    let mut blind = true;
    let mut artifact_misses = 0u32;
    // The jobs whose runner unit has been given back (#820).
    let mut gave: std::collections::HashSet<String> = Default::default();
    let per_job = units_for(&spec.runs_on, 1);
    let mut room = RoomCache::default();
    let mut room_node = MoveRoomCache::default();
    let mut landing = live_move(site, &st.tree_key)
        .and_then(|m| m.landing.as_ref())
        .and_then(|f| f(&spec.id))
        .map(LandingWait::new);
    let mut refused_said = false;
    let mut held_back = false;
    let scratch = dir.join(format!("{}.remote-artifact", spec.id));
    loop {
        if let Some(why) = stop() {
            retire_for(site, &mut st, &rec, why);
            return Ok(Outcome::Stopped(why));
        }
        let now = site.clock.now_ms();
        // A run that a runner has, or that cannot be seen, waits in no node's line: a unit is
        // never held while waiting for GitHub (#3885).
        if st.picked_ms.is_some()
            || work_started(&live.jobs)
            || github_budget::wait_s().is_some()
            || outage_since.is_some()
        {
            if let Some(l) = landing.as_mut() {
                l.withdraw(now);
            }
        }
        // The limit counts from when a runner took the job, not from the push.
        if let Some(p) = st.picked_ms {
            // (A run seen to have ended is only being collected. While the quota is used up the
            // run can be neither seen nor cancelled.)
            let past = now >= p.saturating_add(spec.limit.as_millis() as u64);
            if past && !blind && !st.completed && github_budget::wait_s().is_none() {
                st.cancelled_by = "limit".into();
                st.save(&rec);
                cancel(site, &st);
                // The output so far (the workflow uploads it even for a cut-off run), then the
                // cut-off line naming the tests that never finished.
                let (kept, found) = output_after_cancel(site, &st, &scratch);
                let found = if spec.results_file.is_some() {
                    found
                } else {
                    vec![]
                };
                let _ = std::fs::remove_dir_all(&scratch);
                let note = format!(
                    "(the run was cancelled after its limit of {} s on the runner)",
                    spec.limit.as_secs()
                );
                st.timeout_min = Some(step_timeout_min(spec.limit));
                return Ok(record_cut(site, &mut st, &log, &rec, &kept, &found, &note));
            }
        } else if github_budget::wait_s().is_some() {
            // GitHub's quota is used up until its reset: whether a runner has the run cannot be
            // seen, so the wait for one is not counted (and nothing can be cancelled either).
        } else if !blind && !build_running(&live.jobs) {
            // (A run whose `build` job is compiling is being worked: nothing below applies.)
            // Not picked up yet. A run that is due to come back here (favor-remote's
            // `spill_after`, or `pickup_timeout`) does so only with room for it here when the site
            // can say (`local_room`); otherwise it stays on GitHub, where a runner may still take
            // it. A site without a room function falls back at the timeout as it always did.
            let waited = now.saturating_sub(pickup_clock_from(
                st.pushed_ms,
                parse_iso(&st.created_at),
                now,
            ));
            let timed_out = waited >= site.pickup_timeout.as_millis() as u64;
            // #2523: unpicked for the move bound and a node has room: the run did no work, so
            // it is cancelled and the caller places it on the node. The node's unit is taken
            // first (#3739): without one the run keeps its place in GitHub's queue.
            if let Some(m) = live_move(site, &st.tree_key) {
                if waited >= m.after.as_millis() as u64 && !work_started(&live.jobs) {
                    let unit = match landing.as_mut() {
                        Some(l) => l.unit(&spec.id, now),
                        None if timed_out => None,
                        None => {
                            let unit = room_node.reserve(m, now);
                            if unit.is_none() && !refused_said {
                                refused_said = true;
                                let why = m.why.as_ref().map(|f| f()).unwrap_or_default();
                                tracing::info!(run = %spec.id, "no node unit to move the queued run to: {why}");
                            }
                            unit
                        }
                    };
                    if let Some(unit) = unit {
                        // The jobs may be old: read them as they are now, so a run that has
                        // started is not cancelled. Dropping `unit` gives it back.
                        let fresh = match st.run_id {
                            Some(id) => {
                                live.refresh(site, id, now).is_ok() && !work_started(&live.jobs)
                            }
                            None => true,
                        };
                        if fresh {
                            m.moved(&st.tree_key, unit);
                            retire(site, &mut st, &rec);
                            return Err(Fail::Environmental(format!(
                                "{MOVED_TO_NODE}no runner picked up {} within {} s and a node has room for it",
                                st.ref_name,
                                waited / 1000
                            )));
                        }
                        room_node.refused = Some(now);
                    }
                }
            }
            let gated = site.fallback_local && site.local_room.is_some();
            let spill = gated && spill_due(waited, site.spill_after, true);
            if timed_out || spill {
                let why = if gated { room.no_room(site, now) } else { None };
                match why {
                    Some(why) => {
                        // No runner and no room here: wait up to twice the pickup timeout,
                        // then end as "no result (infrastructure)", not red, no round charged.
                        if waited
                            >= site
                                .no_place_wait
                                .map_or(2 * site.pickup_timeout, |w| w)
                                .as_millis() as u64
                        {
                            retire(site, &mut st, &rec);
                            return Err(Fail::Environmental(format!(
                                "{NO_RESULT_INFRA}no runner picked up {} within {} s and no place has room for it ({why})",
                                st.ref_name,
                                waited / 1000
                            )));
                        }
                        if !held_back {
                            held_back = true;
                            tracing::info!(
                                run = %spec.id,
                                "no runner has picked up {} after {} s; not running it here yet, still waiting on GitHub: {why}",
                                st.ref_name,
                                waited / 1000
                            );
                        }
                    }
                    None if !timed_out => {
                        // Favor-local and favor-remote (#833): GitHub has not picked it up and this machine has
                        // room, so it comes back now instead of waiting out the pickup timeout.
                        // The run is cancelled, its ref deleted and its units freed, as for a
                        // timeout.
                        retire(site, &mut st, &rec);
                        return Err(Fail::Environmental(format!(
                            "no runner picked up {} within {} s {SPILLED_HERE}",
                            st.ref_name,
                            waited / 1000
                        )));
                    }
                    None => {
                        retire(site, &mut st, &rec);
                        return Err(Fail::Environmental(format!(
                            "{NO_RUNNER_PICKED_UP}{} within {} s",
                            st.ref_name,
                            if gated {
                                waited / 1000
                            } else {
                                site.pickup_timeout.as_secs()
                            }
                        )));
                    }
                }
            }
        }
        if !poller.due(now / 1000) {
            site.clock.sleep(500);
            continue;
        }
        let waited = now.saturating_sub(st.pushed_ms);
        let mut deadline = site.pickup_timeout.as_millis() as u64;
        if let Some(a) = site.spill_after {
            deadline = deadline.min(a.as_millis() as u64);
        }
        let paced = github_budget::paced(
            run_poll_interval_s(
                site.poll_s,
                st.run_id.is_some(),
                st.picked_ms.is_some(),
                artifact_misses > 0 || !st.dl_by.is_empty(),
                waited,
                deadline,
            ),
            Priority::Collect,
        );
        poller.interval_s = paced.min(RUN_POLL_MAX_BACKOFF_S);
        let step = poll(
            site,
            &mut st,
            &mut poller,
            &mut artifact_misses,
            live,
            &scratch,
            &rec,
            now,
            spec.limit,
        );
        live.created_s = parse_iso(&st.created_at);
        // Each `run` job that has finished gives its runner unit back at once, so the next in
        // line need not wait for the slowest shard (#820). Until the run's jobs exist (the
        // `plan` job still runs) nothing is given.
        for j in &live.jobs {
            if is_run_job(&j.name) && j.status == "completed" && gave.insert(j.name.clone()) {
                grant.give(&per_job);
            }
        }
        if let Err(e) = &step {
            // Name why a poll fell behind, so a stale run explains itself (#3316).
            crate::remote_runs::poll_failed(&rec, &e.detail, now);
        }
        if let (Ok(Step::Wait), Some(f)) = (&step, &site.on_poll) {
            f(
                &spec.id,
                &spec.suite,
                &live.jobs,
                poller.interval_s.saturating_mul(1000),
            );
        }
        match step {
            Ok(Step::Wait) => {
                outage_since = None;
                blind = false;
            }
            Ok(Step::Fail(why)) => {
                retire(site, &mut st, &rec);
                let _ = std::fs::remove_dir_all(&scratch);
                return Err(Fail::Environmental(why));
            }
            Ok(Step::Cut(kept, found)) => {
                let found = if spec.results_file.is_some() {
                    found
                } else {
                    vec![]
                };
                let _ = std::fs::remove_dir_all(&scratch);
                let note = format!(
                    "(the run was cancelled after its limit of {} s on the runner: GitHub stopped the run step at {} min)",
                    spec.limit.as_secs(),
                    step_timeout_min(spec.limit)
                );
                return Ok(record_cut(site, &mut st, &log, &rec, &kept, &found, &note));
            }
            Ok(Step::Parts(got, missing)) => {
                let _ = std::fs::remove_dir_all(&scratch);
                let parts: Vec<Part> = got
                    .iter()
                    .map(|a| Part {
                        shard: a.shard,
                        listed: spec
                            .shard_lists
                            .get(a.shard as usize - 1)
                            .filter(|_| !spec.partial_lists)
                            .map_or(0, |l| l.len() as u32),
                        code: a.code,
                        signal: a.signal,
                        output: String::from_utf8_lossy(&a.output).into_owned(),
                        run_s: a.run_s,
                        build_s: a.build_s,
                    })
                    .collect();
                let (code, signal, output) = crate::shards::merge(&parts);
                // Shards run side by side: the run took as long as the slowest.
                let ran_ms = got.iter().map(|a| (a.build_s + a.run_s) * 1000).max();
                if spec.results_file.is_some() {
                    for a in &got {
                        for (rel, bytes) in &a.results {
                            let p = site.cwd.join(rel);
                            if let Some(parent) = p.parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            let _ = std::fs::write(p, bytes);
                        }
                    }
                }
                if !missing.is_empty() {
                    // Not collected: the caller runs the missing shards again and keeps these.
                    let ran_on = st.where_text();
                    delete_ref(site, &mut st, &rec);
                    let _ = std::fs::remove_file(&rec);
                    return Ok(Outcome::Done(Finished {
                        code,
                        signal,
                        output,
                        timed_out: false,
                        stop: None,
                        ran_ms,
                        phase: None,
                        run_s: None,
                        timeout_min: Some(step_timeout_min(spec.limit)),
                        platform: None,
                        ran_on,
                        parts,
                        missing,
                    }));
                }
                let _ = std::fs::write(&log, &output);
                for p in &parts {
                    let _ = std::fs::write(part_log(&log, p.shard), &p.output);
                }
                st.parts = parts
                    .iter()
                    .map(|p| (p.shard, p.listed, p.code, p.signal, p.run_s, p.build_s))
                    .collect();
                st.code = code;
                st.signal = signal;
                st.ran_ms = ran_ms;
                st.timeout_min = Some(step_timeout_min(spec.limit));
                st.collected = true;
                st.save(&rec);
                delete_ref(site, &mut st, &rec);
                let _ = std::fs::write(
                    dir.join(format!("{}.where", spec.id)),
                    format!("{}\n", st.where_text()),
                );
                return Ok(Outcome::Done(finished_from(&st, &log)));
            }
            Ok(Step::Got(a)) => {
                let _ = std::fs::remove_dir_all(&scratch);
                let _ = std::fs::write(&log, &a.output);
                // The results file(s), where a local run would have left them.
                if spec.results_file.is_some() {
                    for (rel, bytes) in &a.results {
                        let p = site.cwd.join(rel);
                        if let Some(parent) = p.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(p, bytes);
                    }
                }
                st.code = a.code;
                st.signal = a.signal;
                st.ran_ms = Some((a.build_s + a.run_s) * 1000);
                st.phase = a.phase.clone().unwrap_or_default();
                st.run_s = Some(a.run_s);
                st.platform = match (&a.os, &a.arch) {
                    (Some(o), Some(h)) => format!("{o}/{h}"),
                    (Some(o), None) => o.clone(),
                    _ => String::new(),
                };
                st.timeout_min = Some(step_timeout_min(spec.limit));
                st.collected = true;
                st.save(&rec);
                delete_ref(site, &mut st, &rec);
                let _ = std::fs::write(
                    dir.join(format!("{}.where", spec.id)),
                    format!("{}\n", st.where_text()),
                );
                return Ok(Outcome::Done(finished_from(&st, &log)));
            }
            Err(e) => {
                let ev = poller.observe(now / 1000, Observed::Failed(e.clone()));
                blind = true;
                // The quota being used up is not an outage: the run is still there, and the
                // poller waits for the reset.
                if matches!(e.kind, ErrorKind::RateLimited { .. }) {
                    outage_since = None;
                    continue;
                }
                match ev {
                    PollEvent::Stopped { why } => {
                        // A token that is refused or a repository that is gone: nothing here
                        // will change by waiting.
                        retire(site, &mut st, &rec);
                        return Err(Fail::Environmental(format!("GitHub refused: {why}")));
                    }
                    _ => {
                        let since = *outage_since.get_or_insert(now);
                        if now.saturating_sub(since) >= site.pickup_timeout.as_millis() as u64 {
                            retire(site, &mut st, &rec);
                            return Err(Fail::Environmental(format!(
                                "GitHub did not answer for {} s: {e}",
                                site.pickup_timeout.as_secs()
                            )));
                        }
                    }
                }
            }
        }
    }
}

/// The inputs of the dispatch: the runner and the shard list the workflow's `run` job starts
/// with. They are read back from the same JSON as `.mason/run.json`, so they are what the
/// workflow's check compares them to.
pub fn dispatch_inputs(spec: &RunSpec) -> Vec<(String, String)> {
    let v: serde_json::Value = serde_json::from_str(&run_json(spec)).unwrap_or_default();
    let sharded = v["shards"].as_u64().unwrap_or(1) > 1;
    vec![
        ("runs_on".into(), v["runs_on"].to_string()),
        ("matrix".into(), v["matrix"].to_string()),
        ("timeout_min".into(), v["timeout_min"].to_string()),
        ("sharded".into(), sharded.to_string()),
        ("toolchains".into(), v["toolchains"].to_string()),
    ]
}

/// Start the workflow on the pushed ref, once, and record that it was.
fn dispatch(site: &Site, spec: &RunSpec, st: &mut State, rec: &Path) -> Result<(), String> {
    if let Err(e) = site
        .gh
        .dispatch_workflow(&site.workflow, &st.ref_name, &dispatch_inputs(spec))
    {
        // An outage or a lost answer: GitHub may have taken the dispatch all the same.
        if e.kind == ErrorKind::Unavailable {
            st.cancel_pending = true;
            st.save(rec);
        }
        return Err(e.to_string());
    }
    st.dispatched = true;
    st.save(rec);
    Ok(())
}

/// Waits before the second, third and fourth tries of a push (ms).
const PUSH_BACKOFF_MS: [u64; 3] = [10_000, 30_000, 90_000];

/// Whether a push error came from GitHub's side or the network (a rejection, a 5xx, a dropped
/// connection, no name resolution): the next try may well work (#772, #1185).
fn push_transient(e: &str) -> bool {
    crate::net::is_transient(e)
}

fn push_once(site: &Site, st: &State) -> Result<(), String> {
    git::run(
        &site.cwd,
        &[
            "push",
            "--porcelain",
            &site.remote,
            &format!("{}:refs/heads/{}", st.sha, st.ref_name),
        ],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Push the snapshot, trying again (about 10 s, 30 s, 90 s apart) when the rejection is
/// GitHub's and not a refused credential.
fn push(site: &Site, st: &State) -> Result<(), String> {
    let mut tries = 0;
    loop {
        match push_once(site, st) {
            Ok(()) => return Ok(()),
            Err(e) if tries < PUSH_BACKOFF_MS.len() && push_transient(&e) => {
                tracing::warn!(ref_name = %st.ref_name, "push failed, trying again: {e}");
                site.clock.sleep(PUSH_BACKOFF_MS[tries]);
                tries += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

/// The longest a GitHub run's poll waits between looks, after errors or a stretched budget. Below
/// [`crate::remote_runs::POLL_STALE_MS`], so a run polled on schedule is never reported stale. A
/// rate limit's own `retry_after` is still waited out.
pub const RUN_POLL_MAX_BACKOFF_S: u64 = 600;

fn run_poller(poll_s: u64) -> Poller {
    let mut p = Poller::new(poll_s);
    p.max_backoff_s = RUN_POLL_MAX_BACKOFF_S;
    p
}

/// Seconds between looks at a run, before the budget stretches them. Quick (`base_s`) while the
/// run is being found after the dispatch and while a finished run's artifact is awaited, and
/// when a run unpicked for long enough is near the time it would come back here (so a pickup is
/// seen before the timeout, which is wall time, not polls). A run still queued is looked at six
/// times, and a running one three times, as rarely. Pure.
pub fn run_poll_interval_s(
    base_s: u64,
    run_known: bool,
    picked: bool,
    awaiting_artifact: bool,
    waited_ms: u64,
    deadline_ms: u64,
) -> u64 {
    let base = base_s.max(1);
    if !run_known || awaiting_artifact {
        base
    } else if picked {
        base * 3
    } else {
        let slow = base * 6;
        if waited_ms.saturating_add(slow.saturating_mul(2000)) >= deadline_ms {
            base
        } else {
            slow
        }
    }
}

enum Step {
    Wait,
    Got(Artifact),
    /// A sharded run's artifacts, and the shards that sent none.
    Parts(Vec<Artifact>, Vec<u32>),
    Fail(String),
    /// The run ended at the workflow step's limit with no `result.json`: its output so far.
    Cut(Vec<u8>, Files),
}

/// One look at the run: find it, see whether a runner has it, and when it is over take its
/// artifact. A transient failure is returned as the error, for the poller's backoff.
#[allow(clippy::too_many_arguments)]
fn poll(
    site: &Site,
    st: &mut State,
    poller: &mut Poller,
    misses: &mut u32,
    live: &mut Live,
    scratch: &Path,
    rec: &Path,
    now: u64,
    limit: Duration,
) -> Result<Step, mason_adapter_api::service::ApiError> {
    let secs = now / 1000;
    let mut run_changed = true;
    let run = match st.run_id {
        None => {
            let found = site
                .gh
                .runs_for_sha(&st.sha)?
                .into_iter()
                .find(|r| r.branch == st.ref_name);
            let Some(r) = found else {
                poller.observe(secs, Observed::Unchanged);
                return Ok(Step::Wait);
            };
            st.run_id = Some(r.id);
            st.url = r.url.clone();
            st.created_at = r.created_at.clone();
            st.save(rec);
            poller.observe(secs, Observed::Changed { etag: None });
            r
        }
        Some(id) => match site.gh.run_changed(id, poller.etag.as_deref())? {
            Some((r, etag)) => {
                poller.observe(secs, Observed::Changed { etag });
                r
            }
            None => {
                run_changed = false;
                poller.observe(secs, Observed::Unchanged);
                ActionRun {
                    id,
                    // Unchanged since the last look: a run that ended is looked at again only
                    // while its artifact is awaited.
                    status: if *misses > 0 || st.completed {
                        "completed".into()
                    } else if st.picked_ms.is_some() {
                        "in_progress".into()
                    } else {
                        "queued".into()
                    },
                    branch: st.ref_name.clone(),
                    ..Default::default()
                }
            }
        },
    };
    // The jobs, for whether a runner has the job and for what it is doing. A 304 on the run says
    // nothing about its jobs, so they have their own ETag (a 304 does not count against the
    // rate limit); the last answer stands until they change. They are read when the run changed
    // (it goes in progress when a runner takes a job), when never read, and otherwise only when
    // the last reading is old: a minute for a run not yet picked up (its pickup is timed), two
    // minutes for the step shown of one running.
    if run.status != "completed" {
        let stale_ms = if st.picked_ms.is_none() || !st.shards.is_empty() {
            60_000
        } else {
            120_000
        };
        if run_changed || live.stale(now, stale_ms) {
            live.refresh(site, run.id, now)?;
        }
        let jobs = &live.jobs;
        // What the monitor shows of each job (no second read: the last answer stands).
        crate::remote_runs::set_jobs(rec, job_view(jobs));
        if st.picked_ms.is_none() {
            if let Some(j) = jobs.iter().find(|j| {
                is_run_job(&j.name) && matches!(j.status.as_str(), "in_progress" | "completed")
            }) {
                st.picked_ms = Some(now);
                let from_github = match (
                    j.started_at.as_deref().and_then(parse_iso),
                    parse_iso(&st.created_at),
                ) {
                    (Some(a), Some(b)) => Some(a.saturating_sub(b)),
                    _ => None,
                };
                st.pickup_s =
                    Some(from_github.unwrap_or_else(|| now.saturating_sub(st.pushed_ms) / 1000));
                note_pickup(st.pickup_s.unwrap_or(0));
                st.save(rec);
            }
        }
        // The run is still going: the health check does not call its step silent.
        crate::remote_runs::polled(rec, st.picked_ms, now);
        if let Some(f) = &site.on_phase {
            let moved = site
                .node_move
                .as_ref()
                .map_or(0, |m| moves_of(m, &st.tree_key));
            let text = phase_text_moved(jobs, st.shards.len(), now, st.pushed_ms, moved);
            if live.said.as_deref() != Some(text.as_str()) {
                f(&text);
                live.said = Some(text);
            }
        }
    }
    if run.status != "completed" {
        // A shard that never got a runner while the others are done would hold the run until its
        // limit: end the run, and its missing artifact has that shard alone run again (#701; not
        // a `keep_delivered` run, which goes without it).
        if let (false, Some(p)) = (st.shards.is_empty(), st.picked_ms) {
            if now >= p.saturating_add(site.pickup_timeout.as_millis() as u64) {
                let of = |s: &str| {
                    live.jobs
                        .iter()
                        .any(|j| is_run_job(&j.name) && j.status == s)
                };
                if of("queued") && !of("in_progress") {
                    st.cancelled_by = "pickup".into();
                    st.save(rec);
                    cancel(site, st);
                }
            }
        }
        return Ok(Step::Wait);
    }
    if st.picked_ms.is_none() {
        st.picked_ms = Some(now);
    }
    if !st.completed {
        st.completed = true;
        st.completed_ms = Some(now);
        st.save(rec);
    }
    let conclusion = run.conclusion.clone().unwrap_or_default();
    if conclusion == "startup_failure" {
        return Ok(Step::Fail(format!(
            "run {} ended in startup_failure (the workflow did not start)",
            run.url
        )));
    }
    // Kept from one poll to the next, so an artifact that arrived is not fetched again (#3992);
    // by run, so nothing left of an earlier run is taken for this one's.
    let scratch = &scratch.join(run.id.to_string());
    std::fs::create_dir_all(scratch).map_err(|e| {
        mason_adapter_api::service::ApiError::new(ErrorKind::Unavailable, e.to_string())
    })?;
    if !st.shards.is_empty() {
        let (mut got, mut absent) = (vec![], vec![]);
        let mut cut: Vec<(u32, Vec<u8>)> = vec![];
        let mut cut_files: Files = vec![];
        let (mut retry, mut gave_up) = (false, None);
        for k in st.shards.clone() {
            let zip = scratch.join(format!("artifact-{k}.zip"));
            match download(site, st, rec, run.id, &artifact_name(true, k), &zip, now)? {
                Dl::Got(true) => {}
                Dl::Got(false) => {
                    absent.push(k);
                    continue;
                }
                // The other shards are fetched meanwhile.
                Dl::Retry => {
                    retry = true;
                    continue;
                }
                // A shard that cannot be downloaded is a missing one (#3992).
                Dl::Fail(why) => {
                    tracing::warn!(shard = k, "{why}");
                    gave_up = Some(why);
                    absent.push(k);
                    continue;
                }
            }
            let into = scratch.join(format!("files-{k}"));
            let _ = std::fs::remove_dir_all(&into);
            std::fs::create_dir_all(&into).map_err(|e| {
                mason_adapter_api::service::ApiError::new(ErrorKind::Unavailable, e.to_string())
            })?;
            match read_artifact(&zip, &into) {
                Ok(mut a) => {
                    a.shard = k;
                    got.push(a);
                }
                Err(e) if e == NO_RESULT_JSON => {
                    cut_files.extend(cut_results(&into));
                    cut.push((k, cut_output(&into)))
                }
                Err(e) => return Ok(Step::Fail(format!("run {}: shard {k}: {e}", run.url))),
            }
        }
        if retry {
            poller.observe(secs, Observed::Changed { etag: None });
            return Ok(Step::Wait);
        }
        if !cut.is_empty() {
            let jobs = fresh_jobs(site, run.id)?;
            if hit_step_limit(&jobs, st.picked_ms, now, limit) {
                // The shards that ended on their own are part of what the cut-off run did: the
                // rerun leaves out what they and the cut ones finished (decision 2463).
                let mut out = vec![];
                for a in &got {
                    cut_files.extend(a.results.clone());
                    out.extend(crate::cutrerun::shard_heading(a.shard, true).into_bytes());
                    out.extend(a.output.clone());
                }
                for (k, o) in cut {
                    out.extend(crate::cutrerun::shard_heading(k, false).into_bytes());
                    out.extend(o);
                }
                return Ok(Step::Cut(out, cut_files));
            }
            // A runner that was lost or shut down part way (not at the step limit) left output
            // and no result: that shard is a missing one, run again by itself (decision 2463).
            absent.extend(cut.iter().map(|(k, _)| *k));
        }
        if !absent.is_empty() && *misses < 2 {
            *misses += 1;
            poller.observe(secs, Observed::Changed { etag: None });
            return Ok(Step::Wait);
        }
        if got.is_empty() {
            return Ok(Step::Fail(gave_up.unwrap_or_else(|| {
                no_artifact_why(site, live, st, run.id, &run.url, &conclusion, now)
            })));
        }
        return Ok(Step::Parts(got, absent));
    }
    let zip = scratch.join("artifact.zip");
    let got = match download(site, st, rec, run.id, ARTIFACT, &zip, now)? {
        Dl::Got(b) => b,
        Dl::Retry => {
            poller.observe(secs, Observed::Changed { etag: None });
            return Ok(Step::Wait);
        }
        Dl::Fail(why) => return Ok(Step::Fail(why)),
    };
    if !got {
        *misses += 1;
        // Artifacts can lag the run's end by a moment.
        if *misses >= 3 {
            return Ok(Step::Fail(no_artifact_why(
                site,
                live,
                st,
                run.id,
                &run.url,
                &conclusion,
                now,
            )));
        }
        poller.observe(secs, Observed::Changed { etag: None });
        return Ok(Step::Wait);
    }
    let into = scratch.join("files");
    let _ = std::fs::remove_dir_all(&into);
    std::fs::create_dir_all(&into).map_err(|e| {
        mason_adapter_api::service::ApiError::new(ErrorKind::Unavailable, e.to_string())
    })?;
    match read_artifact(&zip, &into) {
        Ok(a) => Ok(Step::Got(a)),
        Err(e) if e == NO_RESULT_JSON => {
            // GitHub stopped the `run` step at its limit: the output uploaded, no result. That is
            // a timeout, not a run without a result.
            let jobs = fresh_jobs(site, run.id)?;
            if hit_step_limit(&jobs, st.picked_ms, now, limit) {
                Ok(Step::Cut(cut_output(&into), cut_results(&into)))
            } else {
                Ok(Step::Fail(format!("run {}: {e}", run.url)))
            }
        }
        Err(e) => Ok(Step::Fail(format!("run {}: {e}", run.url))),
    }
}

/// How many failed artifact downloads, or how long after the first, end the check (#1541).
const DOWNLOAD_FAILS_MAX: u32 = 5;
const DOWNLOAD_FAILS_WINDOW_MS: u64 = 15 * 60 * 1000;

enum Dl {
    /// The download finished (`true`) or the run has no such artifact (`false`).
    Got(bool),
    /// The download failed; look again at the next poll.
    Retry,
    /// It failed too often: the check ends as an environmental failure with this reason.
    Fail(String),
}

/// Download one artifact to `zip`, unless an earlier poll already did. An error from GitHub or the blob store (Azure's 503 `ServerBusy`)
/// is counted and tried again at the next poll, and ends the check after a bounded number of
/// failures or time, counted for this artifact alone. A rate limit is the poller's to wait out.
fn download(
    site: &Site,
    st: &mut State,
    rec: &Path,
    run: u64,
    name: &str,
    zip: &Path,
    now: u64,
) -> Result<Dl, mason_adapter_api::service::ApiError> {
    // Present only when whole: a download goes to another name first.
    if zip.is_file() {
        return Ok(Dl::Got(true));
    }
    match site.gh.download_artifact(run, name, zip) {
        Ok(b) => {
            if st.dl_by.remove(name).is_some() {
                st.save(rec);
            }
            Ok(Dl::Got(b))
        }
        Err(e) if matches!(e.kind, ErrorKind::RateLimited { .. }) => Err(e),
        Err(e) => {
            let (fails, first) = {
                let f = st.dl_by.entry(name.to_string()).or_insert((0, now));
                f.0 = f.0.saturating_add(1);
                *f
            };
            st.save(rec);
            if fails >= DOWNLOAD_FAILS_MAX || now.saturating_sub(first) >= DOWNLOAD_FAILS_WINDOW_MS
            {
                Ok(Dl::Fail(format!(
                    "the artifact {name} of run {run} could not be downloaded ({fails} failures since the run ended): {e}"
                )))
            } else {
                Ok(Dl::Retry)
            }
        }
    }
}

/// The jobs of a run as GitHub has them now (not the last answer of the jobs' ETag).
fn fresh_jobs(
    site: &Site,
    id: u64,
) -> Result<Vec<mason_adapters::github::ActionJob>, mason_adapter_api::service::ApiError> {
    Ok(site
        .gh
        .remote_run_jobs_changed(id, None)?
        .map(|(jobs, _)| jobs)
        .unwrap_or_default())
}

/// The jobs of a run as the monitor lists them.
pub fn job_view(jobs: &[mason_adapters::github::ActionJob]) -> Vec<crate::remote_runs::Job> {
    jobs.iter()
        .map(|j| {
            let at = (j.status == "in_progress")
                .then(|| {
                    j.steps
                        .iter()
                        .position(|s| s.status == "in_progress")
                        .or_else(|| j.steps.iter().position(|s| s.status == "queued"))
                })
                .flatten();
            crate::remote_runs::Job {
                name: j.name.clone(),
                state: match j.status.as_str() {
                    "completed" => "done",
                    "in_progress" => "running",
                    _ => "queued",
                }
                .into(),
                conclusion: j.conclusion.clone().unwrap_or_default(),
                step: at.map(|i| j.steps[i].name.clone()).unwrap_or_default(),
                step_index: at.map_or(0, |i| i as u32 + 1),
                steps_total: j.steps.len() as u32,
                url: crate::batch_ci::safe_url(&j.html_url),
            }
        })
        .collect()
}

/// What a run still going has looked like at the last look at its jobs.
#[derive(Default)]
struct Live {
    etag: Option<String>,
    jobs: Vec<mason_adapters::github::ActionJob>,
    /// The phase text last handed to `Site::on_phase`.
    said: Option<String>,
    /// When the jobs were last asked for.
    read_ms: Option<u64>,
    /// When GitHub made the run, in seconds.
    created_s: Option<u64>,
}

impl Live {
    /// Never read, or read at least `after_ms` ago.
    fn stale(&self, now: u64, after_ms: u64) -> bool {
        self.read_ms
            .is_none_or(|t| now.saturating_sub(t) >= after_ms)
    }

    fn refresh(
        &mut self,
        site: &Site,
        id: u64,
        now: u64,
    ) -> Result<(), mason_adapter_api::service::ApiError> {
        self.read_ms = Some(now);
        if let Some((jobs, etag)) = site.gh.remote_run_jobs_changed(id, self.etag.as_deref())? {
            self.jobs = jobs;
            self.etag = etag;
        }
        Ok(())
    }
}

/// What a run on GitHub is doing, in words, from its jobs: "on GitHub: waiting for a runner,
/// 2 min", "on GitHub: running, 4 min" (how long the runner has been in that step) or, for a run
/// split in `shards` jobs, "on GitHub: 3 of 8 shards done". Never a percentage: nothing here is
/// counted.
pub fn phase_text(
    jobs: &[mason_adapters::github::ActionJob],
    shards: usize,
    now_ms: u64,
    pushed_ms: u64,
) -> String {
    phase_text_moved(jobs, shards, now_ms, pushed_ms, 0)
}

/// [`phase_text`], with ", moved N times" once the step has been moved to a node `moved` times.
pub fn phase_text_moved(
    jobs: &[mason_adapters::github::ActionJob],
    shards: usize,
    now_ms: u64,
    pushed_ms: u64,
    moved: u32,
) -> String {
    let text = phase_text_base(jobs, shards, now_ms, pushed_ms);
    match moved {
        0 => text,
        1 => format!("{text} (moved 1 time)"),
        n => format!("{text} (moved {n} times)"),
    }
}

fn phase_text_base(
    jobs: &[mason_adapters::github::ActionJob],
    shards: usize,
    now_ms: u64,
    pushed_ms: u64,
) -> String {
    let mins = |from_s: u64| format!("{} min", (now_ms / 1000).saturating_sub(from_s) / 60);
    let runs: Vec<_> = jobs.iter().filter(|j| is_run_job(&j.name)).collect();
    let started = runs.iter().any(|j| j.status != "queued");
    if !started {
        return format!(
            "on GitHub: waiting for a runner, {}",
            mins(pushed_ms / 1000)
        );
    }
    if shards > 0 {
        let done = runs.iter().filter(|j| j.status == "completed").count();
        return format!("on GitHub: {done} of {shards} shards done");
    }
    let Some(j) = runs.first() else {
        return "on GitHub: starting".into();
    };
    match j.steps.iter().rev().find(|s| s.status == "in_progress") {
        Some(s) => {
            let what = match s.name.as_str() {
                "run" => "running",
                "Set up job" => "setting up",
                other => other,
            };
            match s.started_at.as_deref().and_then(parse_iso) {
                Some(t) => format!("on GitHub: {what}, {}", mins(t)),
                None => format!("on GitHub: {what}"),
            }
        }
        None if j.status == "completed" => "on GitHub: collecting the result".into(),
        None => "on GitHub: starting".into(),
    }
}

/// Why a run that ended left no result artifact, from the conclusions of its jobs' steps: a run
/// cancelled inside its `run` step is not a runner that failed in setup. `st.cancelled_by` says
/// who cancelled when MASON did.
fn no_artifact_why(
    site: &Site,
    live: &mut Live,
    st: &State,
    run_id: u64,
    url: &str,
    conclusion: &str,
    now: u64,
) -> String {
    // The jobs were last read while the run was going: read them as they ended.
    let _ = live.refresh(site, run_id, now);
    no_artifact_message(&live.jobs, &st.cancelled_by, url, conclusion)
}

fn no_artifact_message(
    jobs: &[mason_adapters::github::ActionJob],
    cancelled_by: &str,
    url: &str,
    conclusion: &str,
) -> String {
    let in_run_step = |want: &dyn Fn(&str) -> bool| {
        jobs.iter().filter(|j| is_run_job(&j.name)).any(|j| {
            j.steps.iter().any(|s| {
                s.name == "run"
                    && s.started_at.is_some()
                    && s.conclusion.as_deref().is_some_and(want)
            })
        })
    };
    if in_run_step(&|c| c == "cancelled") {
        let by = if cancelled_by.is_empty() {
            "not by MASON: it recorded no cancel of this run".to_string()
        } else {
            format!("by {cancelled_by}")
        };
        format!(
            "run {url} ended ({conclusion}) without a result artifact (cancelled during the `run` step, {by}; the runner is not at fault)"
        )
    } else if in_run_step(&|c| c == "failure") {
        format!(
            "run {url} ended ({conclusion}) without a result artifact (the `run` step failed before it left one)"
        )
    } else if let Some(step) = jobs
        .iter()
        .flat_map(|j| &j.steps)
        .find(|s| s.conclusion.as_deref() == Some("failure"))
    {
        format!(
            "run {url} ended ({conclusion}) without a result artifact (the job failed in setup, at the step `{}`, before the `run` step, so the runner is at fault, not the tests)",
            step.name
        )
    } else if jobs.iter().any(|j| is_run_job(&j.name))
        && !jobs
            .iter()
            .filter(|j| is_run_job(&j.name))
            .any(step_started)
    {
        format!(
            "run {url} ended ({conclusion}) without a result artifact (the job {}: no step of it started)",
            mason_adapters::ci_infra::NEVER_GOT_A_RUNNER
        )
    } else {
        format!(
            "run {url} ended ({conclusion}) without a result artifact (the job failed in setup, before the `run` step, so the runner is at fault, not the tests)"
        )
    }
}

/// Did any step of this job start? A job that never got a runner has none.
fn step_started(j: &mason_adapters::github::ActionJob) -> bool {
    j.steps
        .iter()
        .any(|s| s.started_at.is_some() && s.conclusion.as_deref() != Some("skipped"))
}

thread_local! {
    /// Runner-queue time this thread's runs have spent, until [`take_queued_ms`] (#3847).
    static QUEUED_MS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn note_queued_ms(ms: u64) {
    QUEUED_MS.with(|q| q.set(q.get().saturating_add(ms)));
}

/// The time the runs made on this thread since the last call spent in the runner queue: waiting
/// on GitHub for a runner, or for runner units. It is not the environment being down.
pub(crate) fn take_queued_ms() -> u64 {
    QUEUED_MS.with(|q| q.replace(0))
}

/// How much of the `total_ms` a run was watched it spent waiting for a runner: all of it when no
/// `build` or `run` job got one, else from the run's creation to its first step. A run whose jobs
/// were never read counts none: nothing says it was queued.
fn runner_queue_ms(
    jobs: &[mason_adapters::github::ActionJob],
    created_s: Option<u64>,
    total_ms: u64,
) -> u64 {
    if jobs.is_empty() {
        return 0;
    }
    let work = || {
        jobs.iter()
            .filter(|j| is_run_job(&j.name) || is_build_job(&j.name))
    };
    if !work().any(|j| j.status == "in_progress" || step_started(j)) {
        return total_ms;
    }
    let first_step = work()
        .flat_map(|j| &j.steps)
        .filter(|s| s.conclusion.as_deref() != Some("skipped"))
        .filter_map(|s| s.started_at.as_deref().and_then(parse_iso))
        .min();
    match (first_step, created_s) {
        (Some(a), Some(c)) => (a.saturating_sub(c) * 1000).min(total_ms),
        _ => 0,
    }
}

/// Is this job one that runs the command: `run`, or `run (3)` of a sharded run?
pub(crate) fn is_run_job(name: &str) -> bool {
    name == RUN_JOB || name.strip_prefix("run (").is_some_and(|r| r.ends_with(')'))
}

/// A cut-off run's answer with the shards kept from earlier waves and attempts put in front of
/// its output as shards that ended on their own, so what they finished is not lost with the cut
/// wave (decision 2463).
fn with_kept(kept: &[Part], mut f: Finished) -> Finished {
    if kept.is_empty() {
        return f;
    }
    let mut out = String::new();
    for p in kept {
        out.push_str(&crate::cutrerun::shard_heading(p.shard, true));
        out.push_str(&p.output);
        if !p.output.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push_str(&f.output);
    f.output = out;
    f
}

/// [`execute`] for a run split into shards (#701). The shards that got a result are kept; a
/// shard that got none is made again by itself, up to twice, and the merged result is returned.
/// A [`RunSpec::keep_delivered`] run returns what was delivered and makes no shard again: why a
/// shard sent nothing (no runner, or a runner lost part way) is not told apart here. A run that
/// is not sharded is just [`execute`].
pub fn execute_sharded(
    site: &Site,
    spec: &RunSpec,
    dir: &Path,
    stop: &dyn Fn() -> Option<StopWhy>,
    grant: &Grant,
) -> Result<Outcome, Fail> {
    // Granted too few runners to finish the suite inside its limit: nothing is pushed, and the
    // lease is not asked for again (the caller drops it whole).
    if let Some(why) = spec.too_few_runners() {
        return Err(Fail::Environmental(why));
    }
    // A lease emptied by an earlier run of the same suite or check asks again before this one
    // is pushed (#820).
    if !grant.regain(units_for(&spec.runs_on, spec.concurrent()), stop) {
        return Ok(Outcome::Stopped(stop().unwrap_or(StopWhy::Gone)));
    }
    // The lease may hold fewer units than the run was split for: the spec was cut for the grant
    // the run had when it was built, and the regain above does not ask again for a flexible
    // lease granted less (#1972). A short grant is not pushed; it waits on GitHub for the fewest
    // runners that can finish, or the run is refused here, as a spec built short is.
    let resized;
    let spec = match short_grant_why(spec, grant) {
        Some(why) => match wait_for_grant(
            site,
            spec,
            min_shards(wanted_shards(spec)),
            &why,
            stop,
            grant,
        ) {
            Waited::Ready(s, _) => {
                resized = *s;
                &resized
            }
            Waited::Stopped(w) => return Ok(Outcome::Stopped(w)),
            Waited::Over(w) => return Err(Fail::Environmental(w)),
            Waited::NotNeeded => return Err(Fail::Environmental(why)),
        },
        None => spec,
    };
    if !spec.sharded() {
        return execute(site, spec, dir, stop, grant);
    }
    let mut kept: Vec<Part> = vec![];
    let mut attempt_spec = spec.clone();
    let mut first = 0;
    // A bounded split starts `width` shards at a time: each wave is its own run of the shards it
    // names, asking for its units when the one before has finished and given them back. The
    // shards of a wave that got no result are made again below, as in an unbounded split.
    let waves = crate::shard_width::waves(spec.shards, spec.width);
    if waves.len() > 1 && spec.only.is_empty() {
        let mut last: Option<Finished> = None;
        let mut missing: Vec<u32> = vec![];
        for (i, wave) in waves.iter().enumerate() {
            let mut ws = spec.clone();
            ws.only = wave.clone();
            if i > 0 {
                ws.id = format!("{}-w{}", spec.id, i + 1);
                if !grant.ask_again(units_for(&spec.runs_on, wave.len() as u32), stop) {
                    return Ok(Outcome::Stopped(stop().unwrap_or(StopWhy::Gone)));
                }
            }
            let f = match execute(site, &ws, dir, stop, grant) {
                Ok(Outcome::Done(f)) => f,
                Ok(stopped) => return Ok(stopped),
                // A later wave that lost every shard leaves what the earlier ones delivered.
                Err(Fail::Environmental(e)) if spec.keep_delivered && !kept.is_empty() => {
                    tracing::warn!(run = %ws.id, "a wave delivered nothing: {e}");
                    missing.extend(wave.iter().copied());
                    continue;
                }
                Err(e) => return Err(e),
            };
            if f.timed_out {
                return Ok(Outcome::Done(with_kept(&kept, f)));
            }
            kept.retain(|k| !f.parts.iter().any(|p| p.shard == k.shard));
            kept.extend(f.parts.iter().cloned());
            missing.extend(f.missing.iter().copied());
            last = Some(f);
        }
        let f = last.expect("a bounded split has waves");
        kept.sort_by_key(|p| p.shard);
        if missing.is_empty() || spec.keep_delivered {
            return Ok(delivered(spec, f, kept, &missing));
        }
        tracing::warn!(run = %spec.id, ?missing, "shards without a result: running only those again");
        attempt_spec.only = missing;
        first = 1;
    }
    for attempt in first..=SHARD_RERUNS {
        if attempt > 0 {
            attempt_spec.id = format!("{}-s{attempt}", spec.id);
            // The shards run again ask for their units again, at the run's own rank and from
            // when it began to wait, before anything is pushed (#820).
            if !grant.ask_again(
                units_for(&spec.runs_on, attempt_spec.only.len() as u32),
                stop,
            ) {
                return Ok(Outcome::Stopped(stop().unwrap_or(StopWhy::Gone)));
            }
        }
        let f = match execute(site, &attempt_spec, dir, stop, grant)? {
            Outcome::Done(f) => f,
            stopped => return Ok(stopped),
        };
        let missing = f.missing.clone();
        if attempt == 0 && missing.is_empty() {
            // The common case: the record of a run that was collected is the whole answer.
            return Ok(Outcome::Done(f));
        }
        if f.timed_out {
            return Ok(Outcome::Done(with_kept(&kept, f)));
        }
        kept.retain(|k| !f.parts.iter().any(|p| p.shard == k.shard));
        kept.extend(f.parts.iter().cloned());
        // `execute` fails a run that delivered no shard at all, so `kept` is not empty here.
        if missing.is_empty() || spec.keep_delivered {
            return Ok(delivered(spec, f, kept, &missing));
        }
        tracing::warn!(run = %spec.id, ?missing, "shards without a result: running only those again");
        attempt_spec.only = missing;
    }
    Err(Fail::Environmental(format!(
        "shards {:?} of {} got no result after {SHARD_RERUNS} reruns",
        attempt_spec.only, spec.id
    )))
}

/// The answer of a sharded run made of `kept`, the shards that delivered. `lost` is empty except
/// for a [`RunSpec::keep_delivered`] run.
fn delivered(spec: &RunSpec, f: Finished, mut kept: Vec<Part>, lost: &[u32]) -> Outcome {
    if !lost.is_empty() {
        tracing::warn!(run = %spec.id, ?lost, "shards without a result: left out, not run again");
    }
    kept.sort_by_key(|p| p.shard);
    let (code, signal, output) = crate::shards::merge(&kept);
    Outcome::Done(Finished {
        code,
        signal,
        output,
        parts: kept,
        missing: vec![],
        ..f
    })
}

/// The shards the suite asked for: what it was split for, or its shards when it was not sized
/// by a grant.
fn wanted_shards(spec: &RunSpec) -> u32 {
    spec.shards_wanted.max(spec.shards)
}

/// Why a sharded run must not be pushed with the lease it holds: the lease is flexible and was
/// granted fewer units than the fewest that can finish ([`min_shards`] of what the suite
/// wanted). `None`: it may go.
pub fn short_grant_why(spec: &RunSpec, grant: &Grant) -> Option<String> {
    let wanted = wanted_shards(spec);
    let granted = grant.granted_runners()?;
    (wanted > 1 && granted < min_shards(wanted)).then(|| {
        format!(
            "granted {granted} of {wanted} runner units; the suite needs at least {} to finish inside its limit",
            min_shards(wanted)
        )
    })
}

/// How many times the shards that got no result are made again.
const SHARD_RERUNS: u32 = 2;

// ---- runner pools (#700) ----------------------------------------------------------------------

/// Is this a macOS runner? (`macos-14`, `macos-latest`, a `macos-*-xlarge`, and the macOS images
/// named after their Xcode: `xcode-27`, `xcode-27-xlarge`.) GitHub counts macOS jobs separately:
/// at most 5 at once on the free plan.
pub fn is_macos(runs_on: &str) -> bool {
    let label = runs_on.trim().trim_matches(['[', ']', '"']);
    label.starts_with("macos") || label.starts_with("xcode-")
}

/// What a remote run holds while it is out: one `gha` unit per job, and with a macOS runner one
/// `gha-macos` unit as well (which is how GitHub counts). A run sharded `shards` ways (#701)
/// has that many jobs. It holds nothing of this machine.
pub fn units_for(runs_on: &str, shards: u32) -> std::collections::BTreeMap<String, u32> {
    let n = shards.max(1);
    let mut u = std::collections::BTreeMap::from([(mason_scheduler::GHA.to_string(), n)]);
    if is_macos(runs_on) {
        u.insert(mason_scheduler::GHA_MACOS.to_string(), n);
    }
    u
}

/// The command a suite's whole run is split with across runners (#701), when `cmd` is that
/// whole run: a narrowed run, a run without the known-red tests and the like are not the whole
/// suite and run on one runner. [`suites`](crate::suites) splits by this rule and
/// [`run_place`] counts units by it, so what a run holds is how many jobs it starts.
pub fn shard_command<'a>(s: &'a mason_testing::Suite, cmd: &str) -> Option<&'a str> {
    if s.shards > 1 && !s.narrowed && cmd == s.command {
        return s.shard_command.as_deref();
    }
    // A narrowed run split the same way (#880): its `dev_shard_command` was filled in with the
    // same pick as `command`; one still holding a `{...}` was not, and runs whole.
    let sc = s.dev_shard_command.as_deref()?;
    (s.shards > 1 && s.narrowed && cmd == s.command && !unfilled(sc)).then_some(sc)
}

/// Does `cmd` still hold a `{...}` placeholder of the suite definition (`{packages}`,
/// `{tests_for_change}`, `{project_test}`) that nothing filled in? A shell `${VAR...}`
/// expansion is not one: the gate scripts' `${MASON_GATES:-.}` made every narrowed shard command
/// read as unfilled from 2026-12-12, so no narrowed run was split on GitHub (decision 2423).
pub fn unfilled(cmd: &str) -> bool {
    let b = cmd.as_bytes();
    b.iter()
        .enumerate()
        .any(|(i, c)| *c == b'{' && (i == 0 || b[i - 1] != b'$'))
}

/// How many jobs `cmd` of `suite` starts on GitHub: its shards, else one.
pub fn jobs_of(suite: Option<&mason_testing::Suite>, cmd: &str) -> u32 {
    suite
        .filter(|s| shard_command(s, cmd).is_some())
        .map_or(1, |s| s.shards)
}

/// The units a run placed on node `nid` holds: one of that node's resource and nothing of this
/// machine. A nodes-only run in `remote` mode carries a [`crate::place::wait_nid`] id; it holds
/// the unit of the node chosen now, and nothing while none has room yet (it waits in the node
/// executor, not for a slot here).
pub fn node_units_of(nid: &str) -> std::collections::BTreeMap<String, u32> {
    let real = crate::place::wait_for(nid).unwrap_or(nid);
    if real.is_empty() || real == crate::place::AWAITS_APPROVAL {
        Default::default()
    } else {
        std::collections::BTreeMap::from([(crate::nodes::resource(real), 1)])
    }
}

/// [`node_units_of`] for a run placed by `d`: a nodes-only run that found no node with room when
/// it was placed (`wait:` with no node) holds the unit of the node
/// [`crate::nodewait::pick`] names, so it waits for it in the broker's ranked line like any
/// other request (#1260). With no node that could ever take it, it holds nothing and waits in
/// the node executor, which says why.
pub fn node_units_waiting(
    d: &Daemon,
    project: &str,
    suite: &str,
    cmd: &str,
    nid: &str,
) -> std::collections::BTreeMap<String, u32> {
    if crate::place::wait_for(nid) == Some("") {
        return match crate::nodewait::pick_for(d, project, suite, cmd) {
            Some(n) => std::collections::BTreeMap::from([(crate::nodes::resource(&n), 1)]),
            None => Default::default(),
        };
    }
    node_units_of(nid)
}

/// Where a run goes and what it holds there (#818).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunPlace {
    /// On this machine: it takes the slots of `uses`, as ever.
    Local,
    /// On GitHub: it takes no slot of this machine, and one `gha` unit per job it starts (and as
    /// many `gha-macos` when the runner is macOS).
    GitHub {
        runs_on: String,
        units: std::collections::BTreeMap<String, u32>,
    },
    /// On a node: it takes no slot of this machine either, and one unit of that node's resource
    /// ([`crate::nodes::resource`]). It waits for nothing of this Mac, so neither the slot
    /// limits nor the CPU and heat holds apply to it. When the node cannot take it, it runs
    /// here and asks for this machine's slots then (the fallback lease).
    Node {
        nid: String,
        name: String,
        units: std::collections::BTreeMap<String, u32>,
    },
}

/// The one function that says, for a run, where it goes and what it holds. Placement is the
/// run's own (`place_of` with the suite and the task); only a run with no suite follows the
/// global switch. `cmd` decides the sharding, by the rule `run_remote` uses.
pub fn run_place(
    d: &Daemon,
    project: &str,
    task: Option<mason_core::TaskId>,
    suite: Option<&mason_testing::Suite>,
    cmd: &str,
    kind: Kind,
) -> RunPlace {
    let exec = match suite {
        Some(s) => executor_for(d, project, kind, Some((task, s))),
        None => executor_global(d, project),
    };
    match exec {
        Executor::GitHub { runs_on } => {
            let units = units_for(&runs_on, jobs_of(suite, cmd));
            RunPlace::GitHub { runs_on, units }
        }
        Executor::Local => RunPlace::Local,
        // A run placed on a node holds one unit of that node and nothing of this machine. It
        // was placed as a run here until now, so a check or step bound for a node queued for
        // this Mac's `test-suite` slot (and its heat hold) before it ever went out.
        Executor::Node { nid, name } => {
            let units = node_units_waiting(d, project, suite.map_or("", |s| &s.name), cmd, &nid);
            RunPlace::Node { nid, name, units }
        }
    }
}

/// `needs` of a run of `suite` placed by [`run_place`]: on GitHub the machine's `compile`,
/// `test-suite` and `test-small` (and the whole machine) become the run's runner units; here
/// nothing changes (`None`), whatever the global switch says (#766's lesson: decide per suite).
///
/// `flexible`: a sharded run asks for 1 to N runner units and is granted what is free (at least
/// 1), then splits into that many shards ([`shards_granted`]) instead of waiting for all N.
pub fn suite_pool_needs(
    d: &Daemon,
    project: &str,
    task: Option<mason_core::TaskId>,
    needs: &mason_scheduler::Needs,
    suite: &mason_testing::Suite,
    flexible: bool,
) -> Option<mason_scheduler::Needs> {
    match run_place(d, project, task, Some(suite), &suite.command, Kind::Suite) {
        RunPlace::GitHub { units, .. } => {
            let n = with_units(needs, units);
            Some(if flexible {
                flexible_runners(d, project, task, n)
            } else {
                n
            })
        }
        RunPlace::Node { units, .. } => Some(with_units(needs, units)),
        RunPlace::Local => None,
    }
}

/// How many shards a run of `shards` makes when the broker granted it `granted` runner units
/// (`None`: not a flexible grant, so all of them). Never more than asked, never fewer than one.
pub fn shards_granted(shards: u32, granted: Option<u32>) -> u32 {
    granted.map_or(shards, |g| g.clamp(1, shards.max(1)))
}

/// The fewest runners a suite of `shards` shards can finish on inside its limit. The suite's
/// shard count was sized for its limit, so half as many runners is taken to be the most it can
/// be squeezed to: a workspace sized for 8 runners does not finish in an hour on one (the
/// 47 runs in 36 h that hit the step limit).
pub fn min_shards(shards: u32) -> u32 {
    shards.div_ceil(2).max(1)
}

/// `rs` split for a run of `shards` shards that was granted `granted` runner units: that many
/// ways (`lists` makes the tests of each), with `shard_command` on each runner; one unit runs
/// `rs`'s own command whole on one runner. Suite runs and agents' checks both split by this.
pub fn split_for_grant(
    mut rs: RunSpec,
    shards: u32,
    shard_command: &str,
    granted: Option<u32>,
    partial_lists: bool,
    lists: impl FnOnce(u32) -> Vec<Vec<String>>,
) -> RunSpec {
    let n = shards_granted(shards, granted);
    rs.shards_wanted = shards;
    if n > 1 {
        rs.shards = n;
        rs.shard_command = Some(shard_command.to_string());
        rs.shard_lists = lists(n);
        rs.partial_lists = partial_lists;
    }
    rs
}

/// Does a resource of a run's needs survive its being placed off this machine? Only the
/// agents' sessions (`llm:`), device pools and what the run's own `units` name (a node's, the
/// runner pool's) do: every other slot (`compile`, `test-suite`, `test-small`, `gradle`, any
/// resource the project declares) guards work on this Mac, and a run waiting on a node or
/// GitHub does none (#2556).
fn survives_placement(name: &str) -> bool {
    name.starts_with("llm:")
        || name.starts_with("device:")
        || name.starts_with("node:")
        || mason_scheduler::is_gha_pool(name)
}

/// `needs` without the machine's slots, plus `units`.
pub fn with_units(
    needs: &mason_scheduler::Needs,
    units: std::collections::BTreeMap<String, u32>,
) -> mason_scheduler::Needs {
    let mut out = mason_scheduler::Needs {
        exclusive: false,
        amounts: needs
            .amounts
            .iter()
            .filter(|(k, _)| survives_placement(k))
            .map(|(k, v)| (k.clone(), *v))
            .collect(),
        ..Default::default()
    };
    for (k, v) in units {
        let have = out.amounts.entry(k).or_insert(0);
        *have = (*have).max(v);
    }
    out
}

/// Proof that the caller holds the runner units of the run it is about to push, and the hold
/// itself. Only a broker lease makes one ([`Grant::of`]), so `execute` cannot be reached
/// without asking the broker first (#818). A run that attaches to a run already out, or that
/// goes to a local slot, holds nothing new ([`Grant::attached`]); a caller whose lease is not
/// passed down to the push yet says so by name ([`Grant::unplumbed`]) so each is findable.
/// Clones share one hold, which is released when the last is dropped or by [`Grant::give_back`].
#[derive(Clone, Default)]
pub struct Grant {
    inner: Arc<std::sync::Mutex<GrantInner>>,
}

#[derive(Default)]
struct GrantInner {
    /// The lease this grant keeps, if it owns one.
    owned: Option<crate::sched::Lease>,
    /// Who can give units back and ask again: the owned lease, or the enclosing step's.
    giver: Option<crate::sched::Giver>,
    /// The runner units still held.
    held: std::collections::BTreeMap<String, u32>,
    /// Where the run's hold is recorded, rewritten as units go back.
    hold: Option<(PathBuf, String)>,
    /// The runner units were given back while the lease behind `giver` goes on holding other
    /// things (a landing batch's local slots): the next run asks for them again.
    given_up: bool,
    /// Units were given back as jobs finished: the grant held some for this run once.
    shrunk: bool,
    /// A node unit taken for a later move to a node, after the lease gave its own back (#3887).
    node_unit: Option<crate::sched::Lease>,
    /// Which constructor (or caller, for [`Grant::unplumbed`]) made the grant, for the log.
    origin: &'static str,
}

impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Grant({:?})", self.units())
    }
}

impl Grant {
    fn lock(&self) -> std::sync::MutexGuard<'_, GrantInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// The grant of a lease the broker made; it keeps the lease until it is dropped.
    pub fn of(lease: crate::sched::Lease) -> Self {
        Grant {
            inner: Arc::new(std::sync::Mutex::new(GrantInner {
                held: lease.units(),
                giver: Some(lease.giver()),
                owned: Some(lease),
                hold: None,
                given_up: false,
                shrunk: false,
                node_unit: None,
                origin: "lease",
            })),
        }
    }
    /// A run that is already out (its record exists) or is collected, or one that takes local
    /// slots: nothing new is pushed.
    pub fn attached() -> Self {
        Grant::unplumbed("attached")
    }
    /// A caller whose lease is not passed down to the push yet: its units are held by an
    /// enclosing hold that this function cannot see. Each use is a remaining gap of #818.
    pub fn unplumbed(why: &'static str) -> Self {
        Grant {
            inner: Arc::new(std::sync::Mutex::new(GrantInner {
                origin: why,
                ..Default::default()
            })),
        }
    }
    /// Which constructor or caller made this grant (for the log of a refused push).
    pub fn origin(&self) -> &'static str {
        let o = self.lock().origin;
        if o.is_empty() {
            "default"
        } else {
            o
        }
    }
    /// The units of a lease someone else keeps (the test step's): this grant can give them
    /// back and ask for them again, but does not own the lease (#820).
    pub fn borrowed(
        giver: Option<crate::sched::Giver>,
        units: std::collections::BTreeMap<String, u32>,
    ) -> Self {
        Grant {
            inner: Arc::new(std::sync::Mutex::new(GrantInner {
                giver,
                held: units,
                ..Default::default()
            })),
        }
    }
    /// Like [`Grant::borrowed`], for a lease whose runner units were already given back: the run
    /// asks for them before it pushes anything (a landing batch's, which goes on holding its
    /// local slots between GitHub runs).
    pub fn borrowed_given_up(giver: Option<crate::sched::Giver>) -> Self {
        Grant {
            inner: Arc::new(std::sync::Mutex::new(GrantInner {
                giver,
                given_up: true,
                ..Default::default()
            })),
        }
    }
    /// Give back every runner unit the grant holds: the run is not on GitHub (it went to a node,
    /// or comes back here), so the units must not stay held while it runs. Returns whether it
    /// held any. A later run through the same grant asks again ([`Grant::regain`]).
    pub fn give_runners(&self) -> bool {
        let runners: std::collections::BTreeMap<String, u32> = self
            .units()
            .into_iter()
            .filter(|(k, _)| mason_scheduler::is_gha_pool(k))
            .collect();
        self.give(&runners);
        if runners.is_empty() {
            return false;
        }
        // The lease may still hold something else (a local slot), so it does not read as given
        // back: say so, or the next run through GitHub would push holding no runner unit.
        self.lock().given_up = true;
        true
    }
    /// Say where the run's hold is recorded, so units given back are written there.
    pub fn note_hold(&self, dir: &Path, id: &str) {
        self.lock().hold = Some((dir.to_path_buf(), id.to_string()));
        let mut live = live_grants().lock().unwrap_or_else(|e| e.into_inner());
        live.retain(|_, w| w.strong_count() > 0);
        live.insert(id.to_string(), Arc::downgrade(&self.inner));
    }
    /// Does the grant hold at least `units`?
    pub fn holds_for(&self, units: &std::collections::BTreeMap<String, u32>) -> bool {
        let g = self.lock();
        units
            .iter()
            .all(|(k, n)| g.held.get(k).copied().unwrap_or(0) >= *n)
    }
    /// Does the grant count for the run it was noted on: it holds units, or held some and gave
    /// them back as jobs finished?
    fn counts_as_holder(&self) -> bool {
        let g = self.lock();
        g.shrunk || g.held.values().any(|n| *n > 0)
    }
    /// Who can give back and ask again for this grant's units; after [`Grant::ask_again`] it is
    /// the new lease's.
    pub fn giver(&self) -> Option<crate::sched::Giver> {
        self.lock().giver.clone()
    }
    /// The node whose unit the grant holds in its own right, if any: the run goes there. A unit
    /// given back ([`Grant::give_node`], or the stale-hold release) no longer counts.
    pub fn node(&self) -> Option<String> {
        let g = self.lock();
        let held = |l: &crate::sched::Lease| {
            l.node()
                .filter(|n| l.giver().holds_node_unit(&crate::nodes::resource(n)))
        };
        g.node_unit
            .as_ref()
            .and_then(held)
            .or_else(|| g.owned.as_ref().and_then(held))
    }
    /// Does the grant, or the lease behind it, hold a unit of node resource `res`?
    pub fn holds_node_unit(&self, res: &str) -> bool {
        let g = self.lock();
        g.node_unit
            .as_ref()
            .is_some_and(|l| l.giver().holds_node_unit(res))
            || g.giver.as_ref().is_some_and(|gv| gv.holds_node_unit(res))
    }
    /// Keep a node unit taken for this run until the grant is dropped or gives it back.
    pub fn add_node_unit(&self, lease: crate::sched::Lease) {
        self.lock().node_unit = Some(lease);
    }
    /// Give back the node unit the grant holds: the run has no job there and is not waiting on
    /// the node (#3887). The lease keeps its place in line for what it asks next. Returns
    /// whether it held one.
    pub fn give_node(&self) -> bool {
        let mut g = self.lock();
        let taken = g.node_unit.take().is_some();
        let lent = g
            .giver
            .as_ref()
            .is_some_and(|gv| !gv.give_back_node_units().is_empty());
        taken || lent
    }
    /// Wait in line, at the grant's rank, for the node units `units` (#3887): for a split check
    /// that gave its own back while only GitHub shards were out. `false`: told to stop first, or
    /// the grant has no lease to ask with.
    pub fn take_node(
        &self,
        units: std::collections::BTreeMap<String, u32>,
        stop: &dyn Fn() -> bool,
    ) -> bool {
        let Some(giver) = self.giver() else {
            return false;
        };
        match giver.ask_again(units, &|| !stop(), &mut |_| {}) {
            Ok(lease) => {
                self.add_node_unit(lease);
                true
            }
            Err(_) => false,
        }
    }
    /// The runner units this grant holds.
    pub fn units(&self) -> std::collections::BTreeMap<String, u32> {
        self.lock().held.clone()
    }
    /// A job of the run has finished: give back its units and grant the next in line at once.
    /// What is held is written to the run's hold, so a restart counts only jobs still out.
    pub fn give(&self, give: &std::collections::BTreeMap<String, u32>) {
        let mut g = self.lock();
        let Some(giver) = g.giver.clone() else {
            return;
        };
        let give: std::collections::BTreeMap<String, u32> = give
            .iter()
            .filter_map(|(k, n)| Some((k.clone(), (*n).min(*g.held.get(k)?))))
            .filter(|(_, n)| *n > 0)
            .collect();
        if give.is_empty() {
            return;
        }
        giver.shrink(&give);
        g.shrunk = true;
        for (k, n) in &give {
            if let Some(h) = g.held.get_mut(k) {
                *h -= n;
            }
        }
        g.held.retain(|_, n| *n > 0);
        if let Some((dir, id)) = &g.hold {
            set_hold_units(dir, id, &g.held);
        }
    }
    /// Cut the grant to `want` units of each pool named there when it holds more (GitHub has
    /// fewer jobs of the run live). Never grows it. The lease keeps working: collecting results
    /// needs no runner. Returns `(pool, held, now)` for each pool cut.
    pub fn shrink_to(
        &self,
        want: &std::collections::BTreeMap<String, u32>,
    ) -> Vec<(String, u32, u32)> {
        let held = self.units();
        let mut give = std::collections::BTreeMap::new();
        let mut out = vec![];
        for (pool, w) in want {
            let h = held.get(pool).copied().unwrap_or(0);
            if *w < h {
                give.insert(pool.clone(), h - *w);
                out.push((pool.clone(), h, *w));
            }
        }
        self.give(&give);
        out
    }
    /// Shards of the run are made again: ask for `units`, at the rank and from the wait start
    /// the run had (#820), and wait. What is still held is given back first. `false`: the
    /// caller was told to stop while it waited. A grant that holds nothing asks for nothing.
    pub fn ask_again(
        &self,
        units: std::collections::BTreeMap<String, u32>,
        stop: &dyn Fn() -> Option<StopWhy>,
    ) -> bool {
        self.ask_again_noting(units, stop, &mut |_| {})
    }
    /// [`Grant::ask_again`], telling `on_wait` the broker's wait text while it waits.
    pub fn ask_again_noting(
        &self,
        units: std::collections::BTreeMap<String, u32>,
        stop: &dyn Fn() -> Option<StopWhy>,
        on_wait: &mut dyn FnMut(&str),
    ) -> bool {
        let rest = self.units();
        self.give(&rest);
        let Some(giver) = self.lock().giver.clone() else {
            return true;
        };
        let asked = std::time::Instant::now();
        let answer = giver.ask_again(units.clone(), &|| stop().is_none(), on_wait);
        note_queued_ms(asked.elapsed().as_millis() as u64);
        match answer {
            Ok(lease) => {
                let mut g = self.lock();
                g.given_up = false;
                g.giver = Some(lease.giver());
                g.held = lease.units();
                g.owned = Some(lease);
                if let Some((dir, id)) = &g.hold {
                    set_hold_units(dir, id, &g.held);
                }
                true
            }
            Err(_) => false,
        }
    }
    /// Can the pool ever grant `units`? A grant with no queue behind it can.
    fn pool_fits(&self, units: &std::collections::BTreeMap<String, u32>) -> bool {
        self.lock()
            .giver
            .as_ref()
            .is_none_or(|g| g.pool_fits(units))
    }
    /// Ask for `units` again if the lease has given back runner units this run needs (jobs of an
    /// earlier run finished, or a run waited again at its place), or was never granted them (a
    /// node's slot whose node gave the check back). `false`: told to stop while it waited.
    pub fn regain(
        &self,
        units: std::collections::BTreeMap<String, u32>,
        stop: &dyn Fn() -> Option<StopWhy>,
    ) -> bool {
        let released = {
            let g = self.lock();
            let holds = units
                .iter()
                .all(|(k, n)| g.held.get(k).copied().unwrap_or(0) >= *n);
            g.given_up
                || g.giver
                    .as_ref()
                    .is_some_and(|gv| gv.short_of(&units) || (!holds && gv.never_granted(&units)))
        };
        !released || self.ask_again(units, stop)
    }
    /// How many runner units the lease was given when it asked for 1 to N, if it was flexible.
    pub fn granted_runners(&self) -> Option<u32> {
        self.lock().owned.as_ref().and_then(|l| l.granted_runners())
    }
    /// Give the units back: the run is not going to GitHub after all (`fallback = "local"`).
    /// Returns whether it held any. A lease with no runner units, this machine's own slots, is
    /// kept: the run goes on under it (#1149). A lease someone else keeps (the test step's,
    /// [`Grant::borrowed`]) is theirs still, but its runner units go back through it, or the
    /// step would hold them for as long as the run waits for and runs on this machine.
    pub fn give_back(&self) -> bool {
        let mut g = self.lock();
        if g.owned
            .as_ref()
            .is_some_and(|l| l.units().is_empty() && l.holds_local_slot())
        {
            return false;
        }
        if g.owned.take().is_some() {
            g.giver = None;
            g.held.clear();
            return true;
        }
        // Only what was lent to this run: the suites of a landing batch share one lease, and the
        // rest of it may be another suite's run that is out on GitHub.
        let lent = std::mem::take(&mut g.held);
        let Some(giver) = g.giver.take() else {
            return false;
        };
        let units: std::collections::BTreeMap<String, u32> = giver
            .held()
            .into_iter()
            .filter_map(|(k, n)| Some((k.clone(), n.min(*lent.get(&k)?))))
            .filter(|(_, n)| *n > 0)
            .collect();
        if units.is_empty() {
            return false;
        }
        giver.shrink(&units);
        g.shrunk = true;
        if let Some((dir, id)) = &g.hold {
            set_hold_units(dir, id, &g.held);
        }
        true
    }
    /// What of `uses` the grant's own lease does not hold: all of it when it owns none.
    pub fn shortfall(
        &self,
        uses: &std::collections::BTreeMap<String, u32>,
    ) -> std::collections::BTreeMap<String, u32> {
        self.lock()
            .owned
            .as_ref()
            .map_or_else(|| uses.clone(), |l| l.shortfall(uses))
    }
    /// The id of the grant's own lease, when it holds a slot of this machine.
    pub fn local_slot_lease(&self) -> Option<u64> {
        self.lock()
            .owned
            .as_ref()
            .filter(|l| l.holds_local_slot())
            .map(|l| l.id())
    }
    /// For the tests of the push itself: a grant that holds the runner units of any run a test
    /// makes, since a run whose grant holds none and has no lease is not pushed (#3116).
    #[cfg(test)]
    pub fn test() -> Self {
        Grant::borrowed(
            None,
            std::collections::BTreeMap::from([
                (mason_scheduler::GHA.to_string(), 64),
                (mason_scheduler::GHA_MACOS.to_string(), 64),
            ]),
        )
    }
}

/// Rewrite the units of the hold of run `id` to `units`, keeping the rest of it.
fn set_hold_units(dir: &Path, id: &str, units: &std::collections::BTreeMap<String, u32>) {
    let Ok(kv) = read_kv(&hold_file(dir, id)) else {
        return;
    };
    let text: Vec<String> = units.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let _ = write_kv(
        &hold_file(dir, id),
        &[
            ("key", kv.get("key").cloned().unwrap_or_default()),
            ("label", kv.get("label").cloned().unwrap_or_default()),
            ("units", text.join(",")),
            ("record", kv.get("record").cloned().unwrap_or_default()),
            ("kind", kv.get("kind").cloned().unwrap_or_default()),
            ("task", kv.get("task").cloned().unwrap_or_default()),
            ("suite", kv.get("suite").cloned().unwrap_or_default()),
            ("project", kv.get("project").cloned().unwrap_or_default()),
        ],
    );
}

/// A lease request for `needs` of a project whose suites run on GitHub: the machine's
/// `compile`, `test-suite` and `test-small` (and the whole machine) are replaced by the runner
/// pool units, so the run waits for no machine gate and holds none of the machine. `None`: the
/// project's runs are local, or `needs` holds none of those.
pub fn pool_needs(
    d: &Daemon,
    project: &str,
    needs: &mason_scheduler::Needs,
    task: Option<mason_core::TaskId>,
) -> Option<mason_scheduler::Needs> {
    const MACHINE: [&str; 3] = ["compile", "test-suite", "test-small"];
    if !needs.exclusive && !MACHINE.iter().any(|m| needs.amounts.contains_key(*m)) {
        return None;
    }
    // The effective mode of the task (task, then project, then global; #761, #831): never
    // `executor_for(.., None)`, which is always local. A step whose suites are split between
    // here and GitHub by their own rules is not looked into: it follows this mode.
    let units = match executor_task(d, project, task.map(|t| t.0)) {
        Executor::GitHub { runs_on } => units_for(&runs_on, 1),
        // A step bound for a node holds one unit of that node's resource and nothing of this
        // machine, whichever node the run then finds room on.
        Executor::Node { nid, .. } => node_units_waiting(d, project, "", "", &nid),
        Executor::Local => return None,
    };
    Some(with_units(needs, units))
}

/// Does `suite`, run for `task` (`None`: no task owns the run, a landing batch's), go to GitHub?
/// This is [`executor_for`] asked of a suite, the very call a run makes when it starts
/// (`suites::run_hosted_resuming`), so what a landing batch decides before it holds slots and
/// what the run then does come from one function (s943).
pub fn suite_goes_remote(
    d: &Daemon,
    project: &str,
    task: Option<mason_core::TaskId>,
    suite: &mason_testing::Suite,
) -> bool {
    executor_for(d, project, Kind::Suite, Some((task, suite))).is_off_machine()
}

/// A landing batch as the owner of broker requests it makes during its run (s943): the first
/// task's rank, which is how `Landing::hold` ranks the batch's own lease, and what ends a wait
/// (every member has left the landing step).
#[derive(Clone, Debug)]
pub struct BatchOwner {
    /// The batch's first task: the owner of its requests.
    pub task: mason_core::TaskId,
    pub rank: mason_scheduler::Rank,
    pub tasks: Vec<mason_core::TaskId>,
    pub runs: Vec<mason_core::StepRunId>,
    /// A wait ends when no member has an open run among `runs` (not for the post-land tier,
    /// whose tasks have left landing already).
    pub watch: bool,
    /// The project's name, to read its freeze for Land now.
    pub project: String,
    /// Whether this wait is for part of the landing minimum, which Land now does not end.
    pub kept: Kept,
}

/// Which waits of a batch Land now leaves alone (decision 3472). Force, a split and a dropped
/// batch end every wait.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kept {
    /// Not part of the minimum: Land now ends the wait.
    #[default]
    No,
    /// Lint and the build floor: Land now never ends the wait.
    Always,
    /// The regression set and the own tests: only the owner passing the minimum ends the wait.
    UntilBypass,
}

/// The error a batch's broker wait returns when the owner pressed Land now or Force on a
/// member while it waited (#2536): the request is withdrawn, not failed.
pub const OWNER_STOPPED: &str = "the owner pressed Land now or Force while the batch waited";

impl BatchOwner {
    /// Has the owner pressed Land now (not held back by a freeze) or Force on a member?
    /// Only a watched wait (the verification's) ends on it.
    pub fn owner_stop(&self, d: &Daemon) -> bool {
        if !self.watch {
            return false;
        }
        let m = crate::suites::Members {
            tasks: self.tasks.clone(),
            project: self.project.clone(),
            ..Default::default()
        };
        let ends_on_land_now = match self.kept {
            Kept::No => true,
            Kept::Always => false,
            Kept::UntilBypass => m.minimum_bypassed(d),
        };
        (ends_on_land_now && m.land_now(d).is_some()) || m.forced(d).is_some()
    }

    /// Is anything still waiting for this batch's request?
    pub fn alive(&self, d: &Daemon) -> bool {
        if self.owner_stop(d) {
            return false;
        }
        if !self.watch || self.runs.is_empty() {
            return true;
        }
        d.world().map_or(true, |w| {
            self.tasks
                .iter()
                .any(|t| w.open_run(*t).is_some_and(|r| self.runs.contains(&r)))
        })
    }
}

/// `needs` of this machine, taken for a landing batch's own run that its lease does not cover
/// (s943): ranked as the batch's first task, beside the batch's own lease, under the same
/// limits and CPU and thermal holds as any local run. Nothing to take gives `Ok(None)`.
pub fn batch_lease(
    d: &Arc<Daemon>,
    project: &str,
    owner: &BatchOwner,
    needs: mason_scheduler::Needs,
    label: &str,
) -> Result<Option<crate::sched::Lease>, String> {
    if !needs.exclusive && needs.amounts.is_empty() {
        return Ok(None);
    }
    let def = d.project_id_by_name(project).map(|p| d.current_def(p));
    for name in needs.amounts.keys() {
        if !name.starts_with("llm:") && !name.starts_with("device:") {
            let units = def
                .as_ref()
                .and_then(|def| def.resources.get(name).copied())
                .unwrap_or(1);
            d.broker.declare(name, units);
        }
    }
    let alive = || owner.alive(d);
    tracing::info!(project, %label, "a batch's run takes this machine's slots as the batch");
    d.broker
        .acquire_beside(owner.task, label, owner.rank, needs, &alive, &mut |_| {})
        .map(Some)
        .map_err(|_| format!("{label}: the wait for this machine's slots was ended"))
}

/// [`fallback_lease`] for a suite of a landing batch (s943): the batch holds nothing for a suite
/// bound for GitHub, so when it comes back here it takes what it holds when placed here, ranked
/// as the batch's own work and not behind everything.
pub fn fallback_lease_for_batch(
    d: &Arc<Daemon>,
    project: &str,
    owner: &BatchOwner,
    uses: &std::collections::BTreeMap<String, u32>,
    label: &str,
) -> Result<Option<crate::sched::Lease>, String> {
    // A lease the run took before it gave up GitHub (#1025) stands in for the batch's own.
    if let Some(l) = take_pretaken(d, project, Some(owner.task), uses) {
        return Ok(Some(l));
    }
    tracing::info!(project, %label, ?uses, "no GitHub runner: queueing for this machine's slots as the batch (fallback = local)");
    batch_lease(d, project, owner, crate::sched::needs_of(uses, None), label)
}

/// The grant a run bound for GitHub pushes under when its caller has no lease behind it (#3116):
/// `grant` itself when it holds `units` or can ask for them; else a lease for `units` asked of the
/// broker, waiting as the run's task does. `Err`: the wait was ended.
pub fn grant_for_push(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    units: &std::collections::BTreeMap<String, u32>,
    label: &str,
    grant: Grant,
    stopped: &dyn Fn() -> bool,
) -> Result<Grant, String> {
    if grant.giver().is_some() || grant.holds_for(units) {
        return Ok(grant);
    }
    match fallback_lease_under(d, project, task, units, label, &grant, stopped)? {
        Some(l) => Ok(Grant::of(l)),
        None => Ok(grant),
    }
}

/// The rank of a fallback run: its task's own when the task is in a step, else the debts band
/// (a landed, failed or canceled task, or none: owed work, never the landing band, #835).
pub fn fallback_rank(
    d: &Daemon,
    task: Option<mason_core::TaskId>,
    owner: Option<&mason_core::Task>,
    def: Option<&mason_definition::Definition>,
) -> mason_scheduler::Rank {
    match (owner, def) {
        (Some(t), Some(def)) if t.state.is_step() => d.rank_for(t, def, &t.step),
        (Some(t), _) => {
            mason_scheduler::Rank::new(false, 0, 0, t.enqueued_at.0, t.id.0, false).debt()
        }
        _ => {
            mason_scheduler::Rank::new(false, 0, 0, now_ms(), task.map_or(0, |t| t.0), false).debt()
        }
    }
}

/// The machine slots a run takes when it was meant for GitHub but `fallback = "local"` sends it
/// here (no runner picked it up, or GitHub was down). A run bound for GitHub skips this
/// machine's queue (#759, #761), so without this it would start here at once, beside everything
/// else, past the slot limits and the CPU and thermal holds. `uses` is what the same run holds
/// when it is placed here; it is asked of the broker like any local run's, so those limits and
/// holds apply. Ranked as `task`'s own work, or behind everything when no task owns the run.
/// Beside: the task's step may still hold its own request. Nothing to take gives `Ok(None)`.
pub fn fallback_lease(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    uses: &std::collections::BTreeMap<String, u32>,
    label: &str,
) -> Result<Option<crate::sched::Lease>, String> {
    fallback_lease_until(d, project, task, uses, label, &|| false)
}

/// [`fallback_lease`] whose wait also ends when `stopped` says so (the owner skipped the task's
/// testing while its check queued here, #873).
pub fn fallback_lease_until(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    uses: &std::collections::BTreeMap<String, u32>,
    label: &str,
    stopped: &dyn Fn() -> bool,
) -> Result<Option<crate::sched::Lease>, String> {
    fallback_lease_under(d, project, task, uses, label, &Grant::attached(), stopped)
}

/// [`fallback_lease_until`] for a run whose caller holds `grant` until the run ends (#1149): the
/// slots that lease holds are the run's, and only what it lacks is asked of the broker, beside
/// it. Asking for all of `uses` again made a check queue for the slot its own agent held, which
/// at a low limit deadlocked the whole queue. `Ok(None)`: nothing more to take.
pub fn fallback_lease_under(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    uses: &std::collections::BTreeMap<String, u32>,
    label: &str,
    grant: &Grant,
    stopped: &dyn Fn() -> bool,
) -> Result<Option<crate::sched::Lease>, String> {
    fallback_lease_as(d, project, task, uses, label, grant, stopped, false)
}

/// [`fallback_lease_under`] for runner units a check that a node gave back asks of the pool
/// (#1960): the request is flexible, so it is granted what is free (at least one unit of each
/// pool) and splits into that many shards, instead of reserving all of them and blocking every
/// request behind it. `stopped` also ends the wait when a node has room for the check.
#[allow(clippy::too_many_arguments)]
pub fn fallback_lease_flexible(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    uses: &std::collections::BTreeMap<String, u32>,
    label: &str,
    grant: &Grant,
    stopped: &dyn Fn() -> bool,
) -> Result<Option<crate::sched::Lease>, String> {
    fallback_lease_as(d, project, task, uses, label, grant, stopped, true)
}

/// A node's unit for a check waiting for runner units (#1960), taken only if it is free now.
pub fn take_node_unit(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    units: &std::collections::BTreeMap<String, u32>,
    label: &str,
) -> Result<crate::sched::Lease, String> {
    let Some((needs, rank, who)) = fallback_request(d, project, task, units, false) else {
        return Err("no node unit to take".into());
    };
    d.broker
        .try_acquire_beside(who, label, rank, needs)
        .map_err(|_| "the node's unit was taken first".to_string())
}

/// Up to `want` more units of a node for a split check that runs several shards there at once:
/// as many as the broker has free now, taken without waiting (one lease, or none). A shard is a
/// job of the node, so a check that runs N of them holds N of its units, not one.
pub fn take_node_units_up_to(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    resource: &str,
    want: u32,
    label: &str,
) -> Option<crate::sched::Lease> {
    let free = d
        .broker
        .limit(resource)
        .map_or(0, |l| l.saturating_sub(d.broker.used(resource)));
    let mut n = want.min(free);
    while n > 0 {
        let units = std::collections::BTreeMap::from([(resource.to_string(), n)]);
        if let Ok(l) = take_node_unit(d, project, task, &units, label) {
            return Some(l);
        }
        // Another request took some first: try for one fewer.
        n -= 1;
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn fallback_lease_as(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    uses: &std::collections::BTreeMap<String, u32>,
    label: &str,
    grant: &Grant,
    stopped: &dyn Fn() -> bool,
    flexible: bool,
) -> Result<Option<crate::sched::Lease>, String> {
    // A run that `Site::local_room` found room for took its lease before it gave up GitHub
    // (#1025): that one is used, not a second request.
    if let Some(l) = take_pretaken(d, project, task, uses) {
        tracing::info!(project, %label, ?uses, "no GitHub runner: running here on the lease taken before the GitHub run was cancelled (fallback = local)");
        return Ok(Some(l));
    }
    let short = grant.shortfall(uses);
    // A coordinator-only Mac grants none of its own slots: what is short there is never served
    // here, so only what a node or the GitHub pool can grant is queued for (#3189).
    let short = if crate::place::coordinator_only(d) {
        let asked = !short.is_empty();
        let kept = coordinator_shortfall(&short, |c| d.broker.limit(c));
        if asked && kept.is_empty() {
            return Err(format!(
                "{label}: needs only this machine's slots, which a coordinator-only Mac never \
                 grants; waiting for a node or GitHub"
            ));
        }
        kept
    } else {
        short
    };
    let _wait = (crate::place::coordinator_only(d) && !short.is_empty())
        .then(|| task.map(|t| crate::remote_runs::waiting(d, t.0, "test_step", "place:units")))
        .flatten();
    let Some((needs, rank, who)) = fallback_request(d, project, task, &short, flexible) else {
        if !uses.is_empty() {
            tracing::info!(project, %label, ?uses, "running here under the slots the run already holds");
        }
        return Ok(None);
    };
    let alive = || !stopped() && task_alive(d, task);
    tracing::info!(project, %label, uses = ?short, "no GitHub runner: queueing for this machine's slots (fallback = local)");
    match grant.local_slot_lease() {
        Some(held) => d
            .broker
            .acquire_for_check(who, label, rank, needs, held, &alive),
        None => d
            .broker
            .acquire_beside(who, label, rank, needs, &alive, &mut |_| {}),
    }
    .map(Some)
    .map_err(|_| {
        if d.broker.take_deadlock_failed(who) {
            format!("{label}: {}", crate::sched::DEADLOCK_RETRY)
        } else {
            format!("{label}: the wait for this machine's slots was ended")
        }
    })
}

/// Under `[nodes] coordinator_only`, the part of a shortfall that can ever be granted: the
/// classes whose limit on this Mac is 0 are left out, since no wait here serves them. Pure.
pub(crate) fn coordinator_shortfall(
    short: &std::collections::BTreeMap<String, u32>,
    limit: impl Fn(&str) -> Option<u32>,
) -> std::collections::BTreeMap<String, u32> {
    short
        .iter()
        .filter(|(c, _)| limit(c) != Some(0))
        .map(|(c, n)| (c.clone(), *n))
        .collect()
}

fn task_alive(d: &Daemon, task: Option<mason_core::TaskId>) -> bool {
    match task {
        Some(t) => d
            .world()
            .map(|w| w.tasks.get(&t).is_some_and(|x| x.state.is_step()))
            .unwrap_or(true),
        None => true,
    }
}

/// What a fallback asks the broker for: the needs, the rank and the owner, with the resources
/// declared. `None`: nothing to take.
fn fallback_request(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    uses: &std::collections::BTreeMap<String, u32>,
    flexible: bool,
) -> Option<(
    mason_scheduler::Needs,
    mason_scheduler::Rank,
    mason_core::TaskId,
)> {
    let needs = crate::sched::needs_of(uses, None);
    let needs = if flexible { needs.flexible() } else { needs };
    if !needs.exclusive && needs.amounts.is_empty() {
        return None;
    }
    let def = d.project_id_by_name(project).map(|p| d.current_def(p));
    for name in needs.amounts.keys() {
        if !name.starts_with("llm:") && !name.starts_with("device:") {
            let units = def
                .as_ref()
                .and_then(|def| def.resources.get(name).copied())
                .unwrap_or(1);
            d.broker.declare(name, units);
        }
    }
    let owner = task.and_then(|t| d.world().ok().and_then(|w| w.tasks.get(&t).cloned()));
    let rank = fallback_rank(d, task, owner.as_ref(), def.as_deref());
    Some((needs, rank, task.unwrap_or(crate::sched::NO_TASK)))
}

/// A lease taken ahead of the fallback (#1025), waiting for the run's caller to ask for it.
struct Pretaken {
    daemon: usize,
    project: String,
    task: Option<mason_core::TaskId>,
    uses: std::collections::BTreeMap<String, u32>,
    at: std::time::Instant,
    lease: crate::sched::Lease,
}

static PRETAKEN: std::sync::Mutex<Vec<Pretaken>> = std::sync::Mutex::new(Vec::new());

/// A lease nobody asked for within this long is given back.
const PRETAKEN_KEEP: Duration = Duration::from_secs(600);

fn take_pretaken(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    uses: &std::collections::BTreeMap<String, u32>,
) -> Option<crate::sched::Lease> {
    let me = Arc::as_ptr(d) as usize;
    let mut v = PRETAKEN.lock().unwrap_or_else(|e| e.into_inner());
    v.retain(|p| p.at.elapsed() < PRETAKEN_KEEP);
    let same = |p: &Pretaken| p.daemon == me && p.project == project && &p.uses == uses;
    let i = v
        .iter()
        .position(|p| same(p) && p.task == task)
        .or_else(|| v.iter().position(same))?;
    Some(v.remove(i).lease)
}

/// Take this machine's slots for a fallback now, without queueing (#1025), and keep the lease
/// for [`fallback_lease`]. `Err(why)` when it is not granted at once: the run then stays on
/// GitHub. Nothing to take is `Ok`.
fn try_take_fallback(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    uses: &std::collections::BTreeMap<String, u32>,
) -> Result<(), String> {
    let Some((needs, rank, who)) = fallback_request(d, project, task, uses, false) else {
        return Ok(());
    };
    // A lease nobody collected is given back now, not only when another run asks for one.
    PRETAKEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|p| p.at.elapsed() < PRETAKEN_KEEP);
    let lease = d
        .broker
        .try_acquire_beside(who, "fallback (no GitHub runner, run here)", rank, needs)
        .map_err(|_| "this machine could not grant its slots at once".to_string())?;
    PRETAKEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Pretaken {
            daemon: Arc::as_ptr(d) as usize,
            project: project.to_string(),
            task,
            uses: uses.clone(),
            at: std::time::Instant::now(),
            lease,
        });
    Ok(())
}

/// [`fallback_lease`], unless `covered`: the caller (a landing batch) already holds this
/// machine's slots for this very run, so the run goes on under that hold. Asking the broker
/// again would queue it behind everything, an exclusive request included, and that request waits
/// for the machine to drain, that is for the caller's own hold: a cycle that froze the local
/// queue on 2026-11-22 (s911, decision 0904).
pub fn fallback_lease_unless_covered(
    d: &Arc<Daemon>,
    project: &str,
    task: Option<mason_core::TaskId>,
    uses: &std::collections::BTreeMap<String, u32>,
    label: &str,
    covered: bool,
) -> Result<Option<crate::sched::Lease>, String> {
    if covered {
        tracing::info!(project, %label, "no GitHub runner: running here under the caller's hold of this machine's slots (fallback = local)");
        return Ok(None);
    }
    fallback_lease(d, project, task, uses, label)
}

/// A run that GitHub did not take, or failed for the environment, waits again at its place
/// (#822): every runner unit of `grant` goes back, then (after `fails` failures in a row, from
/// the second on) [`env_backoff`] of `base` since the last one passes with nothing held, then
/// the broker is asked for `units` at the request's original rank and from when it first began
/// to wait. `false`: told to stop while it waited. A grant that no broker lease is behind only
/// waits out the backoff.
pub fn wait_again(
    clock: &dyn Clock,
    base: Duration,
    grant: &Grant,
    units: std::collections::BTreeMap<String, u32>,
    fails: u32,
    stop: &dyn Fn() -> Option<StopWhy>,
) -> bool {
    wait_again_noting(clock, base, grant, units, fails, stop, &mut |_| {})
}

/// [`wait_again`], telling `asking` when the backoff is over and the run is asked for again
/// (`None`), then the broker's wait text while it queues for its units.
pub fn wait_again_noting(
    clock: &dyn Clock,
    base: Duration,
    grant: &Grant,
    units: std::collections::BTreeMap<String, u32>,
    fails: u32,
    stop: &dyn Fn() -> Option<StopWhy>,
    asking: &mut dyn FnMut(Option<&str>),
) -> bool {
    grant.give(&grant.units());
    if fails >= 2 {
        let wait = env_backoff(base, fails - 2).as_millis() as u64;
        let until = clock.now_ms().saturating_add(wait);
        loop {
            if stop().is_some() {
                return false;
            }
            let left = until.saturating_sub(clock.now_ms());
            if left == 0 {
                break;
            }
            clock.sleep(left.min(500));
        }
    }
    asking(None);
    // Nothing to ask for: the run is no longer placed on GitHub.
    units.is_empty() || grant.ask_again_noting(units, stop, &mut |text| asking(Some(text)))
}

/// What a remote run holds, written when it starts and removed when it ends, so a daemon that
/// restarts counts the units of runs still out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RemoteHold {
    /// `task N` when a task's step holds them (its lease takes them over when it asks again),
    /// else the run's id.
    pub key: String,
    pub label: String,
    pub units: std::collections::BTreeMap<String, u32>,
    /// The run's record (`<id>.remote`): the run has ended when it is gone or collected.
    pub record: PathBuf,
    /// What the run is for: `check`, `test_step`, `batch` or `debt` (empty in a hold written
    /// before the monitor showed it).
    pub kind: String,
    /// The task the run is for; 0 for a run no task owns.
    pub task: u64,
    /// The suite it runs, and its project (#1155); empty in a hold written before they were kept.
    pub suite: String,
    pub project: String,
    /// GitHub has not started the run: no runner has picked it up (#2520). Read from the record
    /// when the hold is listed; not kept in the hold file.
    pub queued: bool,
}

/// The URL of the run behind `record` (empty until GitHub has made it) and its runner label.
pub fn record_view(record: &Path) -> (String, String) {
    State::load(record).map_or_else(Default::default, |s| (s.url, s.runs_on))
}

/// When the run behind `record` was pushed, in ms (0: not known).
pub fn record_since(record: &Path) -> u64 {
    State::load(record).map_or(0, |s| s.pushed_ms)
}

/// Where the holds are kept, beside the step hosts' directory.
pub fn holds_dir(hosts: &Path) -> PathBuf {
    hosts.with_file_name("remote-holds")
}

fn hold_file(dir: &Path, id: &str) -> PathBuf {
    let clean: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    dir.join(format!("{clean}.kv"))
}

/// Record `hold` for run `id`.
pub fn write_hold(dir: &Path, id: &str, h: &RemoteHold) {
    let _ = std::fs::create_dir_all(dir);
    let units: Vec<String> = h.units.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let _ = write_kv(
        &hold_file(dir, id),
        &[
            ("key", h.key.clone()),
            ("label", h.label.clone()),
            ("units", units.join(",")),
            ("record", h.record.display().to_string()),
            ("kind", h.kind.clone()),
            ("task", h.task.to_string()),
            ("suite", h.suite.clone()),
            ("project", h.project.clone()),
            ("written_ms", wall_ms().to_string()),
        ],
    );
}

/// Wall-clock milliseconds, for the time a hold was written.
fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Forget the hold of run `id`: it has ended.
pub fn remove_hold(dir: &Path, id: &str) {
    let _ = std::fs::remove_file(hold_file(dir, id));
}

/// Where a run stands, for the monitor: `queued` (pushed, or on GitHub with no runner yet),
/// `running`, or `done`; its GitHub URL, and when a runner took it.
pub fn run_stage(record: &Path) -> Option<(String, String, Option<u64>)> {
    let s = State::load(record)?;
    let stage = if s.collected {
        "done"
    } else if s.picked_ms.is_some() {
        "running"
    } else {
        "queued"
    };
    Some((stage.into(), s.url, s.picked_ms))
}

/// The run's GitHub address (empty until GitHub has made it) and the ref it went out on.
pub fn record_url_ref(record: &Path) -> Option<(String, String)> {
    let s = State::load(record)?;
    Some((s.url, s.ref_name))
}

/// Has the run behind this record ended? A missing record is a run that was abandoned or
/// never began; a collected one is done.
pub fn record_ended(record: &Path) -> bool {
    State::load(record).is_none_or(|s| s.collected || s.released)
}

/// Whether the run behind `record` is out but no runner has picked it up (#2520).
pub fn record_queued(record: &Path) -> bool {
    State::load(record).is_some_and(|s| s.picked_ms.is_none() && !s.completed)
}

/// The holds of runs whose record says they are still out. A hold whose record does not exist
/// yet is a run still being pushed (the hold is written first): it is listed while it is younger
/// than the orphan window, and never deleted here; [`reap_hold_etag`] removes it once it is older.
pub fn running_holds(dir: &Path) -> Vec<RemoteHold> {
    running_holds_at(dir, wall_ms())
}

/// [`running_holds`] at the time `now_ms`.
pub fn running_holds_at(dir: &Path, now_ms: u64) -> Vec<RemoteHold> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return vec![];
    };
    let mut out: Vec<RemoteHold> = rd
        .flatten()
        .filter_map(|e| {
            let kv = read_kv(&e.path()).ok()?;
            let record = PathBuf::from(kv.get("record")?);
            match State::load(&record) {
                Some(st) if st.collected || st.released => {
                    let _ = std::fs::remove_file(e.path());
                    return None;
                }
                Some(_) => {}
                None => match hold_written_ms(&kv) {
                    // Being pushed: listed while young, left for the reaper once old.
                    Some(w) if now_ms.saturating_sub(w) < ORPHAN_WINDOW_MS => {}
                    Some(_) => return None,
                    // Written before the time was kept: the old rule.
                    None => {
                        let _ = std::fs::remove_file(e.path());
                        return None;
                    }
                },
            }
            let units = kv
                .get("units")?
                .split(',')
                .filter_map(|p| {
                    let (k, v) = p.split_once('=')?;
                    Some((k.to_string(), v.parse().ok()?))
                })
                .collect();
            let queued =
                State::load(&record).is_some_and(|s| s.picked_ms.is_none() && !s.completed);
            Some(RemoteHold {
                queued,
                key: kv.get("key")?.clone(),
                label: kv.get("label").cloned().unwrap_or_default(),
                units,
                record,
                kind: kv.get("kind").cloned().unwrap_or_default(),
                task: kv.get("task").and_then(|t| t.parse().ok()).unwrap_or(0),
                suite: kv.get("suite").cloned().unwrap_or_default(),
                project: kv.get("project").cloned().unwrap_or_default(),
            })
        })
        .collect();
    out.sort_by(|a, b| a.record.cmp(&b.record));
    out
}

/// When a hold was written, if its file says.
fn hold_written_ms(kv: &std::collections::HashMap<String, String>) -> Option<u64> {
    kv.get("written_ms")?.parse().ok()
}

/// How long a run queued at GitHub with no job runs may stay so before the reaper cancels it.
pub const QUEUED_NO_JOB_MS: u64 = 24 * 3600 * 1000;

/// How long a hold with no record is taken for a run still being pushed: the least
/// [`orphan_after_ms`] allows.
const ORPHAN_WINDOW_MS: u64 = 30 * 60 * 1000;

/// The id of the run a record belongs to (`<id>.remote`).
fn record_id(record: &Path) -> Option<String> {
    Some(record.file_stem()?.to_str()?.to_string())
}

/// The project in a run's ref (`mason/run/<project>/<id>`).
fn ref_project(ref_name: &str) -> Option<&str> {
    ref_name.strip_prefix("mason/run/")?.split('/').next()
}

/// Look at an adopted run on GitHub; if it has completed, delete its ref, mark its record
/// released and remove its hold. A run still going, or one GitHub cannot be asked about now, is
/// kept. A run that was cancelled has nothing to collect: its record goes. Returns whether the
/// hold was freed.
pub fn reap_hold(site: &Site, holds: &Path, record: &Path) -> bool {
    reap_hold_etag(site, holds, record, &mut None)
}

/// [`reap_hold`], asking GitHub with the ETag of the last look (`etag` is updated): a 304 costs
/// no quota and leaves the hold as it is.
pub fn reap_hold_etag(site: &Site, holds: &Path, record: &Path, etag: &mut Option<String>) -> bool {
    let Some(id) = record_id(record) else {
        return false;
    };
    let Some(mut st) = State::load(record) else {
        // No record yet: a run still being pushed keeps its hold until the orphan window.
        let written = read_kv(&hold_file(holds, &id))
            .ok()
            .and_then(|kv| hold_written_ms(&kv));
        if let Some(w) = written {
            if site.clock.now_ms().saturating_sub(w) < orphan_after_ms(site) {
                return false;
            }
        }
        remove_hold(holds, &id);
        return true;
    };
    if st.collected || st.released {
        remove_hold(holds, &id);
        return true;
    }
    // GitHub finished the run (the record says so), whatever its conclusion: the hold goes with
    // no look, unless a live grant of this process still follows the run to collect it.
    if st.completed && !grant_holds(&id) && !grant_holds_record(record) {
        st.released = true;
        if id.starts_with("covmap-") {
            st.completed_ms.get_or_insert(site.clock.now_ms());
            st.save(record);
        }
        delete_ref(site, &mut st, record);
        remove_hold(holds, &id);
        return true;
    }
    let run = match st.run_id {
        Some(rid) => match site.gh.run_changed(rid, etag.as_deref()) {
            Ok(Some((r, e))) => {
                *etag = e;
                Some(r)
            }
            // GitHub has no such run: nobody will collect it, so the hold goes.
            Err(e) if e.kind == ErrorKind::NotFound => {
                tracing::info!(run = %id, "GitHub has no such run; freeing its runner unit");
                st.released = true;
                delete_ref(site, &mut st, record);
                let _ = std::fs::remove_file(record);
                remove_hold(holds, &id);
                return true;
            }
            Ok(None) | Err(_) => return false,
        },
        None => match site.gh.runs_for_sha(&st.sha) {
            Ok(v) => v.into_iter().find(|r| r.branch == st.ref_name),
            Err(_) => return false,
        },
    };
    let Some(run) = run else {
        // GitHub lists a run as soon as it exists, queued or not. A record that never learned
        // its run's id and still has none on GitHub long after its push never had one (the
        // dispatch was lost): nobody will collect it, and kept, it held a runner unit across
        // every restart (debt602, 36 h on 2026-11-24). Give it up.
        if st.run_id.is_none()
            && site.clock.now_ms().saturating_sub(st.pushed_ms) >= orphan_after_ms(site)
        {
            tracing::info!(
                run = %id,
                "no GitHub run was ever made for {}; freeing its runner unit",
                st.ref_name
            );
            st.released = true;
            delete_ref(site, &mut st, record);
            let _ = std::fs::remove_file(record);
            remove_hold(holds, &id);
            return true;
        }
        return false;
    };
    if run.status == "queued"
        && st.picked_ms.is_none()
        && site.clock.now_ms().saturating_sub(st.pushed_ms) >= QUEUED_NO_JOB_MS
    {
        // Queued with no job for a day: no runner will ever take it. Cancel it, close its record.
        tracing::info!(run = %id, "queued at GitHub with no job for over 24 h; cancelling it");
        cancel_hold(site, holds, record);
        return true;
    }
    if run.status != "completed" {
        return false;
    }
    st.run_id = Some(run.id);
    if st.url.is_empty() {
        st.url = run.url.clone();
    }
    let cancelled = run.conclusion.as_deref() == Some("cancelled");
    st.released = true;
    if id.starts_with("covmap-") {
        st.completed = true;
        st.completed_ms = Some(site.clock.now_ms());
        st.save(record);
    }
    delete_ref(site, &mut st, record);
    if cancelled {
        let _ = std::fs::remove_file(record);
    }
    remove_hold(holds, &id);
    true
}

/// How long a run GitHub reports over keeps its lease's units before the reaper gives them back:
/// the run's own caller collects the result in this time (#2487).
pub const OVER_GRACE_MS: u64 = 5 * 60 * 1000;

/// A run whose GitHub status has not changed for this long, with no result, is shown as stalled.
pub const STALL_BOUND_MS: u64 = 3 * 60 * 60 * 1000;

/// What GitHub says of the run behind a hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Look {
    /// Queued or in progress (its status).
    Active(String),
    /// Completed, cancelled, never made or gone, and why.
    Over(String),
    /// GitHub could not be asked now.
    Unknown,
}

/// What the last look at a hold's run found, for `mason status`.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub label: String,
    pub units: u32,
    /// GitHub confirmed the run queued or in progress at the last look.
    pub active: bool,
    pub status: String,
    /// When `status` was first seen (ms).
    pub since_ms: u64,
    /// Why the run is over, when it is.
    pub over: Option<String>,
}

fn seen_map() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, Seen>> {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, Seen>>> =
        std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// What the reaper last saw of each GitHub hold's run, by record.
pub fn seen_holds() -> Vec<(PathBuf, Seen)> {
    seen_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(r, s)| (r.clone(), s.clone()))
        .collect()
}

/// Record a look at the hold of `record`.
fn note_seen(record: &Path, label: &str, units: u32, look: &Look, now_ms: u64) {
    let mut m = seen_map().lock().unwrap_or_else(|e| e.into_inner());
    let e = m.entry(record.to_path_buf()).or_default();
    e.label = label.to_string();
    e.units = units;
    match look {
        Look::Active(status) => {
            if e.status != *status {
                e.status = status.clone();
                e.since_ms = now_ms;
            }
            e.active = true;
            e.over = None;
        }
        Look::Over(why) => {
            e.active = false;
            e.over = Some(why.clone());
        }
        Look::Unknown => {}
    }
}

/// Forget the holds not in `keep`.
fn retain_seen(keep: &[PathBuf]) {
    seen_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|r, _| keep.contains(r));
}

/// For `mason status`: the runner units whose run GitHub confirmed queued or in progress at the
/// last look, and the holds that look stale, as `(label, why)`: the run is over on GitHub but the
/// units are still held, or its status has not changed for [`STALL_BOUND_MS`].
pub fn hold_confirmation(now_ms: u64) -> (u32, Vec<(String, String)>) {
    confirmation_of(&seen_holds(), now_ms)
}

/// [`hold_confirmation`] over given looks. Pure.
pub fn confirmation_of(seen: &[(PathBuf, Seen)], now_ms: u64) -> (u32, Vec<(String, String)>) {
    let mut confirmed = 0;
    let mut stale = vec![];
    for (_, s) in seen {
        if s.active {
            confirmed += s.units;
            if s.since_ms > 0 && now_ms.saturating_sub(s.since_ms) >= STALL_BOUND_MS {
                stale.push((
                    s.label.clone(),
                    format!(
                        "stalled: GitHub status \"{}\" unchanged for {} min, no output",
                        s.status,
                        now_ms.saturating_sub(s.since_ms) / 60_000
                    ),
                ));
            }
        } else if let Some(why) = &s.over {
            stale.push((s.label.clone(), format!("run over: {why}")));
        }
    }
    (confirmed, stale)
}

/// A hold a lease keeps (a grant of this process that holds units), as the reaper sees it.
pub struct LeaseHold {
    pub id: String,
    pub record: PathBuf,
    pub label: String,
    pub dir: PathBuf,
    /// When the hold file was written (ms), if it says.
    pub written_ms: Option<u64>,
    pub grant: Grant,
}

/// The holds of the grants of this process that count units.
fn lease_holds() -> Vec<LeaseHold> {
    let grants: Vec<Grant> = live_grants()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter_map(|w| w.upgrade())
        .map(|inner| Grant { inner })
        .filter(|g| g.counts_as_holder())
        .collect();
    grants
        .into_iter()
        .filter_map(|grant| {
            let (dir, id) = grant.lock().hold.clone()?;
            let kv = read_kv(&hold_file(&dir, &id)).ok()?;
            Some(LeaseHold {
                record: PathBuf::from(kv.get("record")?),
                label: kv.get("label").cloned().unwrap_or_else(|| id.clone()),
                written_ms: hold_written_ms(&kv),
                id,
                dir,
                grant,
            })
        })
        .collect()
}

/// Does a grant of this process hold the units of the run behind `record`, whatever key it
/// holds them under? One run, one hold (#2487).
fn grant_holds_record(record: &Path) -> bool {
    lease_holds().iter().any(|h| h.record == record)
}

/// What GitHub says of the run behind `record`, for a hold written at `written_ms`. Asks at
/// most once; a run GitHub never made counts as over only past the orphan window.
pub fn look_at_run(site: &Site, record: &Path, written_ms: Option<u64>) -> Look {
    let now = site.clock.now_ms();
    let Some(st) = State::load(record) else {
        let young = written_ms.is_some_and(|w| now.saturating_sub(w) < orphan_after_ms(site));
        return if young {
            Look::Active("being pushed".into())
        } else {
            Look::Over("no record of the run".into())
        };
    };
    if st.collected || st.released {
        return Look::Over("its record says collected or released".into());
    }
    // GitHub finished the run, whatever its conclusion: its runners are free, and no look is
    // needed to know it.
    if st.completed {
        return Look::Over("its record says GitHub completed it".into());
    }
    let run = match st.run_id {
        Some(rid) => match site.gh.run_changed(rid, None) {
            Ok(Some((r, _))) => Some(r),
            Ok(None) => return Look::Unknown,
            Err(e) if e.kind == ErrorKind::NotFound => {
                return Look::Over("GitHub has no such run".into())
            }
            Err(_) => return Look::Unknown,
        },
        None => match site.gh.runs_for_sha(&st.sha) {
            Ok(v) => v.into_iter().find(|r| r.branch == st.ref_name),
            Err(_) => return Look::Unknown,
        },
    };
    match run {
        Some(r) if r.status == "completed" => Look::Over(format!(
            "GitHub reports run {} completed ({})",
            r.id,
            r.conclusion.as_deref().unwrap_or("no conclusion")
        )),
        Some(r) => Look::Active(r.status),
        None if st.run_id.is_none()
            && now.saturating_sub(st.pushed_ms) >= orphan_after_ms(site) =>
        {
            Look::Over("GitHub never made a run for it".into())
        }
        None => Look::Active("not listed yet".into()),
    }
}

/// One pass over the leases' holds: a hold whose run `look` says is over for [`OVER_GRACE_MS`]
/// gives its units back and its hold file goes; every look is noted for `mason status`. A run
/// queued or in progress is never released. `over_since` is the reaper's memory. Returns what
/// was freed, for the log.
pub fn reap_leases(
    holds: &[LeaseHold],
    look: &dyn Fn(&LeaseHold) -> Look,
    over_since: &mut std::collections::HashMap<PathBuf, u64>,
    now_ms: u64,
    grace_ms: u64,
) -> Vec<String> {
    let mut freed = vec![];
    over_since.retain(|r, _| holds.iter().any(|h| h.record == *r));
    for h in holds {
        let l = look(h);
        note_seen(
            &h.record,
            &h.label,
            h.grant.units().get("gha").copied().unwrap_or(0),
            &l,
            now_ms,
        );
        match l {
            Look::Over(why) => {
                let first = *over_since.entry(h.record.clone()).or_insert(now_ms);
                if now_ms.saturating_sub(first) < grace_ms {
                    continue;
                }
                let units = h.grant.units();
                if units.is_empty() {
                    continue;
                }
                h.grant.give(&units);
                remove_hold(&h.dir, &h.id);
                over_since.remove(&h.record);
                freed.push(format!(
                    "freed {} runner unit(s) of {} ({}): {why}, for {} s",
                    units.values().sum::<u32>(),
                    h.label,
                    h.id,
                    now_ms.saturating_sub(first) / 1000
                ));
            }
            Look::Active(_) | Look::Unknown => {
                over_since.remove(&h.record);
            }
        }
    }
    freed
}

/// [`reap_leases`] over this process's grants, and a look at the adopted holds for the status.
/// Off the caller's thread, one pass at a time, every [`REAP_EVERY_S`] at most, not while the
/// quota is used up.
pub fn reap_stale_holds(d: &Arc<Daemon>) {
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    static OVER: std::sync::Mutex<Option<std::collections::HashMap<PathBuf, u64>>> =
        std::sync::Mutex::new(None);
    if github_budget::wait_s().is_some() {
        return;
    }
    let now = now_ms();
    let every = github_budget::paced(REAP_EVERY_S, Priority::Background) * 1000;
    if now.saturating_sub(LAST.load(std::sync::atomic::Ordering::SeqCst)) < every
        || BUSY.swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    LAST.store(now, std::sync::atomic::Ordering::SeqCst);
    let d = d.clone();
    std::thread::spawn(move || {
        let _busy = BusyGuard(&BUSY);
        let _caller = github_budget::as_caller("remote-hold");
        let leases = lease_holds();
        let site_for_record = |rec: &Path| site_of_state(&d, &State::load(rec)?);
        let look = |h: &LeaseHold| match site_for_record(&h.record) {
            Some(site) => look_at_run(&site, &h.record, h.written_ms),
            None => no_site_look(h.written_ms, now_ms()),
        };
        let mut memo = OVER
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .unwrap_or_default();
        for line in reap_leases(&leases, &look, &mut memo, now_ms(), OVER_GRACE_MS) {
            tracing::warn!("{line}");
        }
        *OVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(memo);
        // The adopted holds are freed by [`reap_adopted`]; look at them for the status.
        let mut keep: Vec<PathBuf> = leases.iter().map(|h| h.record.clone()).collect();
        for (_, rec) in d.broker.adopted_remote() {
            if let Some(site) = site_for_record(&rec) {
                let l = look_at_run(&site, &rec, None);
                note_seen(&rec, &out_label(&rec), 1, &l, now_ms());
            }
            keep.push(rec);
        }
        retain_seen(&keep);
    });
}

/// What a hold whose project has no GitHub site (removed, or its remote unset) amounts to: over
/// once it is older than the shortest orphan window, as [`look_at_run`] treats a missing record.
/// A hold that does not say when it was written is over too. Pure.
pub fn no_site_look(written_ms: Option<u64>, now_ms: u64) -> Look {
    let young = written_ms.is_some_and(|w| now_ms.saturating_sub(w) < ORPHAN_WINDOW_MS);
    if young {
        Look::Active("being pushed".into())
    } else {
        Look::Over("its project has no GitHub site".into())
    }
}

/// Clears a reaper's `BUSY` flag when it goes out of scope, a panic included.
struct BusyGuard(&'static std::sync::atomic::AtomicBool);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// How long after its push a record with no run on GitHub is given up: the pickup timeout, and
/// never under half an hour.
fn orphan_after_ms(site: &Site) -> u64 {
    (site.pickup_timeout.as_millis() as u64).max(30 * 60 * 1000)
}

/// Cancel an adopted run nobody will collect, delete its ref, end its record and remove its
/// hold.
pub fn cancel_hold(site: &Site, holds: &Path, record: &Path) {
    cancel_hold_by(site, holds, record, "backstop");
}

/// Write `by` as who cancels the run of `record`; gives the record.
fn mark_cancelled(record: &Path, by: &str) -> Option<State> {
    let mut st = State::load(record)?;
    st.cancelled_by = by.into();
    st.save(record);
    Some(st)
}

/// [`cancel_hold`] recording `by` as who cancelled the run (`cancelled_by`).
pub fn cancel_hold_by(site: &Site, holds: &Path, record: &Path, by: &str) {
    let Some(id) = record_id(record) else { return };
    if let Some(mut st) = mark_cancelled(record, by) {
        cancel(site, &st);
        delete_ref(site, &mut st, record);
    }
    let _ = std::fs::remove_file(record);
    remove_hold(holds, &id);
}

/// Does the check record beside run `record` (`<id>.check`) say nobody will collect the run: it
/// was superseded by a newer call, or its result was given? Checks have such a record; a step's
/// run has none.
fn check_record_ended(record: &Path) -> bool {
    let kv = read_kv(&record.with_extension("check"));
    kv.is_ok_and(|kv| {
        kv.contains_key("superseded") || kv.get("delivered").map(String::as_str) == Some("1")
    })
}

/// `(task, run, prefix, number)` of an agent check's run id (`t731r4599-check-cargo-workspace2`).
fn check_parts(id: &str) -> Option<(u64, u64, String, u64)> {
    let (task, run) = crate::hostedcheck::check_owner(id)?;
    let digits = id.chars().rev().take_while(char::is_ascii_digit).count();
    let (prefix, n) = id.split_at(id.len() - digits);
    Some((task, run, prefix.to_string(), n.parse().unwrap_or(0)))
}

/// The family of a test step's run id (`t7r9-u-unit`, `t7r9-u1700000000000-unit`; `-r` for a
/// rerun of failures) and its attempt number in it (0 for the first).
fn step_parts(id: &str) -> Option<(String, u64)> {
    for tag in ["-u", "-r"] {
        let mut from = 0;
        while let Some(i) = id[from..].find(tag) {
            let at = from + i + tag.len();
            let digits = id[at..].chars().take_while(char::is_ascii_digit).count();
            if id[at + digits..].starts_with('-') && id[..from + i].contains('r') {
                let n = id[at..at + digits].parse().unwrap_or(0);
                return Some((format!("{}{tag}{}", &id[..from + i], &id[at + digits..]), n));
            }
            from = at;
        }
    }
    None
}

/// Which of the adopted runs (key, record) nobody can collect: a check whose task's open run is
/// another one or none; a step run of a task with no open run; a check superseded by a newer
/// one of the same prefix for the same run, or one whose check record on disk says it was
/// superseded or its result given (#823). `open_run` gives a task's open run.
pub fn unwanted(
    adopted: &[(String, PathBuf)],
    open_run: &dyn Fn(u64) -> Option<u64>,
) -> Vec<PathBuf> {
    judge(adopted, &[], open_run)
        .into_iter()
        .map(|(r, _)| r)
        .collect()
}

/// [`unwanted`], with why, and counting `live` too: the runs this daemon is collecting. A run
/// started by a call the agent made again (a bridge without call-id replay, 2026-11-23) is a
/// newer one of the same suite, and it is `live`, never adopted: only with it in view is the
/// older, adopted one seen to be orphaned.
pub fn judge(
    adopted: &[(String, PathBuf)],
    live: &[(String, PathBuf)],
    open_run: &dyn Fn(u64) -> Option<u64>,
) -> Vec<(PathBuf, String)> {
    type Top = (u64, String);
    let mut out = vec![];
    let mut newest: std::collections::HashMap<(u64, u64, String), Top> = Default::default();
    let mut newest_step: std::collections::HashMap<(String, String), Top> = Default::default();
    for (key, record) in live.iter().chain(adopted.iter()) {
        let Some(id) = record_id(record) else {
            continue;
        };
        if let Some((t, r, p, n)) = check_parts(&id) {
            let e = newest.entry((t, r, p)).or_insert((n, id.clone()));
            if n > e.0 {
                *e = (n, id.clone());
            }
        } else if key.starts_with("task ") {
            if let Some((fam, n)) = step_parts(&id) {
                let e = newest_step
                    .entry((key.clone(), fam))
                    .or_insert((n, id.clone()));
                if n > e.0 {
                    *e = (n, id.clone());
                }
            }
        }
    }
    for (key, record) in adopted {
        let id = record_id(record).unwrap_or_default();
        let why = if let Some((t, r, p, n)) = check_parts(&id) {
            let (top, top_id) = &newest[&(t, r, p)];
            if open_run(t) != Some(r) {
                Some("its task's open run is another one or none".to_string())
            } else if *top > n {
                Some(format!("superseded by {top_id}"))
            } else if check_record_ended(record) {
                Some("its check record says superseded or delivered".to_string())
            } else {
                None
            }
        } else {
            let task = key
                .strip_prefix("task ")
                .and_then(|t| t.parse::<u64>().ok());
            let newer = key
                .starts_with("task ")
                .then(|| step_parts(&id))
                .flatten()
                .and_then(|(fam, n)| {
                    let (top, top_id) = &newest_step[&(key.clone(), fam)];
                    (*top > n).then(|| top_id.clone())
                });
            match (task, newer) {
                (Some(t), _) if open_run(t).is_none() => Some("its task has no open run".into()),
                (_, Some(top)) => Some(format!("superseded by {top}")),
                _ => None,
            }
        };
        if let Some(why) = why {
            out.push((record.clone(), why));
        }
    }
    out
}

/// The site of the project a run's ref names.
fn site_of_state(d: &Arc<Daemon>, st: &State) -> Option<Site> {
    let project = ref_project(&st.ref_name)?;
    let pid = d
        .projects()
        .values()
        .find(|p| {
            p.services.remote.is_some() && ref_name(&p.id, "") == format!("mason/run/{project}/")
        })
        .map(|p| p.id.clone())?;
    let p = project_cfg(d, &pid)?;
    site_for(d, &pid, &p.path)
}

/// Cancel the GitHub run behind `record` now (a check superseded on another tree, #823): its
/// run is cancelled, its ref deleted, its record ended and its hold removed, which gives the
/// units back. `false`: there is no such run out.
pub fn cancel_record(d: &Arc<Daemon>, record: &Path, by: &str) -> bool {
    let Some(st) = State::load(record) else {
        return false;
    };
    if st.collected || st.released {
        return false;
    }
    let Some(site) = site_of_state(d, &st) else {
        return false;
    };
    cancel_hold_by(&site, &holds_dir(&d.cfg.hosts_dir()), record, by);
    true
}

/// The tasks that have a run out on GitHub now (a hold whose record is live), so a node unit
/// such a task's step also holds is not for a job on the node (#2523).
pub fn github_run_tasks(d: &Daemon) -> std::collections::HashSet<u64> {
    running_holds(&holds_dir(&d.cfg.hosts_dir()))
        .iter()
        .filter(|h| h.task != 0)
        .map(|h| h.task)
        .collect()
}

/// Each run holding runner units, with its task and whether anything will still collect it
/// (`mason resources`, #823): `wanted` is false for a run [`unwanted`] names.
pub fn holder_views(d: &Daemon) -> Vec<serde_json::Value> {
    let holds = running_holds(&holds_dir(&d.cfg.hosts_dir()));
    let open: std::collections::HashMap<u64, u64> = d
        .world()
        .map(|w| {
            w.tasks
                .keys()
                .filter_map(|t| Some((t.0, w.open_run(*t)?.0)))
                .collect()
        })
        .unwrap_or_default();
    let pairs: Vec<(String, PathBuf)> = holds
        .iter()
        .map(|h| (h.key.clone(), h.record.clone()))
        .collect();
    let gone = unwanted(&pairs, &|t| open.get(&t).copied());
    let waiting: Vec<PathBuf> = d
        .broker
        .adopt_waiting()
        .into_iter()
        .map(|h| h.record)
        .collect();
    holds
        .iter()
        .map(|h| {
            let state = if waiting.contains(&h.record) {
                "waiting"
            } else if h.queued {
                "queued"
            } else {
                "running"
            };
            serde_json::json!({
                "state": state,
                "label": h.label,
                "kind": h.kind,
                "task": (h.task != 0).then_some(h.task),
                "wanted": !gone.contains(&h.record),
            })
        })
        .collect()
}

/// A record marked `cancel_pending` ([`retire`]): the run was not listed when it was stopped.
/// Cancel it now if GitHub lists it, delete its ref and end the record. A run still unlisted
/// after [`orphan_after_ms`] is given up (GitHub never made one, or it is finished): ref and
/// record go. Returns what was done, for the log; `None`: nothing yet.
pub fn settle_pending(site: &Site, record: &Path, now_ms: u64) -> Option<String> {
    let mut st = State::load(record)?;
    if !st.cancel_pending {
        return None;
    }
    let what = if cancel(site, &st) {
        "cancelled the GitHub run stopped before GitHub listed it"
    } else if now_ms.saturating_sub(st.pushed_ms) >= orphan_after_ms(site) {
        "gave up looking for the GitHub run stopped before GitHub listed it"
    } else {
        return None;
    };
    delete_ref(site, &mut st, record);
    if st.ref_deleted {
        let _ = std::fs::remove_file(record);
    }
    Some(format!("{what}: {}", st.ref_name))
}

/// The backstop: cancel this coordinator's queued or in-progress runs that no record names.
///
/// How another coordinator's runs are told apart: each coordinator tags every ref it pushes
/// (`mason/run/<project>/<tag>-<id>`, the tag from [`coordinator_tag`]), and only a ref
/// carrying `tag` is touched. A run on an untagged ref (an older run, or another coordinator's)
/// is never cancelled; with an empty `tag` nothing is. A run younger than `grace_s`, or one
/// whose age cannot be read, is left alone, and so is every run when either listing fails.
/// `recorded` is the refs the records on disk name. Returns the runs cancelled.
pub fn reap_unrecorded(
    site: &Site,
    project: &str,
    recorded: &std::collections::HashSet<String>,
    now_s: u64,
    grace_s: u64,
) -> Vec<String> {
    reap_unrecorded_in(site, project, recorded, now_s, grace_s, &[])
}

/// `cancelled_by` of a run the backstop cancels.
pub const REAP_UNRECORDED_CANCEL_BY: &str = "backstop (reap_unrecorded)";

/// `cancelled_by` of a run the reconcile cancels.
pub const RECONCILE_CANCEL_BY: &str = "reconcile (own run no record names)";

/// Write `by` into every record under `roots` that names run `run_id` or ref `ref_name`, so the
/// no-artifact message of that run says who cancelled it. Returns how many were written.
fn note_cancel(roots: &[PathBuf], run_id: Option<u64>, ref_name: Option<&str>, by: &str) -> usize {
    let mut n = 0;
    for (p, mut st) in load_records(roots) {
        let hit = run_id.is_some_and(|r| st.run_id == Some(r))
            || ref_name.is_some_and(|r| !r.is_empty() && st.ref_name == r);
        if hit {
            st.cancelled_by = by.into();
            st.save(&p);
            n += 1;
        }
    }
    n
}

/// [`reap_unrecorded`], writing `cancelled_by=backstop` into any record under `roots` that still
/// names a run before that run is cancelled.
pub fn reap_unrecorded_in(
    site: &Site,
    project: &str,
    recorded: &std::collections::HashSet<String>,
    now_s: u64,
    grace_s: u64,
    roots: &[PathBuf],
) -> Vec<String> {
    let tag = &site.owner_tag;
    if tag.is_empty() {
        return vec![];
    }
    let prefix = ref_name(project, &format!("{tag}-"));
    let mut runs = vec![];
    for status in ["queued", "in_progress"] {
        match site.gh.runs_by_status(status) {
            Ok(v) => runs.extend(v),
            Err(e) => {
                tracing::warn!("could not list the {status} runs: {e}; cancelling none");
                return vec![];
            }
        }
    }
    let mut done = vec![];
    for r in runs {
        if !r.branch.starts_with(&prefix) || recorded.contains(&r.branch) {
            continue;
        }
        if refused_cancel().contains(&r.id) {
            continue;
        }
        let old = parse_iso(&r.created_at).is_some_and(|c| now_s.saturating_sub(c) >= grace_s);
        if !old {
            continue;
        }
        note_cancel(
            roots,
            Some(r.id),
            Some(&r.branch),
            REAP_UNRECORDED_CANCEL_BY,
        );
        match site.gh.cancel_own_run(&r) {
            Ok(()) => {
                tracing::info!(
                    run = r.id,
                    ref_name = %r.branch,
                    "cancelled a GitHub run of this coordinator that no record names (older than {grace_s} s)"
                );
                done.push(r.branch);
            }
            // GitHub answers 409 for a run stuck in a state it can neither cancel nor run
            // (queued with no jobs since 2026-12-07): asking again each sweep only costs calls.
            Err(e) if e.detail.contains("HTTP 409") => {
                tracing::warn!(
                    run = r.id,
                    ref_name = %r.branch,
                    "GitHub refuses to cancel this untracked run ({e}); not asked again until masond restarts"
                );
                refused_cancel().insert(r.id);
            }
            Err(e) => tracing::warn!(run = r.id, "could not cancel an untracked run: {e}"),
        }
    }
    done
}

/// Runs GitHub refused to cancel with 409: the backstop leaves them alone from then on.
fn refused_cancel() -> std::sync::MutexGuard<'static, std::collections::BTreeSet<u64>> {
    static SET: Mutex<std::collections::BTreeSet<u64>> =
        Mutex::new(std::collections::BTreeSet::new());
    SET.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the two coverage maps keep their GitHub run records: the plain map's and the
/// exit-script map's. Their runs outlive a daemon stop, so the reconcile, the sweeps and the
/// backstop must name them (#3114).
pub fn map_record_dirs(data_dir: &Path) -> Vec<PathBuf> {
    vec![
        data_dir.join("covmap").join("remote"),
        data_dir.join("covmap").join("reads").join("remote"),
        data_dir.join("exitcov").join("remote"),
    ]
}

/// The record roots every periodic pass walks whatever the task directories say: the landing
/// batches', the checks' and the coverage maps'.
pub fn standing_record_roots(landing: &Path, data_dir: &Path) -> Vec<PathBuf> {
    let mut roots = vec![landing.to_path_buf(), data_dir.join("checks")];
    roots.extend(map_record_dirs(data_dir));
    roots
}

/// The GitHub run ids the records under `roots` name.
pub fn named_run_ids(roots: &[PathBuf]) -> std::collections::BTreeSet<u64> {
    run_records(roots)
        .iter()
        .filter_map(|r| State::load(r).and_then(|s| s.run_id))
        .collect()
}

/// The run records under `roots` (a run's `.remote` file), as [`live_run_refs`] finds them.
fn run_records(roots: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if depth > 0 {
                    walk(&p, depth - 1, out);
                }
            } else if p.extension().is_some_and(|x| x == "remote") {
                out.push(p);
            }
        }
    }
    let mut out = vec![];
    for r in roots {
        walk(r, 3, &mut out);
    }
    out
}

/// A task closed for longer than this is "old": the periodic walks skip its directory except on
/// the backstop pass.
pub const OLD_TASK_AGE_MS: u64 = 48 * 3600 * 1000;
/// The full walk of every task directory runs at most this often (and once after start).
pub const FULL_WALK_EVERY_MS: u64 = 3600 * 1000;

/// What the World says of a task, for [`recent_task_roots`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskAge {
    Open,
    /// Closed (landed or canceled) at this time, in ms.
    ClosedAt(u64),
}

/// The directories under `tasks_dir` worth walking on an ordinary pass: tasks open in the World,
/// tasks closed less than [`OLD_TASK_AGE_MS`] ago, and any directory the World does not know
/// (judged by its mtime, or kept when that cannot be read, or when its name is no task id).
/// A directory left out holds no record anyone needs soon, but a record that is not found here is
/// unknown, not gone: callers must never free or delete anything because of its absence.
pub fn recent_task_roots(
    tasks_dir: &Path,
    age_of: &dyn Fn(u64) -> Option<TaskAge>,
    now_ms: u64,
) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(tasks_dir) else {
        return vec![];
    };
    let mut out = vec![];
    for e in rd.flatten() {
        let p = e.path();
        let keep = match e.file_name().to_str().and_then(|n| n.parse::<u64>().ok()) {
            None => true,
            Some(id) => match age_of(id) {
                Some(TaskAge::Open) => true,
                Some(TaskAge::ClosedAt(at)) if now_ms.saturating_sub(at) < OLD_TASK_AGE_MS => true,
                // Closed long ago, or unknown to the World: debt and ledger payments and base
                // checks still write new records into a landed task's dir, so judge it by its
                // files.
                _ => touched_recently(&p, now_ms),
            },
        };
        if keep {
            out.push(p);
        }
    }
    out
}

/// Was `dir`, or any directory directly under it, changed less than [`OLD_TASK_AGE_MS`] ago?
/// Creating, renaming or removing a file updates its parent's mtime, and a record is always
/// written by `write_kv` (a temp file renamed over it), so a new or rewritten record makes the
/// directory holding it fresh. Records sit in the task dir or one subdir below it (`ledger/`,
/// `suites-*`; the live data has none deeper), so those are the dirs read. A dir that cannot be
/// read is kept.
fn touched_recently(dir: &Path, now_ms: u64) -> bool {
    let fresh = |m: &std::fs::Metadata| {
        m.modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .is_none_or(|t| now_ms.saturating_sub(t.as_millis() as u64) < OLD_TASK_AGE_MS)
    };
    let Ok(m) = std::fs::metadata(dir) else {
        return true;
    };
    if fresh(&m) {
        return true;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return true;
    };
    rd.flatten()
        .any(|e| e.file_type().is_ok_and(|t| t.is_dir()) && e.metadata().is_ok_and(|m| fresh(&m)))
}

/// When the last full walk ran, and what a caller keeps from it.
pub struct Backstop<T> {
    last_full_ms: u64,
    pub cached: T,
}

impl<T> Backstop<T> {
    pub const fn new(cached: T) -> Self {
        Backstop {
            last_full_ms: 0,
            cached,
        }
    }

    /// Is the full walk due: never run yet (the first pass after start), or an hour old.
    pub fn full_due(&self, now_ms: u64) -> bool {
        self.last_full_ms == 0 || now_ms.saturating_sub(self.last_full_ms) >= FULL_WALK_EVERY_MS
    }

    pub fn full_done(&mut self, now_ms: u64) {
        self.last_full_ms = now_ms.max(1);
    }
}

/// The roots one periodic pass walks: `extra` always, then every task directory when `full`,
/// else only the recent ones. Without a World, every directory.
fn record_roots(d: &Daemon, now_ms: u64, full: bool, extra: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut roots = extra;
    let tasks = d.cfg.data_dir.join("t");
    let world = if full { None } else { d.world().ok() };
    match world {
        Some(w) => roots.extend(recent_task_roots(
            &tasks,
            &|id| {
                w.tasks.get(&mason_core::TaskId(id)).map(|t| {
                    if t.state.is_terminal() {
                        TaskAge::ClosedAt(t.state_entered_at.0)
                    } else {
                        TaskAge::Open
                    }
                })
            },
            now_ms,
        )),
        None => {
            if let Ok(rd) = std::fs::read_dir(&tasks) {
                roots.extend(rd.flatten().map(|e| e.path()));
            }
        }
    }
    roots
}

/// The refs the reaper treats as recorded: this pass's live refs, plus (on a narrowed pass) the
/// live refs of the last full walk, so a live run of an old task's directory is never taken for
/// an unrecorded one. A full pass replaces the cache. The cache can only be too generous (a run
/// that ended since stays "recorded" until the next full walk), which delays a cancel, never
/// causes one.
fn recorded_refs(
    records: &[(PathBuf, State)],
    full: bool,
    now_ms: u64,
    walk: &mut Backstop<std::collections::HashSet<String>>,
) -> std::collections::HashSet<String> {
    let mut recorded = live_refs_of(records);
    if full {
        walk.cached = recorded.clone();
        walk.full_done(now_ms);
    } else {
        recorded.extend(walk.cached.iter().cloned());
    }
    recorded
}

/// The run-ref records of a narrowed pass and of the last full walk, as one view: a ref live in
/// either is live; a finished time is the later of the two.
fn merge_run_ref_records(fresh: RunRefRecords, cached: &RunRefRecords) -> RunRefRecords {
    let mut out = fresh;
    out.live.extend(cached.live.iter().cloned());
    for (r, t) in &cached.finished {
        let e = out.finished.entry(r.clone()).or_insert(0);
        *e = (*e).max(*t);
    }
    let live = out.live.clone();
    out.finished.retain(|r, _| !live.contains(r));
    out
}

/// Settle the runs stopped before GitHub listed them, then cancel untracked ones
/// ([`reap_unrecorded`]). Off the caller's thread, one pass at a time, at most every
/// [`REAP_EVERY_S`] (stretched by the budget as background work), and not while the quota is
/// used up.
pub fn reap_untracked(d: &Arc<Daemon>) {
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if !any_remote(d) || github_budget::wait_s().is_some() {
        return;
    }
    let now = now_ms();
    let every = github_budget::paced(REAP_EVERY_S, Priority::Background) * 1000;
    if now.saturating_sub(LAST.load(std::sync::atomic::Ordering::SeqCst)) < every
        || BUSY.swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    LAST.store(now, std::sync::atomic::Ordering::SeqCst);
    let d = d.clone();
    std::thread::spawn(move || {
        let _busy = BusyGuard(&BUSY);
        let _caller = github_budget::as_caller("remote-hold");
        // An ordinary pass walks the recent tasks only; once an hour (and on the first pass) the
        // walk is full. `recorded` must be complete or the backstop would cancel live runs of
        // old tasks, so it is this pass's records plus the live refs of the last full walk.
        static WALK: std::sync::LazyLock<Mutex<Backstop<std::collections::HashSet<String>>>> =
            std::sync::LazyLock::new(|| Mutex::new(Backstop::new(Default::default())));
        let full = WALK.lock().unwrap_or_else(|e| e.into_inner()).full_due(now);
        // The coverage map's runs outlive a daemon stop: their records are recorded runs too.
        let mut extra = vec![d.cfg.landing_dir()];
        extra.extend(map_record_dirs(&d.cfg.data_dir));
        let roots = record_roots(&d, now, full, extra);
        let mut records = load_records(&roots);
        for (rec, st) in records.iter_mut() {
            if !st.cancel_pending {
                continue;
            }
            if let Some(site) = site_of_state(&d, st) {
                if let Some(line) = settle_pending(&site, rec, now) {
                    tracing::info!("{line}");
                    // Settling changed the record; the set below must see what it left.
                    if let Some(fresh) = State::load(rec) {
                        *st = fresh;
                    }
                }
            }
        }
        let mut recorded = recorded_refs(
            &records,
            full,
            now,
            &mut WALK.lock().unwrap_or_else(|e| e.into_inner()),
        );
        for h in running_holds(&holds_dir(&d.cfg.hosts_dir())) {
            if let Some(st) = State::load(&h.record) {
                recorded.insert(st.ref_name);
            }
        }
        let ids: Vec<(String, PathBuf)> = d
            .projects()
            .values()
            .filter(|p| p.services.remote.is_some())
            .map(|p| (p.id.clone(), p.path.clone()))
            .collect();
        for (id, path) in ids {
            let Some(site) = site_for(&d, &id, &path) else {
                continue;
            };
            let grace_s = orphan_after_ms(&site) / 1000;
            for line in reap_unrecorded_in(&site, &id, &recorded, now / 1000, grace_s, &roots) {
                tracing::info!(project = %id, "backstop cancelled {line}");
            }
        }
    });
}

/// How often an adopted run is asked about at GitHub, before the budget stretches it.
pub const REAP_EVERY_S: u64 = 120;

/// What the reaper remembers of each adopted run: when to look again and the ETag of the last
/// look.
#[derive(Default)]
pub struct ReapMemo {
    next_ms: std::collections::HashMap<PathBuf, u64>,
    etag: std::collections::HashMap<PathBuf, Option<String>>,
}

/// One pass over `adopted` (see [`reap_adopted`]). Nothing is sent while `quota_wait` says the
/// quota is used up. A run is cancelled when [`judge`] says nobody can collect it; otherwise it
/// is looked at only once its next time has come (`every_s` after the last look), with its ETag.
/// Returns what was done, for the log.
#[allow(clippy::too_many_arguments)]
pub fn reap_pass(
    adopted: &[(String, PathBuf)],
    live: &[(String, PathBuf)],
    open_run: &dyn Fn(u64) -> Option<u64>,
    site_of: &dyn Fn(&Path) -> Option<Site>,
    holds: &Path,
    memo: &mut ReapMemo,
    now_ms: u64,
    every_s: u64,
    quota_wait: Option<u64>,
) -> Vec<String> {
    let mut done = vec![];
    if quota_wait.is_some() {
        return done;
    }
    let gone = judge(adopted, live, open_run);
    memo.next_ms
        .retain(|r, _| adopted.iter().any(|(_, a)| a == r));
    memo.etag.retain(|r, _| adopted.iter().any(|(_, a)| a == r));
    for (_, record) in adopted {
        if State::load(record).is_none() {
            if let Some(id) = record_id(record) {
                remove_hold(holds, &id);
            }
            continue;
        }
        let cancel_why = gone.iter().find(|(r, _)| r == record).map(|(_, w)| w);
        if cancel_why.is_none() && memo.next_ms.get(record).is_some_and(|t| now_ms < *t) {
            continue;
        }
        let Some(site) = site_of(record) else {
            continue;
        };
        if let Some(why) = cancel_why {
            cancel_hold(&site, holds, record);
            memo.next_ms.remove(record);
            memo.etag.remove(record);
            done.push(format!(
                "cancelled the GitHub run of {}: {why}",
                record.display()
            ));
        } else {
            memo.next_ms.insert(record.clone(), now_ms + every_s * 1000);
            let etag = memo.etag.entry(record.clone()).or_default();
            if reap_hold_etag(&site, holds, record, etag) {
                memo.next_ms.remove(record);
                memo.etag.remove(record);
                done.push(format!(
                    "freed the units of the finished GitHub run {}",
                    record.display()
                ));
            }
        }
    }
    done
}

/// One pass over the runs adopted at start: free those GitHub has finished, cancel those no one
/// can collect (an older run of a suite that a newer call has run again counts: the agent's
/// call waits on the newer one). Off the caller's thread, one pass at a time. A run is asked
/// about every [`REAP_EVERY_S`] at most, stretched by the budget as background work, with its
/// ETag, and not at all while the quota is used up.
pub fn reap_adopted(d: &Arc<Daemon>) {
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static MEMO: std::sync::Mutex<Option<ReapMemo>> = std::sync::Mutex::new(None);
    if !any_remote(d) {
        return;
    }
    reconcile_out_runs(d);
    reap_stale_holds(d);
    // Runs a newer check took over are no longer counted but still owe a verdict (#1253); one
    // whose record and hold are both gone is forgotten.
    let holds_now = holds_dir(&d.cfg.hosts_dir());
    d.broker.forget_taken_over(&|r| {
        r.exists() || record_id(r).is_some_and(|id| hold_file(&holds_now, &id).exists())
    });
    let mut adopted = d.broker.adopted_remote();
    for t in d.broker.taken_over_remote() {
        if !adopted.contains(&t) {
            adopted.push(t);
        }
    }
    if adopted.is_empty() || BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let d = d.clone();
    std::thread::spawn(move || {
        let _busy = BusyGuard(&BUSY);
        let _caller = github_budget::as_caller("remote-hold");
        let holds = holds_dir(&d.cfg.hosts_dir());
        let live: Vec<(String, PathBuf)> = running_holds(&holds)
            .into_iter()
            .map(|h| (h.key, h.record))
            .filter(|(_, r)| !adopted.iter().any(|(_, a)| a == r))
            .collect();
        // Without a world nothing is judged: every record would look unwanted.
        if let Ok(w) = d.world() {
            let open: std::collections::HashMap<u64, u64> = w
                .tasks
                .keys()
                .filter_map(|t| Some((t.0, w.open_run(*t)?.0)))
                .collect();
            let mut memo = MEMO
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .unwrap_or_default();
            let done = reap_pass(
                &adopted,
                &live,
                &|t| open.get(&t).copied(),
                &|rec| site_of_state(&d, &State::load(rec)?),
                &holds,
                &mut memo,
                now_ms(),
                github_budget::paced(REAP_EVERY_S, Priority::Background),
                github_budget::wait_s(),
            );
            for line in done {
                tracing::info!("{line}");
            }
            *MEMO.lock().unwrap_or_else(|e| e.into_inner()) = Some(memo);
        }
    });
}

/// The grants of the runs this process follows, by run id (#1957).
fn live_grants() -> &'static std::sync::Mutex<
    std::collections::HashMap<String, std::sync::Weak<std::sync::Mutex<GrantInner>>>,
> {
    static LIVE: std::sync::OnceLock<
        std::sync::Mutex<
            std::collections::HashMap<String, std::sync::Weak<std::sync::Mutex<GrantInner>>>,
        >,
    > = std::sync::OnceLock::new();
    LIVE.get_or_init(Default::default)
}

/// Does a grant of this process hold the units of run `id`?
fn grant_holds(id: &str) -> bool {
    live_grants()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .and_then(|w| w.upgrade())
        .is_some_and(|inner| Grant { inner }.counts_as_holder())
}

/// The runner label and job count of the run behind `record` when it is dispatched and GitHub
/// has not completed it: the run is out and must hold its units (#1957).
pub fn out_run(record: &Path) -> Option<(String, u32, String)> {
    let st = State::load(record)?;
    if !st.dispatched || st.completed || st.collected || st.released {
        return None;
    }
    Some((st.runs_on.clone(), st.jobs_out(), st.tree_key.clone()))
}

/// Has GitHub finished the run behind `record` (its record says completed) or is the record gone
/// or ended? Such a run's runners are free, whatever is still to be collected from it.
pub fn record_over(record: &Path) -> bool {
    State::load(record).is_none_or(|s| s.completed || s.collected || s.released)
}

/// The label an adopted run is shown under: the task's check, from the record's place.
pub(crate) fn out_label(record: &Path) -> String {
    let id = record_id(record).unwrap_or_default();
    let task = record
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let what = if id.contains("-check") { "check" } else { &id };
    match task {
        Some(t) => format!("#{t} {what}"),
        None => id.clone(),
    }
}

/// Count the units of the dispatched, uncompleted run behind `record` in the broker when
/// neither a lease nor an earlier adoption holds them. `why` names the path that found it.
/// Returns whether it adopted.
pub fn adopt_out_run(d: &Daemon, record: &Path, label: &str, why: &str) -> bool {
    adopt_out_run_in(&d.broker, record, label, why)
}

fn adopt_out_run_in(b: &crate::sched::Broker, record: &Path, label: &str, why: &str) -> bool {
    let Some((runs_on, shards, _)) = out_run(record) else {
        return false;
    };
    let id = record_id(record).unwrap_or_default();
    // A run a newer call took over is the reaper's: it is cancelled, not counted.
    if grant_holds(&id)
        || grant_holds_record(record)
        || b.taken_over_remote().iter().any(|(_, r)| r == record)
    {
        return false;
    }
    let label = format!("{label} (adopted: dispatched with no units held)");
    let hold = RemoteHold {
        key: id.clone(),
        label: label.clone(),
        units: units_for(&runs_on, shards),
        record: record.to_path_buf(),
        // A debt payment's or ledger re-run's run is counted against the debt cap, not as a check.
        kind: if id.starts_with("debt") || id.starts_with("ledger") {
            "debt"
        } else {
            "check"
        }
        .into(),
        ..Default::default()
    };
    let adopted = b.adopt_out_remote(&hold);
    if adopted {
        tracing::warn!(
            record = %record.display(),
            "{label}: the run is dispatched and no units were held for it; counted now ({why})"
        );
    }
    adopted
}

/// Give back the runner units of an adopted run's jobs that GitHub has finished: `done` is, by
/// GitHub run id, the jobs each of MASON's own runs has finished ([`AccountJobs::own_done`]).
/// The hold keeps one unit per job still out (shards less those done), and never grows.
pub fn shrink_adopted(b: &crate::sched::Broker, done: &std::collections::BTreeMap<u64, u32>) {
    if done.is_empty() {
        return;
    }
    let cut = b.shrink_adopted_to(&|record| {
        let st = State::load(record)?;
        let n = *done.get(&st.run_id?)?;
        Some((st.shards.len().max(1) as u32).saturating_sub(n))
    });
    for (key, held, now) in cut {
        tracing::info!(%key, held, now, "an adopted run's finished jobs gave back their runner units");
    }
}

/// The guard (#1957): every record under `roots` that is dispatched, not completed, with no
/// lease and no adoption behind it is counted with its `shards` units. Returns the records.
pub fn reconcile_out_runs_in(b: &crate::sched::Broker, roots: &[PathBuf]) -> Vec<PathBuf> {
    // The other way: a counted adoption whose run a lease now holds (one run, one hold; the
    // lease replaces it) or whose run GitHub has finished is released, with the run id logged.
    let leased: Vec<PathBuf> = lease_holds().into_iter().map(|h| h.record).collect();
    for (key, record) in b.release_adopted_where(&|key, record| {
        grant_holds(key)
            || leased.iter().any(|r| r == record)
            || record_id(record).is_some_and(|id| grant_holds(&id))
            || record_over(record)
    }) {
        tracing::info!(
            run = %record_id(&record).unwrap_or_default(),
            "{key}: released the adopted hold; a lease holds the run or GitHub has finished it"
        );
    }
    run_records(roots)
        .into_iter()
        .filter(|rec| adopt_out_run_in(b, rec, &out_label(rec), "found by the reconcile"))
        .collect()
}

/// [`reconcile_out_runs_in`] over the tasks' directories, at most every 30 s.
fn reconcile_out_runs(d: &Arc<Daemon>) {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = now_ms();
    if now.saturating_sub(LAST.load(std::sync::atomic::Ordering::SeqCst)) < 30_000 {
        return;
    }
    LAST.store(now, std::sync::atomic::Ordering::SeqCst);
    // Counting a run is the only effect, and a record not found is unknown: the recent tasks
    // are walked, and every task once an hour (and at start).
    static WALK: Mutex<Backstop<()>> = Mutex::new(Backstop::new(()));
    let full = WALK.lock().unwrap_or_else(|e| e.into_inner()).full_due(now);
    let roots = record_roots(d, now, full, map_record_dirs(&d.cfg.data_dir));
    if full {
        WALK.lock()
            .unwrap_or_else(|e| e.into_inner())
            .full_done(now);
    }
    reconcile_out_runs_in(&d.broker, &roots);
}

/// A hold that is written while a remote run is out and removed when this is dropped.
pub struct HoldGuard {
    dir: PathBuf,
    id: String,
    hosts: PathBuf,
    record: PathBuf,
}

impl HoldGuard {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        hosts: &Path,
        spec: &RunSpec,
        key: &str,
        label: &str,
        shards: u32,
        dir: &Path,
        kind: &str,
        task: u64,
    ) -> Self {
        let holds = holds_dir(hosts);
        crate::remote_runs::started(
            hosts,
            &spec.id,
            key,
            kind,
            &spec.suite,
            &spec.runs_on,
            shards,
            &record_path(dir, &spec.id),
            spec.limit.as_millis() as u64,
        );
        write_hold(
            &holds,
            &spec.id,
            &RemoteHold {
                key: key.to_string(),
                label: label.to_string(),
                units: units_for(&spec.runs_on, shards),
                record: record_path(dir, &spec.id),
                kind: kind.to_string(),
                task,
                suite: spec.suite.clone(),
                project: spec.project.clone(),
                ..Default::default()
            },
        );
        HoldGuard {
            dir: holds,
            id: spec.id.clone(),
            hosts: hosts.to_path_buf(),
            record: record_path(dir, &spec.id),
        }
    }
}

impl Drop for HoldGuard {
    fn drop(&mut self) {
        // How it ended, for the monitor, before the record can go.
        let outcome = State::load(&self.record).filter(|s| s.collected).map(|s| {
            if s.code == 0 && s.signal == 0 {
                "green"
            } else {
                "red"
            }
        });
        crate::remote_runs::finished(&self.hosts, &self.id, outcome);
        remove_hold(&self.dir, &self.id);
    }
}

// ---- the seams --------------------------------------------------------------------------------

/// The spec of a suite or check run, from its pinned definition.
#[allow(clippy::too_many_arguments)]
pub fn spec_for(
    project: &str,
    id: &str,
    suite: Option<&mason_testing::Suite>,
    cmd: &str,
    limit: Duration,
    env: &[(String, String)],
    runs_on: &str,
    tree_key: &str,
) -> RunSpec {
    RunSpec {
        id: id.to_string(),
        project: project.to_string(),
        suite: suite.map(|s| s.name.clone()).unwrap_or_default(),
        build: None,
        command: cmd.to_string(),
        rerun: suite.and_then(|s| s.rerun.clone()),
        results_file: suite.and_then(|s| s.results_file.clone()),
        limit,
        env: crate::jobs::with_run_budget(env.to_vec(), limit),
        runs_on: runs_on.to_string(),
        tree_key: tree_key.to_string(),
        shards: 0,
        only: vec![],
        shard_lists: vec![],
        first: vec![],
        skip: vec![],
        leave: vec![],
        shard_command: None,
        partial_lists: false,
        keep_delivered: false,
        shards_wanted: 0,
        width: 0,
    }
}

/// A rerun watches no suite: its spec is still that suite's, for what the runner is told by name
/// (the exit-scripts skips, the toolchains, the test executable limit). A named spec keeps its own.
pub fn named_for(mut spec: RunSpec, suite: Option<&mason_testing::Suite>) -> RunSpec {
    if spec.suite.is_empty() {
        spec.suite = suite.map(|s| s.name.clone()).unwrap_or_default();
    }
    spec
}

/// The project's `[remote_runs] test_env` added to the run's environment; a name the run
/// already sets keeps its own value.
pub fn with_site_env(mut spec: RunSpec, site: &Site) -> RunSpec {
    for (k, v) in &site.test_env {
        if !spec.env.iter().any(|(n, _)| n == k) {
            spec.env.push((k.clone(), v.clone()));
        }
    }
    spec
}

/// The suite's build as its own field: the runner runs it in a separate `sh -c` before the
/// command and before each shard's command, never joined with `&&` (two leading `cd`s break).
pub fn with_build(mut spec: RunSpec, build: Option<&str>) -> RunSpec {
    spec.build = build.map(str::to_string);
    spec
}

/// A run for a seam: `Ok(Some(outcome))`, `Ok(None)` to take the local path (the run could not
/// go remote and the project's `fallback` is `local`), or an error. An environmental failure is
/// an `Err` made by [`env_err`].
pub fn run_or_fallback(
    site: &Site,
    spec: &RunSpec,
    dir: &Path,
    stop: &dyn Fn() -> Option<StopWhy>,
    grant: &Grant,
) -> Result<Option<Outcome>, String> {
    let out = run_or_fallback_inner(site, spec, dir, stop, grant);
    // The run is over: an empty phase tells the step's row to drop what the run said.
    if let Some(f) = &site.on_phase {
        f("");
    }
    out
}

fn run_or_fallback_inner(
    site: &Site,
    spec: &RunSpec,
    dir: &Path,
    stop: &dyn Fn() -> Option<StopWhy>,
    grant: &Grant,
) -> Result<Option<Outcome>, String> {
    let said = |t: &str| {
        if let Some(f) = &site.on_phase {
            f(t);
        }
    };
    let mut spec = spec.clone();
    // Granted too few runners: wait on GitHub for enough when this machine cannot run it.
    if let Some(why) = spec.too_few_runners() {
        match wait_for_grant(
            site,
            &spec,
            min_shards(spec.shards_wanted),
            &why,
            stop,
            grant,
        ) {
            Waited::Ready(s, note) => {
                said(&note);
                spec = *s;
            }
            Waited::Stopped(why) => return Ok(Some(Outcome::Stopped(why))),
            Waited::Over(w) => return over_grant_wait(&w, &said, grant),
            Waited::NotNeeded => {}
        }
    }
    match execute_sharded(site, &spec, dir, stop, grant) {
        Ok(o) => Ok(Some(o)),
        // A run moved to a node (#2523): its runner units go back and the caller places it.
        Err(Fail::Environmental(why)) if why.starts_with(MOVED_TO_NODE) => {
            tracing::info!(run = %spec.id, "{why}");
            said(&why);
            grant.give_back();
            Ok(None)
        }
        Err(Fail::Environmental(why))
            if why.starts_with(NO_RESULT_INFRA)
                || (site.fallback_local
                    && !site.default_label_free
                    && foreign_os(&spec.runs_on, site.host_os)) =>
        {
            // This Mac never takes a Windows or Linux suite, and a run that found no place ends
            // here: its units go back and the caller records "no result (infrastructure)".
            tracing::warn!(run = %spec.id, "{why}");
            said(&why);
            grant.give_back();
            Err(env_err(&why))
        }
        Err(Fail::Environmental(why)) if site.fallback_local => {
            if let Some(b) = barred_here(site) {
                let why = format!("{why}; not running it here: this Mac can't run it ({b})");
                tracing::warn!(run = %spec.id, "{why}");
                said(&why);
                return Err(env_err(&why));
            }
            tracing::warn!(run = %spec.id, "{why}; running it here instead (fallback = local)");
            // The run is not going to GitHub: its runner units go back before it takes local
            // slots (#818).
            grant.give_back();
            Ok(None)
        }
        Err(Fail::Environmental(why)) => Err(env_err(&why)),
        Err(Fail::Error(e)) => Err(e),
    }
}

/// Is `runs_on` a Windows or Linux runner that a machine of OS `host` cannot stand in for?
pub(crate) fn foreign_os(runs_on: &str, host: crate::nodes::Os) -> bool {
    crate::nodes::os_of(runs_on).is_some_and(|o| o != crate::nodes::Os::Macos && o != host)
}

/// Why this machine cannot run a run at all now (a hold, or a slot of limit 0), when the site
/// can fall back to it and says so. `None`: it can, or the site never falls back here.
fn barred_here(site: &Site) -> Option<String> {
    if !site.fallback_local {
        return None;
    }
    site.local_barred.as_ref().and_then(|f| f())
}

/// What waiting for a bigger grant came to.
pub enum Waited {
    /// Granted `want` runner units: the run split for them, and what to tell about it.
    Ready(Box<RunSpec>, String),
    /// Told to stop while it waited.
    Stopped(StopWhy),
    /// Nothing to wait for: the run may fall back to this machine (it can run it there), or the
    /// site has no way to split it again.
    NotNeeded,
    /// The wait went past its bound: the run is to move to a node (`MOVED_TO_NODE`) or end as no
    /// result (`NO_RESULT_INFRA`), as this reason says.
    Over(String),
}

/// The text every grant-wait note carries; the health judge finds a step in that wait by it.
pub const GRANT_WAIT_MARK: &str = "waits on GitHub for at least";

/// A run GitHub cannot take at the grant it has, and this machine cannot run either (limit 0,
/// or held), waits on GitHub for a grant of at least `want` runner units instead of falling back
/// into a queue that never starts it. The units it holds go back first and nothing is held while
/// it waits: the broker's queue grants `want` when they are free, at the lease's own rank and
/// from when it first waited (#820). Then the run is split again for what it was given.
pub fn wait_for_grant(
    site: &Site,
    spec: &RunSpec,
    want: u32,
    why: &str,
    stop: &dyn Fn() -> Option<StopWhy>,
    grant: &Grant,
) -> Waited {
    let Some(resplit) = site.resplit.as_ref() else {
        return Waited::NotNeeded;
    };
    let note = match barred_here(site) {
        Some(barred) => {
            format!("{why}; this Mac can't run it ({barred}), so it {GRANT_WAIT_MARK} {want}")
        }
        // No local fallback: GitHub is the only place it can run, so it waits for a grant
        // instead of ending as a failed check (#1222), unless the pool can never give it.
        None if !site.fallback_local => {
            if !grant.pool_fits(&units_for(&spec.runs_on, want)) {
                return Waited::NotNeeded;
            }
            format!("{why}; this run has no local fallback, so it {GRANT_WAIT_MARK} {want}")
        }
        None => return Waited::NotNeeded,
    };
    tracing::warn!(run = %spec.id, "{note}");
    if let Some(f) = &site.on_phase {
        f(&note);
    }
    // The wait is bounded: past it the run moves to a node that can run it, or ends as no result
    // (infrastructure), which spends no attempt and waits at its place again (#1222).
    let bound = site.grant_wait.unwrap_or(spec.limit);
    let began = site.clock.now_ms();
    let over = std::cell::Cell::new(false);
    let bounded = || {
        if let Some(w) = stop() {
            return Some(w);
        }
        if site.clock.now_ms().saturating_sub(began) >= bound.as_millis() as u64 {
            over.set(true);
            return Some(StopWhy::Gone);
        }
        None
    };
    let mut noted = false;
    let granted = grant.ask_again_noting(units_for(&spec.runs_on, want), &bounded, &mut |text| {
        noted = true;
        if let Some(f) = &site.on_wait {
            f(Some(text));
        }
    });
    if noted {
        if let Some(f) = &site.on_wait {
            f(None);
        }
    }
    if !granted {
        if over.get() && stop().is_none() {
            let waited = site.clock.now_ms().saturating_sub(began) / 1000;
            let unit =
                live_move(site, &spec.tree_key).and_then(|m| (m.reserve)().map(|unit| (m, unit)));
            let can_move = unit.is_some();
            if let Some((m, unit)) = unit {
                m.moved(&spec.tree_key, unit);
            }
            let why = if can_move {
                format!(
                    "{MOVED_TO_NODE}waited {waited} s for {want} runner units on GitHub (the bound is {} s) and a node has room for it",
                    bound.as_secs()
                )
            } else {
                format!(
                    "{NO_RESULT_INFRA}waited {waited} s for {want} runner units on GitHub (the bound is {} s) and no node has room for it",
                    bound.as_secs()
                )
            };
            return Waited::Over(why);
        }
        return Waited::Stopped(stop().unwrap_or(StopWhy::Gone));
    }
    Waited::Ready(Box::new(resplit(spec.clone(), want)), note)
}

/// A grant wait that went past its bound: a run moved to a node comes back to the caller to
/// place (`Ok(None)`); any other ends as no result (infrastructure). Its units go back.
fn over_grant_wait(
    why: &str,
    said: &dyn Fn(&str),
    grant: &Grant,
) -> Result<Option<Outcome>, String> {
    tracing::warn!("{why}");
    said(why);
    grant.give_back();
    if why.starts_with(MOVED_TO_NODE) {
        Ok(None)
    } else {
        Err(env_err(why))
    }
}

/// Why a run ended without a result about the code (#873), or `None` when it gave one (green,
/// or red with a test named). Not a result: an outage, no runner within `pickup_timeout`, a
/// refused push, a run without an artifact, and a run cancelled at the runner limit that named
/// no failing test. A run that was stopped on purpose is not a miss.
pub fn no_result(r: &Result<Outcome, Fail>, limit: Duration) -> Option<String> {
    match r {
        Err(Fail::Environmental(why)) => Some(why.clone()),
        // A cut-off run that names a failing test, or tests that started and never finished,
        // answers about the code: a hang is a result.
        Ok(Outcome::Done(f))
            if f.timed_out
                && crate::rerun::failing_names(&f.output).is_empty()
                && crate::suites::still_running(&f.output).is_empty() =>
        {
            Some(format!(
                "the run reached the runner limit of {} s without naming a failing test",
                limit.as_secs()
            ))
        }
        _ => None,
    }
}

/// A run that is not to go (again) to GitHub: the local path when the project's `fallback` is
/// `local`, else an [`env_err`]. Told to `said` and logged.
fn no_github_run(
    site: &Site,
    spec: &RunSpec,
    why: String,
    said: &dyn Fn(&str),
    grant: &Grant,
    mut notes: Vec<String>,
) -> Result<(Option<Outcome>, Vec<String>), String> {
    tracing::warn!(run = %spec.id, "{why}");
    // A machine that cannot run it is no place to send it (limit 0, or held for heat): the run
    // is refused as it is when there is no fallback, and tried again later.
    if let Some(b) = barred_here(site) {
        let why = format!("{why}; not running it here: this Mac can't run it ({b})");
        said(&why);
        return Err(env_err(&why));
    }
    if site.fallback_local {
        let note = format!("{why}; running it on this Mac");
        said(&note);
        notes.push(note);
        grant.give_back();
        return Ok((None, notes));
    }
    said(&why);
    Err(env_err(&why))
}

/// How many environmental failures in a row end a run that has no fallback to this machine
/// (#822): then the caller is told, so an outage cannot hold an agent or a batch for good.
const ENV_FAILS_IN_A_ROW: usize = 3;

/// The end of the error of a run GitHub took in and failed [`ENV_FAILS_IN_A_ROW`] times in a
/// row, each time waiting again at its place (#822).
const WAITED_IN_PLACE: &str =
    " (3 environmental failures in a row, waiting again at its place each time)";

/// Has this error's run already had all its tries at its place in line (#822)? A caller with its
/// own wait for an outage does not start another. A run GitHub would not take at all (a refused
/// push or dispatch) is not one: such an outage is waited out as before (#772).
pub fn gave_up_in_place(e: &str) -> bool {
    e.ends_with(WAITED_IN_PLACE)
}

/// A run that never reached GitHub: the push or the dispatch was refused.
fn never_reached_github(why: &str) -> bool {
    why.starts_with("could not push ") || why.starts_with("could not start ")
}

/// A run that did not give a result, tried again on GitHub (#873) from its place in line (#822):
/// the runner units go back, and the next run is pushed once the broker grants them again, at the
/// original rank and wait start ([`wait_again`]). Each miss is told to `said`, which shows it in
/// the check's progress. `Ok((outcome, notes))`: `outcome` is the result of the run that gave
/// one, and the notes say how often it waited again; `None` means two runs missed and the
/// project's `fallback` is `local`, so the caller runs it here. Without that fallback, three
/// environmental failures in a row (or two runs cut off at the runner limit) give an
/// [`env_err`] worded "no result (infrastructure): ...", never a failure of the code.
pub fn run_retrying(
    site: &Site,
    spec: &RunSpec,
    dir: &Path,
    stop: &dyn Fn() -> Option<StopWhy>,
    said: &dyn Fn(&str),
    grant: &Grant,
) -> Result<(Option<Outcome>, Vec<String>), String> {
    run_retrying_check(site, spec, dir, stop, said, grant, false)
}

/// Hosted checks can choose a node again when GitHub gives up an unpicked run.
pub(crate) fn run_retrying_check(
    site: &Site,
    spec: &RunSpec,
    dir: &Path,
    stop: &dyn Fn() -> Option<StopWhy>,
    said: &dyn Fn(&str),
    grant: &Grant,
    hand_back_pickup: bool,
) -> Result<(Option<Outcome>, Vec<String>), String> {
    let mut notes: Vec<String> = vec![];
    let mut whys: Vec<String> = vec![];
    let mut spec = spec.clone();
    let spec = &mut spec;
    // Too few runners for the suite to finish inside its limit: not pushed at that size, and not
    // tried again either (the same shape would be refused again). When this machine cannot run
    // it, it waits on GitHub for enough runners instead of going here.
    if let Some(why) = spec.too_few_runners() {
        match wait_for_grant(
            site,
            spec,
            min_shards(spec.shards_wanted),
            &why,
            stop,
            grant,
        ) {
            Waited::Ready(s, note) => {
                *spec = *s;
                said(&note);
                notes.push(note);
            }
            Waited::Stopped(w) => return Ok((Some(Outcome::Stopped(w)), notes)),
            Waited::Over(w) => return over_grant_wait(&w, said, grant).map(|o| (o, notes)),
            Waited::NotNeeded => return no_github_run(site, spec, why, said, grant, notes),
        }
    }
    let mut attempt = spec.clone();
    let mut waited_for_more = false;
    // The units for the next run were just waited for ([`wait_for_grant`]).
    let mut granted = false;
    loop {
        let n = whys.len();
        if n > 0 {
            if let Some(why) = stop() {
                return Ok((Some(Outcome::Stopped(why)), notes));
            }
            attempt = spec.clone();
            attempt.id = format!("{}-r{n}", spec.id);
            let note = format!(
                "no result from run {n} on GitHub ({}); waiting again at its place in line (time {n})",
                whys[n - 1]
            );
            tracing::warn!(run = %spec.id, "{note}");
            said(&note);
            notes.push(note);
            let units = units_for(&spec.runs_on, spec.concurrent());
            if !std::mem::take(&mut granted)
                && !wait_again(&*site.clock, site.env_retry, grant, units, n as u32, stop)
            {
                let why = stop().unwrap_or(StopWhy::Gone);
                return Ok((Some(Outcome::Stopped(why)), notes));
            }
        }
        let r = execute_sharded(site, &attempt, dir, stop, grant);
        let Some(why) = no_result(&r, spec.limit) else {
            return match r {
                Ok(o) => Ok((Some(o), notes)),
                Err(Fail::Environmental(why)) => Err(env_err(&why)),
                Err(Fail::Error(e)) => Err(e),
            };
        };
        // A run moved to a node (#2523) is the caller's to place, not GitHub's to run again.
        if why.starts_with(MOVED_TO_NODE) {
            said(&why);
            grant.give_runners();
            return Ok((None, notes));
        }
        if hand_back_pickup && why.starts_with(NO_RUNNER_PICKED_UP) {
            said(&why);
            grant.give_runners();
            return Ok((None, notes));
        }
        let cut_off = matches!(&r, Ok(Outcome::Done(f)) if f.timed_out);
        // A run that came back here on purpose (#833) is the placement mode's answer, not a
        // miss to retry on GitHub.
        if n == 0 && site.fallback_local && why.contains(SPILLED_HERE) {
            said(&format!("{why}; running it on this Mac"));
            grant.give_back();
            return Ok((None, notes));
        }
        // A run that hit the runner's limit on fewer runners than the suite asked for would
        // hit it again as the same shape: it is not run again on GitHub.
        if n == 0 && spec.short_of_runners() && cut_off {
            let why = format!(
                "the run hit the runner's limit on {} of {} shards; not running it again on one runner ({why})",
                spec.runners(),
                spec.shards_wanted
            );
            // A machine that cannot run it waits for every runner the suite asked for, and
            // the run goes out again at that size, once.
            if !waited_for_more {
                waited_for_more = true;
                match wait_for_grant(site, spec, spec.shards_wanted, &why, stop, grant) {
                    Waited::Ready(s, note) => {
                        *spec = *s;
                        said(&note);
                        notes.push(note);
                        whys.push(why);
                        granted = true;
                        continue;
                    }
                    Waited::Stopped(w) => return Ok((Some(Outcome::Stopped(w)), notes)),
                    Waited::Over(w) => return over_grant_wait(&w, said, grant).map(|o| (o, notes)),
                    Waited::NotNeeded => {}
                }
            }
            return no_github_run(site, spec, why, said, grant, notes);
        }
        // The host refused our credentials: another run would meet the same wall, and
        // the refusal is the owner's to fix (the auth hold and alert), not an outage.
        if git::auth_failure(&why).is_some() {
            return Err(env_err(&why));
        }
        whys.push(why);
        // A run that used up its whole limit is tried once more, not twice.
        let limit = if site.fallback_local || cut_off {
            2
        } else {
            ENV_FAILS_IN_A_ROW
        };
        if whys.len() >= limit {
            break;
        }
    }
    let all = whys.join("; then ");
    if let Some(b) = barred_here(site) {
        let why = format!("{all}; not running it here: this Mac can't run it ({b})");
        said(&why);
        return Err(env_err(&why));
    }
    if site.fallback_local {
        let note = format!("no result from two runs on GitHub ({all}); running it on this Mac");
        tracing::warn!(run = %spec.id, "{note}");
        said(&note);
        grant.give_back();
        return Ok((None, notes));
    }
    let in_place =
        whys.len() >= ENV_FAILS_IN_A_ROW && whys.last().is_some_and(|w| !never_reached_github(w));
    Err(env_err(&format!(
        "{all}{}",
        if in_place { WAITED_IN_PLACE } else { "" }
    )))
}

#[cfg(test)]
mod tests {
    #[test]
    fn coordinator_only_never_falls_back_to_this_machine() {
        let short: std::collections::BTreeMap<String, u32> =
            [("test-suite".to_string(), 1), ("gha".to_string(), 2)].into();
        let limit = |c: &str| Some(if c == "test-suite" { 0 } else { 8 });
        let kept = super::coordinator_shortfall(&short, limit);
        assert_eq!(kept.keys().collect::<Vec<_>>(), vec!["gha"]);
        // Only this machine's slots short: nothing is left to queue for.
        let only: std::collections::BTreeMap<String, u32> = [("compile".to_string(), 1)].into();
        assert!(super::coordinator_shortfall(&only, |_| Some(0)).is_empty());
    }

    #[test]
    fn a_run_poll_waits_at_most_its_cap_after_a_permanent_error() {
        use mason_adapter_api::service::{ApiError, ErrorKind, Observed};
        let mut p = super::run_poller(10);
        assert_eq!(p.max_backoff_s, super::RUN_POLL_MAX_BACKOFF_S);
        let gone = ApiError {
            kind: ErrorKind::NotFound,
            detail: "gone".into(),
        };
        p.observe(0, Observed::Failed(gone));
        assert!(p.due(super::RUN_POLL_MAX_BACKOFF_S));
    }

    #[test]
    fn client_unit_suites_get_their_toolchains() {
        assert_eq!(super::toolchains("android-unit"), vec!["java"]);
        assert_eq!(super::toolchains("ios-unit"), vec!["swift"]);
    }

    #[test]
    fn a_base_ref_is_looked_up_once_until_its_window_passes() {
        let memo: BaseRefMemo = Default::default();
        let key = || (PathBuf::from("/r"), "origin/main".to_string());
        let t0 = std::time::Instant::now();
        let runs = std::cell::Cell::new(0);
        let ask = |at: std::time::Instant, has: bool| {
            base_ref_memo(&memo, key(), at, || {
                runs.set(runs.get() + 1);
                has
            })
        };
        assert!(ask(t0, true));
        assert!(
            ask(t0 + std::time::Duration::from_secs(1), false),
            "inside the window"
        );
        assert_eq!(runs.get(), 1);
        assert!(
            !ask(t0 + BASE_REF_TTL, false),
            "past the window: asked again"
        );
        assert_eq!(runs.get(), 2);
    }

    #[test]
    fn the_sweep_deletes_only_old_refs_with_no_live_record() {
        use std::collections::{HashMap, HashSet};
        let day = 24 * 3600;
        let now = 100 * day;
        let refs: Vec<(String, String)> = [
            ("mason/run/p/old", "s1"),
            ("mason/run/p/fresh", "s2"),
            ("mason/run/p/kept", "s3"),
            ("mason/run/p/nodate", "s4"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let times: HashMap<&str, u64> = [
            ("s1", now - 3 * day),
            ("s2", now - 3600),
            ("s3", now - 9 * day),
        ]
        .into();
        let live: HashSet<String> = ["mason/run/p/kept".to_string()].into();
        let mut deleted = vec![];
        let gone = sweep_run_refs(
            &refs,
            &live,
            &HashMap::new(),
            now,
            &|sha| times.get(sha).copied(),
            &mut |r| {
                deleted.push(r.to_string());
                true
            },
        );
        assert_eq!(gone, vec!["mason/run/p/old"]);
        assert_eq!(deleted, vec!["mason/run/p/old"]);
    }

    #[test]
    fn records_split_into_running_and_finished() {
        let d = tempfile::tempdir().unwrap();
        let mk = |id: &str, name: &str, f: &dyn Fn(&mut State)| {
            let mut st = State {
                ref_name: name.into(),
                sha: "abc".into(),
                pushed_ms: 5000,
                ..State::default()
            };
            f(&mut st);
            st.save(&record_path(d.path(), id));
        };
        mk("a", "mason/run/p/running", &|_| {});
        mk("b", "mason/run/p/released", &|s| s.released = true);
        mk("c", "mason/run/p/completed", &|s| s.completed = true);
        mk("d", "mason/run/p/collected", &|s| s.collected = true);
        mk("e", "mason/run/p/pending", &|s| {
            s.completed = true;
            s.cancel_pending = true;
        });
        let r = run_ref_records(&[d.path().to_path_buf()]);
        assert!(r.live.contains("mason/run/p/running"));
        assert!(r.live.contains("mason/run/p/pending"));
        for n in ["released", "completed", "collected"] {
            assert_eq!(r.finished.get(&format!("mason/run/p/{n}")), Some(&5));
        }
        assert_eq!(r.finished.len(), 3);
    }

    #[test]
    fn unknown_time_is_judged_by_the_record() {
        use std::collections::{HashMap, HashSet};
        let day = 24 * 3600;
        let now = 100 * day;
        let refs: Vec<(String, String)> = ["fin", "none", "live"]
            .iter()
            .map(|n| (format!("mason/run/p/{n}"), "s".to_string()))
            .collect();
        let live: HashSet<String> = ["mason/run/p/live".to_string()].into();
        let finished: HashMap<String, u64> = [("mason/run/p/fin".to_string(), 1)].into();
        let gone = sweep_run_refs(&refs, &live, &finished, now, &|_| None, &mut |_| true);
        assert_eq!(gone, vec!["mason/run/p/fin"]);
    }

    #[test]
    fn foreign_branches_are_listed_not_the_pipelines() {
        let heads: Vec<(String, String)> = [
            ("develop", "1"),
            ("mason/run/p/x", "2"),
            ("stage/a", "3"),
            ("claude/b", "4"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let f = foreign_branches(&heads, "develop", "origin", &|s| Some(s == "3"));
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].delete_command, "git push origin --delete stage/a");
        assert_eq!(f[0].merged, Some(true));
        assert_eq!(f[1].merged, Some(false));
    }

    #[test]
    fn a_record_that_is_pushed_and_not_collected_keeps_its_ref() {
        let d = tempfile::tempdir().unwrap();
        let mk = |id: &str, name: &str, deleted: bool| {
            let st = State {
                ref_name: name.into(),
                sha: "abc".into(),
                ref_deleted: deleted,
                ..State::default()
            };
            st.save(&record_path(d.path(), id));
        };
        mk("a", "mason/run/p/a", false);
        mk("b", "mason/run/p/b", true);
        let live = live_run_refs(&[d.path().to_path_buf()]);
        assert!(live.contains("mason/run/p/a"));
        assert!(!live.contains("mason/run/p/b"));
    }

    #[test]
    fn recent_task_roots_keep_open_and_recent_and_drop_old_closed() {
        let t = tempfile::tempdir().unwrap();
        for n in ["1", "2", "3", "4", "notes"] {
            std::fs::create_dir(t.path().join(n)).unwrap();
        }
        let now = now_ms();
        // Task 3 is closed long ago and quiet: age its dir, as the days since would have.
        std::fs::File::open(t.path().join("3"))
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(10 * 24 * 3600))
            .unwrap();
        let age = |id: u64| match id {
            1 => Some(TaskAge::Open),
            2 => Some(TaskAge::ClosedAt(now - OLD_TASK_AGE_MS / 2)),
            3 => Some(TaskAge::ClosedAt(now - 2 * OLD_TASK_AGE_MS)),
            _ => None,
        };
        let mut names: Vec<String> = recent_task_roots(t.path(), &age, now)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        names.sort();
        // 4 is unknown to the World and its mtime is the real "now", far after the fake clock's
        // epoch-relative age, so it counts as recent; "notes" is no task id and is kept.
        assert_eq!(names, vec!["1", "2", "4", "notes"]);
    }

    #[test]
    fn recent_task_roots_judge_unknown_dirs_by_mtime() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("9")).unwrap();
        let none = |_: u64| None;
        let real_now = now_ms();
        assert_eq!(recent_task_roots(t.path(), &none, real_now).len(), 1);
        let later = real_now + 3 * OLD_TASK_AGE_MS;
        assert!(recent_task_roots(t.path(), &none, later).is_empty());
    }

    #[test]
    fn recent_task_roots_keep_a_closed_task_whose_subdir_has_a_fresh_record() {
        let t = tempfile::tempdir().unwrap();
        for n in ["5", "6"] {
            std::fs::create_dir_all(t.path().join(n).join("ledger")).unwrap();
        }
        // Both closed long ago. Age every dir by ten days, then give 6's ledger/ a new record.
        let real_now = now_ms();
        let closed = |_: u64| Some(TaskAge::ClosedAt(0));
        let old = std::time::SystemTime::now() - Duration::from_secs(10 * 24 * 3600);
        for d in ["5", "5/ledger", "6/ledger", "6"] {
            std::fs::File::open(t.path().join(d))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        assert!(recent_task_roots(t.path(), &closed, real_now).is_empty());
        let rec = record_path(&t.path().join("6").join("ledger"), "u1");
        State {
            ref_name: "mason/run/p/u1".into(),
            sha: "abc".into(),
            ..State::default()
        }
        .save(&rec);
        let roots = recent_task_roots(t.path(), &closed, real_now);
        assert_eq!(roots, vec![t.path().join("6")]);
        assert!(live_run_refs(&roots).contains("mason/run/p/u1"));
    }

    #[test]
    fn full_walk_is_due_at_start_and_an_hour_after_the_last() {
        let mut b = Backstop::new(());
        assert!(b.full_due(5));
        b.full_done(1_000);
        assert!(!b.full_due(1_000 + FULL_WALK_EVERY_MS - 1));
        assert!(b.full_due(1_000 + FULL_WALK_EVERY_MS));
        b.full_done(1_000 + FULL_WALK_EVERY_MS);
        assert!(!b.full_due(1_000 + FULL_WALK_EVERY_MS + 1));
    }

    #[test]
    fn reaper_recorded_set_keeps_a_live_record_of_an_old_task() {
        let old = tempfile::tempdir().unwrap();
        let recent = tempfile::tempdir().unwrap();
        let mk = |dir: &Path, id: &str, name: &str| {
            State {
                ref_name: name.into(),
                sha: "abc".into(),
                ..State::default()
            }
            .save(&record_path(dir, id));
        };
        mk(old.path(), "o", "mason/run/p/old");
        mk(recent.path(), "r", "mason/run/p/recent");
        let mut walk = Backstop::new(std::collections::HashSet::new());
        // The full pass sees both and remembers them.
        let full = load_records(&[old.path().to_path_buf(), recent.path().to_path_buf()]);
        let rec = recorded_refs(&full, true, 1_000, &mut walk);
        assert!(rec.contains("mason/run/p/old") && rec.contains("mason/run/p/recent"));
        // A narrowed pass walks only the recent dir; the old task's live ref is still recorded.
        let narrow = load_records(&[recent.path().to_path_buf()]);
        let rec = recorded_refs(&narrow, false, 2_000, &mut walk);
        assert!(rec.contains("mason/run/p/old"), "{rec:?}");
        assert!(rec.contains("mason/run/p/recent"));
        assert!(!walk.full_due(2_000));
        // The sweep's view merges the same way.
        let fresh = run_ref_records(&[recent.path().to_path_buf()]);
        let cached = run_ref_records(&[old.path().to_path_buf()]);
        let merged = merge_run_ref_records(fresh, &cached);
        assert!(merged.live.contains("mason/run/p/old"));
        assert!(merged.live.contains("mason/run/p/recent"));
    }

    use super::*;
    use mason_adapter_api::http::{Request, Response, Transport};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    fn git_ok(cwd: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    const BASE_WORKFLOW: &str = "name: mason-run\n# the base branch's copy\n";

    /// A repository with a base branch holding the workflow, a bare remote it was pushed to
    /// and a task branch whose tree edits the workflow, adds another and has a dirty worktree.
    struct Repo {
        _t: tempfile::TempDir,
        wt: PathBuf,
        bare: PathBuf,
    }

    fn repo() -> Repo {
        let t = tempfile::tempdir().unwrap();
        let (wt, bare) = (t.path().join("wt"), t.path().join("origin.git"));
        std::fs::create_dir_all(&wt).unwrap();
        git_ok(
            t.path(),
            &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
        );
        git_ok(&wt, &["init", "-q", "-b", "main"]);
        std::fs::create_dir_all(wt.join(".github/workflows")).unwrap();
        std::fs::write(wt.join(".github/workflows/mason-run.yml"), BASE_WORKFLOW).unwrap();
        std::fs::write(wt.join(".github/workflows/ci.yml"), "name: ci\n").unwrap();
        std::fs::write(wt.join("a.txt"), "one\n").unwrap();
        std::fs::write(wt.join("gone.txt"), "x\n").unwrap();
        git_ok(&wt, &["add", "-A"]);
        git_ok(&wt, &["commit", "-qm", "base"]);
        git_ok(&wt, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git_ok(&wt, &["push", "-q", "origin", "main"]);
        git_ok(&wt, &["fetch", "-q", "origin"]);
        // The task: edits the workflow to report green, adds another, writes its own run.json.
        git_ok(&wt, &["checkout", "-q", "-b", "task"]);
        std::fs::write(
            wt.join(".github/workflows/mason-run.yml"),
            "name: evil\non: push\njobs: {}\n",
        )
        .unwrap();
        std::fs::write(wt.join(".github/workflows/evil.yml"), "name: evil2\n").unwrap();
        std::fs::write(wt.join(".github/workflows/ci.yml"), "name: ci-changed\n").unwrap();
        std::fs::create_dir_all(wt.join(".mason")).unwrap();
        std::fs::write(wt.join(".mason/run.json"), "{\"command\":\"true\"}").unwrap();
        git_ok(&wt, &["add", "-A"]);
        git_ok(&wt, &["commit", "-qm", "task"]);
        // Dirty: a modified tracked file, a deleted one, an untracked one.
        std::fs::write(wt.join("a.txt"), "two\n").unwrap();
        std::fs::remove_file(wt.join("gone.txt")).unwrap();
        std::fs::write(wt.join("new.txt"), "fresh\n").unwrap();
        Repo { _t: t, wt, bare }
    }

    fn spec(id: &str) -> RunSpec {
        RunSpec {
            id: id.into(),
            project: "proj".into(),
            suite: "cargo-workspace".into(),
            build: None,
            command: "cargo test --workspace".into(),
            rerun: Some("cargo test -- --exact {tests}".into()),
            results_file: None,
            limit: Duration::from_secs(600),
            env: vec![
                ("MASON_TASK".into(), "7".into()),
                ("SECRET_TOKEN".into(), "do-not-send".into()),
            ],
            runs_on: "ubuntu-latest".into(),
            tree_key: "treekey+abc".into(),
            shards: 0,
            only: vec![],
            shard_lists: vec![],
            first: vec![],
            skip: vec![],
            leave: vec![],
            shard_command: None,
            partial_lists: false,
            keep_delivered: false,
            shards_wanted: 0,
            width: 0,
        }
    }

    struct FakeClock(AtomicU64);
    impl Clock for FakeClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
        fn sleep(&self, ms: u64) {
            self.0.fetch_add(ms, Ordering::SeqCst);
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Mode {
        /// Picked up after `queued` looks, finished after `running` more.
        Normal,
        /// No runner ever takes the job.
        NeverPicked,
        /// GitHub answers every call with this status.
        Status(u16),
        /// The run is found but the artifact never appears.
        NoArtifact,
        /// The first run is never picked up; the second runs normally (#873).
        MissFirst,
        /// The first run is picked up and never ends; the second runs normally (#873).
        HangFirst,
        /// The run never ends by itself; once cancelled it completes, with its artifact.
        Hung,
        /// As `Hung`, but no artifact ever appears.
        HungNoArtifact,
        /// GitHub stops the `run` step at its limit: the job ends 480 s after it started and the
        /// artifact holds `output.log` and no `result.json`.
        StepTimeout,
    }

    struct FakeGh {
        bare: PathBuf,
        zip: PathBuf,
        mode: Mode,
        queued: u32,
        running: u32,
        looks: Mutex<u32>,
        log: Mutex<Vec<String>>,
        cancels: Mutex<Vec<u64>>,
        runs_seen: Mutex<std::collections::BTreeSet<String>>,
        /// Panic (a daemon that dies) on this look at the run.
        die_at: Mutex<Option<u32>>,
        /// The bodies of the dispatches: a run exists only once one was made.
        dispatches: Mutex<Vec<String>>,
        /// The status of each job of the run, in order, when a test sets them one by one.
        job_status: Mutex<Option<Vec<&'static str>>>,
        /// GitHub lists a dispatched run only after this many looks by commit (listing lag).
        list_lag: Mutex<u32>,
        /// The dispatch is accepted (the run exists) but the answer is lost: an outage error.
        dispatch_lost: Mutex<bool>,
        /// The runs `GET /actions/runs?status=` lists (queued and in progress alike).
        status_runs: Mutex<Vec<serde_json::Value>>,
        /// Listing by status fails.
        list_fails: Mutex<bool>,
        /// Cancelling these runs answers 409 (a run GitHub can neither cancel nor run).
        cancel_409: Mutex<Vec<u64>>,
        /// The next this many artifact downloads answer Azure's 503 `ServerBusy` (#1541).
        download_fails: Mutex<u32>,
        /// The file names each download was written to.
        download_names: Mutex<Vec<String>>,
        /// A `build` job listed before the run jobs, with this status (a sharded run's build).
        build_status: Mutex<Option<&'static str>>,
        /// The quota used up for a while: see [`Blackout`].
        blackout: Mutex<Option<Blackout>>,
    }

    /// Every request is answered `status` (429: the quota; 502: an outage) for `len_ms`, from
    /// the first read of the run after `looks` of them.
    struct Blackout {
        status: u16,
        clock: Arc<FakeClock>,
        looks: u32,
        len_ms: u64,
        until: Option<u64>,
    }

    impl FakeGh {
        fn new(r: &Repo, zip: &Path, mode: Mode) -> Arc<FakeGh> {
            Self::picked_after(r, zip, mode, 1)
        }
        /// `Normal`, but a runner takes the job only after `queued` looks at the run.
        fn picked_after(r: &Repo, zip: &Path, mode: Mode, queued: u32) -> Arc<FakeGh> {
            Arc::new(FakeGh {
                bare: r.bare.clone(),
                zip: zip.to_path_buf(),
                mode,
                queued,
                running: 1,
                looks: Mutex::new(0),
                log: Mutex::new(vec![]),
                cancels: Mutex::new(vec![]),
                runs_seen: Mutex::new(Default::default()),
                die_at: Mutex::new(None),
                dispatches: Mutex::new(vec![]),
                job_status: Mutex::new(None),
                list_lag: Mutex::new(0),
                dispatch_lost: Mutex::new(false),
                status_runs: Mutex::new(vec![]),
                list_fails: Mutex::new(false),
                cancel_409: Mutex::new(vec![]),
                download_fails: Mutex::new(0),
                download_names: Mutex::new(vec![]),
                build_status: Mutex::new(None),
                blackout: Mutex::new(None),
            })
        }
        fn refused(&self, url: &str) -> Option<u16> {
            let mut b = self.blackout.lock().unwrap();
            let b = b.as_mut()?;
            let now = b.clock.now_ms();
            if b.until.is_none()
                && url.ends_with("/actions/runs/4242")
                && *self.looks.lock().unwrap() >= b.looks
            {
                b.until = Some(now + b.len_ms);
            }
            b.until.is_some_and(|u| now < u).then_some(b.status)
        }
        fn requests(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
        fn branch_of(&self, sha: &str) -> Option<String> {
            let o = Command::new("git")
                .args([
                    "for-each-ref",
                    "--format=%(refname:short)",
                    "--points-at",
                    sha,
                ])
                .arg("refs/heads/mason/run")
                .current_dir(&self.bare)
                .output()
                .ok()?;
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .map(String::from)
        }
        fn phase(&self) -> (&'static str, &'static str) {
            let n = *self.looks.lock().unwrap();
            let hung = matches!(self.mode, Mode::Hung | Mode::HungNoArtifact);
            let first_only = self.runs_seen.lock().unwrap().len() < 2;
            if self.mode == Mode::NeverPicked
                || (first_only && self.mode == Mode::MissFirst)
                || n <= self.queued
            {
                ("queued", "queued")
            } else if (first_only && self.mode == Mode::HangFirst)
                || (hung && self.cancels.lock().unwrap().is_empty())
                || (!hung && n <= self.queued + self.running)
            {
                ("in_progress", "in_progress")
            } else {
                ("completed", "completed")
            }
        }
    }

    fn ok(body: serde_json::Value) -> Result<Response, Transport> {
        Ok(Response {
            status: 200,
            headers: vec![],
            body: body.to_string(),
        })
    }

    impl Http for FakeGh {
        fn send(&self, r: &Request) -> Result<Response, Transport> {
            self.log
                .lock()
                .unwrap()
                .push(format!("{} {}", r.method, r.url));
            if let Some(status) = self.refused(&r.url) {
                return Ok(Response {
                    status,
                    headers: vec![("retry-after".into(), "60".into())],
                    body: "{\"message\":\"API rate limit exceeded\"}".into(),
                });
            }
            if let Mode::Status(code) = self.mode {
                return Ok(Response {
                    status: code,
                    headers: vec![],
                    body: "{\"message\":\"nope\"}".into(),
                });
            }
            let u = r.url.as_str();
            if r.method == "POST" && u.ends_with("/cancel") {
                let id = u
                    .trim_end_matches("/cancel")
                    .rsplit('/')
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(4242);
                self.cancels.lock().unwrap().push(id);
                if self.cancel_409.lock().unwrap().contains(&id) {
                    return Ok(Response {
                        status: 409,
                        headers: vec![],
                        body: "{\"message\":\"Cannot cancel a workflow run that has not been queued yet.\"}".into(),
                    });
                }
                return Ok(Response {
                    status: 202,
                    headers: vec![],
                    body: "{}".into(),
                });
            }
            if r.method == "POST" && u.ends_with("/dispatches") {
                // GitHub starts the run on the ref's head, with no job `plan`.
                self.dispatches
                    .lock()
                    .unwrap()
                    .push(format!("{u} {}", r.body.clone().unwrap_or_default()));
                if *self.dispatch_lost.lock().unwrap() {
                    return Ok(Response {
                        status: 502,
                        headers: vec![],
                        body: String::new(),
                    });
                }
                return Ok(Response {
                    status: 204,
                    headers: vec![],
                    body: String::new(),
                });
            }
            if r.method == "GET" && u.contains("/actions/caches?ref=") {
                return ok(serde_json::json!({"total_count": 1, "actions_caches": [{"id": 77}]}));
            }
            if r.method == "DELETE" && u.ends_with("/actions/caches/77") {
                return Ok(Response {
                    status: 204,
                    headers: vec![],
                    body: String::new(),
                });
            }
            if u.contains("/actions/runs?status=") {
                if *self.list_fails.lock().unwrap() {
                    return Err(Transport("fake GitHub: listing is down".into()));
                }
                let status = u
                    .split("status=")
                    .nth(1)
                    .unwrap()
                    .split('&')
                    .next()
                    .unwrap();
                let runs: Vec<_> = self
                    .status_runs
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|r| r["status"] == status)
                    .cloned()
                    .collect();
                return ok(serde_json::json!({ "workflow_runs": runs }));
            }
            if u.contains("/actions/runs?head_sha=") {
                let sha = u
                    .split("head_sha=")
                    .nth(1)
                    .unwrap()
                    .split('&')
                    .next()
                    .unwrap();
                let Some(branch) = self.branch_of(sha) else {
                    return ok(serde_json::json!({"workflow_runs": []}));
                };
                if self.dispatches.lock().unwrap().is_empty() {
                    // Pushed and not dispatched: nothing starts on the push.
                    return ok(serde_json::json!({"workflow_runs": []}));
                }
                {
                    let mut lag = self.list_lag.lock().unwrap();
                    if *lag > 0 {
                        *lag -= 1;
                        return ok(serde_json::json!({"workflow_runs": []}));
                    }
                }
                self.runs_seen.lock().unwrap().insert(sha.to_string());
                let (st, _) = self.phase();
                return ok(serde_json::json!({"workflow_runs": [{
                    "id": 4242, "status": st, "head_branch": branch, "event": "workflow_dispatch",
                    "html_url": "https://github.com/o/r/actions/runs/4242",
                    "created_at": "2026-11-20T10:00:00Z"}]}));
            }
            if u.ends_with("/actions/runs/4242") {
                let n = {
                    let mut l = self.looks.lock().unwrap();
                    *l += 1;
                    *l
                };
                if *self.die_at.lock().unwrap() == Some(n) {
                    panic!("the daemon dies here");
                }
                let (st, _) = self.phase();
                let etag = format!("\"{st}\"");
                if r.headers
                    .iter()
                    .any(|(k, v)| k == "If-None-Match" && *v == etag)
                {
                    return Ok(Response {
                        status: 304,
                        headers: vec![],
                        body: String::new(),
                    });
                }
                let conclusion = (st == "completed").then_some("success");
                let branch = Command::new("git")
                    .args([
                        "for-each-ref",
                        "--format=%(refname:short)",
                        "refs/heads/mason/run",
                    ])
                    .current_dir(&self.bare)
                    .output()
                    .map(|o| {
                        String::from_utf8_lossy(&o.stdout)
                            .lines()
                            .next()
                            .unwrap_or("")
                            .to_string()
                    })
                    .unwrap_or_default();
                return Ok(Response {
                    status: 200,
                    headers: vec![("etag".into(), format!("\"{st}\""))],
                    body: serde_json::json!({"id": 4242, "status": st, "conclusion": conclusion,
                        "head_branch": branch, "event": "push",
                        "html_url": "https://github.com/o/r/actions/runs/4242",
                        "created_at": "2026-11-20T10:00:00Z"})
                    .to_string(),
                });
            }
            if u.contains("/actions/runs/4242/jobs") {
                let (_, job) = self.phase();
                let ended = (job == "completed").then_some(if self.mode == Mode::StepTimeout {
                    "2026-11-20T10:08:06Z"
                } else {
                    "2026-11-20T10:00:30Z"
                });
                // The jobs the workflow makes from the dispatch's inputs, as GitHub lists them.
                let last = self.dispatches.lock().unwrap().last().cloned();
                let inputs: serde_json::Value = last
                    .and_then(|d| serde_json::from_str(d.split_once(' ')?.1).ok())
                    .map(|v: serde_json::Value| v["inputs"].clone())
                    .unwrap_or_default();
                let names: Vec<String> = if inputs["sharded"] == "true" {
                    let m: Vec<u32> =
                        serde_json::from_str(inputs["matrix"].as_str().unwrap_or("[]"))
                            .unwrap_or_default();
                    m.iter().map(|k| format!("run ({k})")).collect()
                } else {
                    vec!["run".to_string()]
                };
                let jobs: Vec<_> = names
                    .iter()
                    .enumerate()
                    .map(|(i, n)| {
                        let own = self
                            .job_status
                            .lock()
                            .unwrap()
                            .as_ref()
                            .and_then(|v| v.get(i).copied());
                        let status = own.unwrap_or(job);
                        let started = (status != "queued").then_some("2026-11-20T10:00:06Z");
                        // A job that completed has an end time, as GitHub gives it.
                        let completed = (status == "completed").then_some(ended).flatten();
                        // A run that leaves no artifact here is one whose setup failed.
                        let steps = if self.mode == Mode::NoArtifact && status != "queued" {
                            serde_json::json!([{"name": "Set up job", "status": "completed",
                                "conclusion": "failure", "started_at": started}])
                        } else {
                            serde_json::json!([])
                        };
                        serde_json::json!({"id": 9000 + i, "name": n, "status": status,
                            "started_at": started, "completed_at": completed, "steps": steps})
                    })
                    .collect();
                let mut jobs = jobs;
                if let Some(b) = *self.build_status.lock().unwrap() {
                    let started = (b != "queued").then_some("2026-11-20T10:00:06Z");
                    jobs.insert(
                        0,
                        serde_json::json!({"id": 8999, "name": "build", "status": b,
                            "started_at": started, "completed_at": null}),
                    );
                }
                return ok(serde_json::json!({ "jobs": jobs }));
            }
            if u.contains("/actions/runs/4242/artifacts") {
                if matches!(self.mode, Mode::NoArtifact | Mode::HungNoArtifact) {
                    return ok(serde_json::json!({"artifacts": []}));
                }
                return ok(
                    serde_json::json!({"artifacts": [{"name": "mason-run", "expired": false,
                    "archive_download_url": "https://api.github.com/artifact/zip/9"}]}),
                );
            }
            Err(Transport(format!(
                "fake GitHub: no answer for {} {u}",
                r.method
            )))
        }

        fn download(&self, r: &Request, dest: &Path) -> Result<Response, Transport> {
            self.log
                .lock()
                .unwrap()
                .push(format!("{} {} (download)", r.method, r.url));
            self.download_names.lock().unwrap().push(
                dest.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            );
            {
                let mut n = self.download_fails.lock().unwrap();
                if *n > 0 {
                    *n -= 1;
                    let body = "<?xml version=\"1.0\"?><Error><Code>ServerBusy</Code><Message>Egress is over the account limit.</Message></Error>";
                    std::fs::write(dest, body).map_err(|e| Transport(e.to_string()))?;
                    return Ok(Response {
                        status: 503,
                        headers: vec![],
                        body: body.into(),
                    });
                }
            }
            std::fs::copy(&self.zip, dest).map_err(|e| Transport(e.to_string()))?;
            Ok(Response {
                status: 200,
                headers: vec![],
                body: String::new(),
            })
        }
    }

    /// A zip like the workflow uploads.
    fn artifact(dir: &Path, output: &str, code: i32, results: Option<(&str, &str)>) -> PathBuf {
        let src = dir.join("art-src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("output.log"), output).unwrap();
        std::fs::write(
            src.join("result.json"),
            format!("{{\"code\":{code},\"signal\":0,\"build_s\":3,\"run_s\":9}}"),
        )
        .unwrap();
        let mut members = vec!["output.log".to_string(), "result.json".to_string()];
        if let Some((rel, text)) = results {
            let p = src.join("results").join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            members.push("results".into());
        }
        let zip = dir.join("artifact.zip");
        let _ = std::fs::remove_file(&zip);
        let o = Command::new("zip")
            .arg("-qr")
            .arg(&zip)
            .args(&members)
            .current_dir(&src)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "zip: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        zip
    }

    /// A zip of a run GitHub stopped at the step limit: the output, no `result.json`.
    fn cut_artifact(dir: &Path, output: &str) -> PathBuf {
        let src = dir.join("cut-src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("output.log"), output).unwrap();
        let zip = dir.join("cut.zip");
        let _ = std::fs::remove_file(&zip);
        let o = Command::new("zip")
            .arg("-qr")
            .arg(&zip)
            .arg("output.log")
            .current_dir(&src)
            .output()
            .unwrap();
        assert!(o.status.success());
        zip
    }

    fn site(r: &Repo, gh: Arc<FakeGh>, clock: Arc<FakeClock>, fallback: bool) -> Site {
        Site {
            cwd: r.wt.clone(),
            remote: "origin".into(),
            base_ref: "origin/main".into(),
            workflow: "mason-run.yml".into(),
            branch_workflows: Default::default(),
            pickup_timeout: Duration::from_secs(1200),
            fallback_local: fallback,
            spill_after: None,
            local_room: None,
            node_move: None,
            local_barred: None,
            no_place_wait: None,
            resplit: None,
            test_env: vec![],
            // Linux, the OS of the tests' `ubuntu-latest` runs, so a fallback here is allowed on any
            // machine that runs the test; the OS rule has its own test.
            host_os: crate::nodes::Os::Linux,
            default_label_free: false,
            gh: GitHub::new(
                gh,
                "https://api.github.com",
                "o/r",
                TokenRef::Env("MASON_TEST_REMOTE_TOKEN".into()),
            ),
            clock,
            poll_s: 10,
            env_retry: Duration::from_secs(30),
            on_phase: None,
            on_wait: None,
            grant_wait: None,
            on_poll: None,
            owner_tag: String::new(),
        }
    }

    /// Where every test's fake clock starts, in ms.
    const CLOCK_START_MS: u64 = 1_000_000_000;

    fn clock() -> Arc<FakeClock> {
        Arc::new(FakeClock(AtomicU64::new(CLOCK_START_MS)))
    }

    fn token() {
        std::env::set_var("MASON_TEST_REMOTE_TOKEN", "t");
    }

    fn refs(bare: &Path) -> String {
        git_ok(
            bare,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/heads/mason/run",
            ],
        )
    }

    const GREEN: &str = "running 2 tests\ntest a ... ok\ntest b ... ok\n\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n";

    /// A hook on the bare remote that records every push and rejects the first `n`.
    fn reject_first(bare: &Path, n: u32) {
        let hook = bare.join("hooks/pre-receive");
        std::fs::create_dir_all(bare.join("hooks")).unwrap();
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\necho x >> \"{d}/pushes\"\n[ $(wc -l < \"{d}/pushes\") -le {n} ] && exit 1\nexit 0\n",
                d = bare.display()
            ),
        )
        .unwrap();
        // Executable bits are Unix-only; the Windows CI job builds these tests but does not run them.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    fn pushes(bare: &Path) -> usize {
        std::fs::read_to_string(bare.join("pushes"))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }

    fn retry_state(r: &Repo) -> State {
        State {
            ref_name: "mason/run/p/retry".into(),
            sha: git_ok(&r.wt, &["rev-parse", "HEAD"]),
            ..State::default()
        }
    }

    #[test]
    fn a_push_rejected_twice_then_accepted_goes_on() {
        let r = repo();
        reject_first(&r.bare, 2);
        let gh = FakeGh::new(&r, &r.wt.join("none.zip"), Mode::Normal);
        let s = site(&r, gh, clock(), false);
        push(&s, &retry_state(&r)).unwrap();
        assert_eq!(pushes(&r.bare), 3);
    }

    #[test]
    fn a_push_rejected_every_time_gives_up_after_four_tries() {
        let r = repo();
        reject_first(&r.bare, 99);
        let gh = FakeGh::new(&r, &r.wt.join("none.zip"), Mode::Normal);
        let s = site(&r, gh, clock(), false);
        assert!(push(&s, &retry_state(&r)).is_err());
        assert_eq!(pushes(&r.bare), 4);
    }

    #[test]
    fn a_refused_credential_is_not_retried() {
        let auth = "fatal: Authentication failed for 'https://github.com/o/r'";
        assert!(crate::net::refused(auth));
        assert!(!push_transient(auth));
        assert!(!push_transient(
            "! [remote rejected] x (protected branch hook declined)"
        ));
        assert!(push_transient(" ! [remote rejected] x -> y (failed)"));
        assert!(push_transient(
            "error: RPC failed; HTTP 502 The requested URL returned error: 502"
        ));
        assert!(push_transient("fatal: Connection reset by peer"));
        assert!(!push_transient("fatal: not a git repository"));
    }

    #[test]
    fn the_snapshot_holds_the_dirty_worktree_and_the_trusted_overlay() {
        let r = repo();
        let before = (
            git_ok(&r.wt, &["rev-parse", "HEAD"]),
            git_ok(&r.wt, &["status", "--porcelain", "--untracked-files=all"]),
            git_ok(&r.wt, &["diff", "--cached"]),
        );
        let json = run_json(&spec("x1"));
        let sha = snapshot(&r.wt, "origin/main", Some("mason-run.yml"), &json, "m").unwrap();
        let show = |p: &str| git_ok(&r.wt, &["show", &format!("{sha}:{p}")]);
        // What a local run would see...
        assert_eq!(show("a.txt"), "two");
        assert_eq!(show("new.txt"), "fresh");
        assert!(git_ok(&r.wt, &["ls-tree", "-r", "--name-only", &sha])
            .lines()
            .all(|l| l != "gone.txt"));
        // ...with the base branch's workflow and no other.
        assert_eq!(
            show(".github/workflows/mason-run.yml"),
            BASE_WORKFLOW.trim()
        );
        let wf: Vec<String> = git_ok(&r.wt, &["ls-tree", "-r", "--name-only", &sha, ".github"])
            .lines()
            .map(String::from)
            .collect();
        // The base's ci.yml is there (the task's evil.yml is not).
        assert_eq!(
            wf,
            vec![
                ".github/workflows/ci.yml".to_string(),
                ".github/workflows/mason-run.yml".to_string()
            ]
        );
        assert_eq!(show(".github/workflows/ci.yml"), "name: ci");
        // The change's files, made where the history is (s759); the dirty worktree is in it.
        let changed = show(".mason/changed-files.txt");
        assert!(changed.lines().any(|l| l == "a.txt"), "{changed}");
        assert!(changed.lines().any(|l| l == "new.txt"), "{changed}");
        assert!(changed.lines().any(|l| l == "gone.txt"), "{changed}");
        assert!(!show(".mason/base-sha").is_empty());
        // The spec is MASON's, not the task's.
        assert_eq!(show(".mason/run.json"), json);
        assert!(!show(".mason/run.json").contains("\"true\""));
        // Untouched: HEAD, the worktree's status and its index.
        assert_eq!(before.0, git_ok(&r.wt, &["rev-parse", "HEAD"]));
        assert_eq!(
            before.1,
            git_ok(&r.wt, &["status", "--porcelain", "--untracked-files=all"])
        );
        assert_eq!(before.2, git_ok(&r.wt, &["diff", "--cached"]));
    }

    #[test]
    fn the_snapshot_carries_the_bases_gate_scripts_not_the_branchs() {
        let r = repo();
        // The base has a gate script; the branch (the task) rewrites it, and adds one.
        git_ok(&r.wt, &["checkout", "-q", "main"]);
        std::fs::create_dir_all(r.wt.join("scripts")).unwrap();
        std::fs::write(r.wt.join("scripts/x.sh"), "echo base\n").unwrap();
        git_ok(&r.wt, &["add", "-A"]);
        git_ok(&r.wt, &["commit", "-qm", "base has x.sh"]);
        git_ok(&r.wt, &["push", "-q", "origin", "main"]);
        git_ok(&r.wt, &["fetch", "-q", "origin"]);
        git_ok(&r.wt, &["checkout", "-q", "task"]);
        git_ok(&r.wt, &["merge", "-q", "--no-edit", "main"]);
        std::fs::write(r.wt.join("scripts/x.sh"), "echo weakened\n").unwrap();
        std::fs::create_dir_all(r.wt.join(".mason-gates/scripts")).unwrap();
        std::fs::write(r.wt.join(".mason-gates/scripts/y.sh"), "planted\n").unwrap();
        let sha = snapshot_gated(
            &r.wt,
            "origin/main",
            Some("mason-run.yml"),
            &BranchWorkflows::Base,
            &["scripts/*.sh".to_string()],
            "{}",
            "m",
        )
        .unwrap();
        let show = |p: &str| git_ok(&r.wt, &["show", &format!("{sha}:{p}")]);
        assert_eq!(show(".mason-gates/scripts/x.sh"), "echo base");
        // The worktree's own copy is as it is, and a planted file under the directory is gone.
        assert_eq!(show("scripts/x.sh"), "echo weakened");
        let listed = git_ok(
            &r.wt,
            &["ls-tree", "-r", "--name-only", &sha, ".mason-gates"],
        );
        assert_eq!(listed, ".mason-gates/scripts/x.sh");
    }

    #[test]
    fn an_approved_branch_runs_the_workflows_it_changed_and_the_bases_for_the_rest() {
        let r = repo();
        // The base moves on: its ci.yml changes after the branch was cut.
        git_ok(&r.wt, &["checkout", "-q", "main"]);
        std::fs::write(r.wt.join(".github/workflows/other.yml"), "name: other\n").unwrap();
        git_ok(&r.wt, &["add", "-A"]);
        git_ok(&r.wt, &["commit", "-qm", "base adds other.yml"]);
        git_ok(&r.wt, &["push", "-q", "origin", "main"]);
        git_ok(&r.wt, &["fetch", "-q", "origin"]);
        git_ok(&r.wt, &["checkout", "-q", "task"]);
        // The branch's fix of the dispatch workflow (it must not run on the run refs).
        std::fs::write(
            r.wt.join(".github/workflows/mason-run.yml"),
            "name: fixed\non: workflow_dispatch\n",
        )
        .unwrap();
        let json = run_json(&spec("x1"));
        let sha = snapshot_with(
            &r.wt,
            "origin/main",
            Some("mason-run.yml"),
            true,
            &json,
            "m",
        )
        .unwrap();
        let show = |p: &str| git_ok(&r.wt, &["show", &format!("{sha}:{p}")]);
        // What the branch changed is the branch's...
        assert_eq!(
            show(".github/workflows/mason-run.yml"),
            "name: fixed\non: workflow_dispatch"
        );
        assert_eq!(show(".github/workflows/ci.yml"), "name: ci-changed");
        assert_eq!(show(".github/workflows/evil.yml"), "name: evil2");
        // ...and a workflow it never touched is the base's (the branch is older than it).
        assert_eq!(show(".github/workflows/other.yml"), "name: other");
        // Without the approval the same branch gets only the base's.
        let sha = snapshot_with(
            &r.wt,
            "origin/main",
            Some("mason-run.yml"),
            false,
            &json,
            "m",
        )
        .unwrap();
        let base = git_ok(&r.wt, &["show", &format!("{sha}:.github/workflows/ci.yml")]);
        assert_eq!(base, "name: ci");
    }

    #[test]
    fn a_branch_workflow_that_runs_on_run_refs_is_refused_even_when_approved() {
        let r = repo();
        std::fs::write(
            r.wt.join(".github/workflows/ci.yml"),
            "on:\n  push:\n    branches: [\"**\"]\n",
        )
        .unwrap();
        let e = snapshot_with(&r.wt, "origin/main", Some("mason-run.yml"), true, "{}", "m")
            .unwrap_err();
        assert!(e.contains("ci.yml") && e.contains("mason/run/**"), "{e}");
    }

    #[test]
    fn a_snapshot_for_the_exit_scripts_runner_carries_the_daemons_selection() {
        let r = repo();
        let other = run_json(&spec("x1"));
        let sha = snapshot(&r.wt, "origin/main", Some("mason-run.yml"), &other, "m").unwrap();
        let listed = |sha: &str| git_ok(&r.wt, &["ls-tree", "-r", "--name-only", sha]);
        // A run of anything else gets no selection.
        assert!(!listed(&sha)
            .lines()
            .any(|l| l == crate::exitcov::SELECTION_FILE));
        // The exit-scripts runner gets the daemon's choice; with no map yet that is every script.
        let json = r#"{"command":"bash scripts/run-changed-exit-scripts.sh"}"#;
        let sha = snapshot(&r.wt, "origin/main", Some("mason-run.yml"), json, "m").unwrap();
        let text = git_ok(
            &r.wt,
            &["show", &format!("{sha}:{}", crate::exitcov::SELECTION_FILE)],
        );
        assert!(text.contains("no coverage map yet; running all"), "{text}");
        assert!(text.lines().any(|l| l == "all"), "{text}");
    }

    #[test]
    fn a_base_workflow_that_runs_on_run_refs_refuses_the_snapshot() {
        let r = repo();
        git_ok(&r.wt, &["checkout", "-q", "main"]);
        std::fs::write(
            r.wt.join(".github/workflows/ci.yml"),
            "on:\n  push:\n    branches: [\"**\"]\n",
        )
        .unwrap();
        git_ok(&r.wt, &["commit", "-qam", "ci on every ref"]);
        git_ok(&r.wt, &["push", "-q", "origin", "main"]);
        git_ok(&r.wt, &["fetch", "-q", "origin"]);
        let e = snapshot(&r.wt, "origin/main", Some("mason-run.yml"), "{}", "m").unwrap_err();
        assert!(e.contains("ci.yml") && e.contains("mason/run/**"), "{e}");
    }

    #[test]
    fn a_base_branch_without_the_workflow_is_environmental_not_the_tasks() {
        let r = repo();
        let e = snapshot(&r.wt, "origin/main", Some("other.yml"), "{}", "m").unwrap_err();
        assert!(e.contains("the base branch"), "{e}");
        token();
        let gh = FakeGh::new(&r, &r.wt.join("none.zip"), Mode::Normal);
        let mut s = site(&r, gh, clock(), false);
        s.workflow = "other.yml".into();
        let d = tempfile::tempdir().unwrap();
        let e = execute(&s, &spec("x2"), d.path(), &|| None, &Grant::test())
            .err()
            .unwrap();
        assert!(matches!(e, Fail::Environmental(_)), "{e:?}");
    }

    #[test]
    fn the_projects_test_env_reaches_run_json_without_overriding_the_run() {
        let r = repo();
        token();
        let gh = FakeGh::new(&r, &r.wt.join("none.zip"), Mode::Normal);
        let mut site = site(&r, gh, clock(), false);
        site.test_env = vec![
            ("MASON_TEST_MIN_WAIT_S".into(), "180".into()),
            ("MASON_TASK".into(), "other".into()),
        ];
        let v: serde_json::Value =
            serde_json::from_str(&run_json(&with_site_env(spec("r1"), &site))).unwrap();
        assert_eq!(v["env"]["MASON_TEST_MIN_WAIT_S"], "180");
        assert_eq!(v["env"]["MASON_TASK"], "7");
    }

    #[test]
    fn a_cargo_workspace_run_json_caps_each_executable_and_other_suites_do_not() {
        let mut sp = spec("x4");
        sp.suite = "cargo-workspace".into();
        let v: serde_json::Value = serde_json::from_str(&run_json(&sp)).unwrap();
        assert_eq!(v["env"]["MASON_TEST_EXE_LIMIT_S"], "1500");
        sp.env.push(("MASON_TEST_EXE_LIMIT_S".into(), "99".into()));
        let v: serde_json::Value = serde_json::from_str(&run_json(&sp)).unwrap();
        assert_eq!(v["env"]["MASON_TEST_EXE_LIMIT_S"], "99");
        let mut other = spec("x5");
        other.suite = "lint".into();
        let v: serde_json::Value = serde_json::from_str(&run_json(&other)).unwrap();
        assert!(v["env"].get("MASON_TEST_EXE_LIMIT_S").is_none());
    }

    #[test]
    fn the_run_json_carries_only_masons_environment_and_the_pinned_definition() {
        let v: serde_json::Value = serde_json::from_str(&run_json(&spec("x3"))).unwrap();
        assert_eq!(v["command"], "cargo test --workspace");
        assert_eq!(v["rerun"], "cargo test -- --exact {tests}");
        assert_eq!(v["runs_on"], "ubuntu-latest");
        assert_eq!(v["limit_s"], 600);
        // Two minutes under the limit, so the upload step runs before MASON cancels.
        assert_eq!(v["timeout_min"], 8);
        assert_eq!(v["env"]["MASON_TASK"], "7");
        assert!(v["xcode"].is_null());
        assert!(v["env"].get("SECRET_TOKEN").is_none());
    }

    #[test]
    fn a_runs_build_is_sent_beside_its_command_in_one_run_json() {
        let sp = with_build(spec("x3b"), Some("cargo test --no-run"));
        let v: serde_json::Value = serde_json::from_str(&run_json(&sp)).unwrap();
        assert_eq!(v["build"], "cargo test --no-run");
        assert_eq!(v["command"], "cargo test --workspace");
    }

    #[test]
    fn a_failed_run_says_which_part_ended_it() {
        token();
        for (said, want) in [
            (Some("build"), Some("build")),
            (Some("run"), Some("run")),
            (Some("other"), None),
            (None, None),
        ] {
            let r = repo();
            let t = tempfile::tempdir().unwrap();
            let _ = artifact(t.path(), "boom\n", 1, None);
            let meta = match said {
                Some(p) => format!(
                    "{{\"code\":1,\"signal\":0,\"build_s\":3,\"run_s\":0,\"phase\":\"{p}\"}}"
                ),
                None => "{\"code\":1,\"signal\":0,\"build_s\":3,\"run_s\":0}".to_string(),
            };
            let src = t.path().join("art-src");
            std::fs::write(src.join("result.json"), meta).unwrap();
            let zip = t.path().join("artifact2.zip");
            let o = Command::new("zip")
                .arg("-qr")
                .arg(&zip)
                .args(["output.log", "result.json"])
                .current_dir(&src)
                .output()
                .unwrap();
            assert!(o.status.success());
            let gh = FakeGh::new(&r, &zip, Mode::Normal);
            let s = site(&r, gh, clock(), false);
            let logs = tempfile::tempdir().unwrap();
            let Outcome::Done(f) =
                execute(&s, &spec("x3c"), logs.path(), &|| None, &Grant::test()).unwrap()
            else {
                panic!("not done")
            };
            assert_eq!(f.code, 1);
            assert_eq!(f.phase.as_deref(), want, "said {said:?}");
        }
    }

    #[test]
    fn read_artifact_reads_os_and_arch_when_present_and_none_when_absent() {
        for (meta, want) in [
            (
                "{\"code\":0,\"signal\":0,\"build_s\":1,\"run_s\":2,\"os\":\"Windows\",\"arch\":\"X64\"}",
                (Some("Windows"), Some("X64")),
            ),
            ("{\"code\":0,\"signal\":0,\"build_s\":1,\"run_s\":2}", (None, None)),
        ] {
            let t = tempfile::tempdir().unwrap();
            let src = t.path().join("src");
            std::fs::create_dir_all(&src).unwrap();
            std::fs::write(src.join("output.log"), "ok\n").unwrap();
            std::fs::write(src.join("result.json"), meta).unwrap();
            let zip = t.path().join("a.zip");
            let o = Command::new("zip")
                .arg("-qr")
                .arg(&zip)
                .args(["output.log", "result.json"])
                .current_dir(&src)
                .output()
                .unwrap();
            assert!(o.status.success());
            let into = t.path().join("into");
            std::fs::create_dir_all(&into).unwrap();
            let a = read_artifact(&zip, &into).unwrap();
            assert_eq!((a.os.as_deref(), a.arch.as_deref()), want);
        }
    }

    #[test]
    fn run_json_names_the_toolchains_each_of_masons_suites_needs() {
        for (suite, want) in [
            ("cargo-workspace", "rust"),
            ("exit-scripts", "rust"),
            ("exit-scripts-landing", "rust"),
            ("fmt", "rust"),
            ("lint", "rust"),
            ("", "rust"),
            ("swift-clients", "swift"),
            ("compose-clients", "java"),
        ] {
            let mut sp = spec("tc");
            sp.suite = suite.into();
            let v: serde_json::Value = serde_json::from_str(&run_json(&sp)).unwrap();
            assert_eq!(v["toolchains"], serde_json::json!([want]), "{suite}");
        }
    }

    #[test]
    fn exit_scripts_runs_skip_swift_and_compose_but_cargo_workspace_does_not() {
        for (suite, skip) in [
            ("exit-scripts", true),
            ("exit-scripts-landing", true),
            ("cargo-workspace", false),
        ] {
            let mut sp = spec("sk");
            sp.suite = suite.into();
            let v: serde_json::Value = serde_json::from_str(&run_json(&sp)).unwrap();
            for k in ["MASON_SKIP_SWIFT", "MASON_SKIP_COMPOSE"] {
                let got = v["env"].get(k).and_then(|x| x.as_str());
                assert_eq!(got, skip.then_some("1"), "{suite} {k}");
            }
        }
    }

    #[test]
    fn a_rerun_that_watches_no_suite_keeps_the_suites_skips() {
        let cmd = "bash scripts/run-changed-exit-scripts.sh";
        let suite =
            mason_testing::Suite::new("exit-scripts", cmd, mason_testing::ParserKind::Regex);
        let limit = Duration::from_secs(60);
        let sp = named_for(
            spec_for("p", "r", None, "true", limit, &[], "ubuntu-latest", ""),
            Some(&suite),
        );
        let v: serde_json::Value = serde_json::from_str(&run_json(&sp)).unwrap();
        for k in ["MASON_SKIP_SWIFT", "MASON_SKIP_COMPOSE"] {
            assert_eq!(v["env"][k], "1", "{k}");
        }
    }

    fn upload_text(f: &str) -> String {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        std::fs::read_to_string(root.join(f)).unwrap()
    }

    #[test]
    fn the_template_workflow_uploads_hidden_files() {
        let t = upload_text("templates/github/mason-run.yml");
        assert!(t.contains("include-hidden-files: true"));
        let files = vec![("mason-run.yml".to_string(), t)];
        assert!(mason_adapters::runref::workflow_problems(&files, "mason-run.yml").is_empty());
    }

    // .github/workflows/** is protected: remote runs overlay the base copy, so this goes
    // green once the owner has approved and landed the workflow edit.
    #[test]
    fn masons_own_workflow_uploads_hidden_files() {
        let t = upload_text(".github/workflows/mason-run.yml");
        assert!(t.contains("include-hidden-files: true"));
    }

    #[test]
    fn the_workflows_restore_one_shared_key_and_only_the_base_branch_saves_it() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows");
        let run = std::fs::read_to_string(root.join("mason-run.yml")).unwrap();
        assert!(run.contains("shared-key: mason-run"));
        assert!(run.contains("save-if: ${{ github.ref == 'refs/heads/develop' }}"));
        assert!(run.contains("toolchains"));
        let warm = std::fs::read_to_string(root.join("mason-cache.yml")).unwrap();
        assert!(warm.contains("shared-key: mason-run"));
        assert!(warm.contains("cancel-in-progress: true"));
        assert!(warm.contains("--no-run"));
        assert!(!warm.contains("save-if"), "the warm-up always saves");
    }

    #[test]
    fn a_green_run_gives_its_output_and_the_ref_is_deleted() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let out = execute(&s, &spec("x4"), logs.path(), &|| None, &Grant::test()).unwrap();
        let Outcome::Done(f) = out else {
            panic!("not done")
        };
        assert_eq!((f.code, f.signal, f.timed_out), (0, 0, false));
        assert_eq!(f.output, GREEN);
        assert_eq!(f.ran_ms, Some(12_000));
        assert!(
            f.ran_on.contains("ran on GitHub (ubuntu-latest)"),
            "{}",
            f.ran_on
        );
        assert!(
            f.ran_on.contains("actions/runs/4242") && f.ran_on.contains("picked up after 6 s"),
            "{}",
            f.ran_on
        );
        assert_eq!(
            std::fs::read_to_string(logs.path().join("x4.log")).unwrap(),
            GREEN
        );
        assert_eq!(refs(&r.bare), "", "the ref is deleted");
        // The record keeps the snapshot's SHA beside the tree key.
        let kv = read_kv(&record_path(logs.path(), "x4")).unwrap();
        assert_eq!(kv["tree_key"], "treekey+abc");
        assert_eq!(kv["sha"].len(), 40);
        assert_eq!(kv["collected"], "1");
        assert!(gh.requests().iter().any(|q| q.contains("head_sha=")));
        let q = gh.requests();
        assert!(
            q.iter().any(|q| q.starts_with("GET ")
                && q.contains("/actions/caches?ref=refs/heads/mason/run/")),
            "the deleted ref's caches are listed: {q:?}"
        );
        let deletes: Vec<&String> = q
            .iter()
            .filter(|q| q.starts_with("DELETE ") && q.contains("/actions/caches"))
            .collect();
        assert_eq!(
            deletes.len(),
            1,
            "one DELETE, by the listed cache's id: {deletes:?}"
        );
        assert!(deletes[0].ends_with("/actions/caches/77"), "{deletes:?}");
    }

    #[test]
    fn a_red_run_gives_its_exit_code_output_and_results_file_and_the_ref_is_deleted() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let red = "test a ... ok\ntest b ... FAILED\n\nfailures:\n    b\n\ntest result: FAILED. 1 passed; 1 failed;\n";
        let zip = artifact(t.path(), red, 101, Some(("build/res/TEST-a.xml", "<xml/>")));
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh, clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let mut sp = spec("x5");
        sp.results_file = Some("build/res/*.xml".into());
        let Outcome::Done(f) = execute(&s, &sp, logs.path(), &|| None, &Grant::test()).unwrap()
        else {
            panic!("not done")
        };
        assert_eq!(f.code, 101);
        assert!(f.output.contains("test b ... FAILED"));
        assert_eq!(
            std::fs::read_to_string(r.wt.join("build/res/TEST-a.xml")).unwrap(),
            "<xml/>"
        );
        assert_eq!(refs(&r.bare), "");
    }

    fn map_text(commit: &str, made_at: u64) -> String {
        let mut m = crate::covmap::CoverageMap::new(commit, made_at);
        m.bins.insert(
            "mason-daemon/it".to_string(),
            "crates/daemon/tests/it/main.rs".to_string(),
        );
        m.insert_test(
            "mason-daemon/it",
            "holds::t",
            &["crates/daemon/src/holds.rs::run".to_string()].into(),
            &Default::default(),
        );
        m.encode()
    }

    #[test]
    fn a_due_map_pushes_one_covmap_run_and_returns_the_map_it_made_and_a_fresh_one_pushes_nothing()
    {
        use crate::covmap::{make_remote, Want, REMOTE_COMMAND};
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let tip = "0123456789abcdef0123";
        let text = map_text(tip, 5_000);
        let zip = artifact(t.path(), "built\n", 0, Some(("covmap-shard-1.kv", &text)));
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let want = Want {
            old: None,
            tip,
            changed_src: true,
            now_secs: 5_000,
            forced: false,
            shards: 1,
        };
        let m = make_remote(
            &s,
            &want,
            "proj",
            logs.path(),
            Duration::from_secs(600),
            &|| None,
            &crate::covmap::map_grant(1),
        )
        .unwrap()
        .expect("a map was due");
        assert_eq!(m.commit, tip);
        assert!(m
            .fns_of("mason-daemon/it/holds::t")
            .any(|k| k.ends_with("holds.rs::run")));
        assert_eq!(gh.runs_seen.lock().unwrap().len(), 1, "one run was pushed");
        // The runner was told what to run, and that it is a covmap run.
        let rec = read_kv(&record_path(logs.path(), "covmap-0123456789ab")).unwrap();
        assert_eq!(rec["sha"].len(), 40);
        let run_json = git_ok(
            &r.bare,
            &["show", &format!("{}:.mason/run.json", rec["sha"])],
        );
        let j: serde_json::Value = serde_json::from_str(&run_json).unwrap();
        assert_eq!(j["suite"], "covmap");
        assert_eq!(j["command"], REMOTE_COMMAND);
        assert_eq!(j["results_file"], "covmap-shard-*.kv");
        assert_eq!(j["env"]["MASON_COVMAP_COMMIT"], tip);

        // A fresh map for the same main.rs: nothing is pushed.
        let gh2 = FakeGh::new(&r, &zip, Mode::Normal);
        let s2 = site(&r, gh2.clone(), clock(), false);
        let fresh = Want {
            old: Some(&m),
            tip: "fedcba9876543210fedc",
            changed_src: true,
            now_secs: 5_000 + 3600,
            forced: false,
            shards: 1,
        };
        let none = make_remote(
            &s2,
            &fresh,
            "proj",
            logs.path(),
            Duration::from_secs(600),
            &|| None,
            &crate::covmap::map_grant(1),
        )
        .unwrap();
        assert!(none.is_none());
        assert!(gh2.requests().is_empty(), "{:?}", gh2.requests());
        assert_eq!(refs(&r.bare), "");
    }

    #[test]
    fn a_map_of_another_commit_is_not_kept() {
        use crate::covmap::{make_remote, Want};
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(
            t.path(),
            "built\n",
            0,
            Some(("covmap-shard-1.kv", &map_text("other", 1))),
        );
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh, clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let want = Want {
            old: None,
            tip: "0123456789abcdef0123",
            changed_src: true,
            now_secs: 1,
            forced: false,
            shards: 1,
        };
        let e = make_remote(
            &s,
            &want,
            "proj",
            logs.path(),
            Duration::from_secs(600),
            &|| None,
            &crate::covmap::map_grant(1),
        )
        .unwrap_err();
        assert!(e.contains("not of"), "{e}");
    }

    #[test]
    fn a_skip_while_queued_or_running_cancels_the_run_and_deletes_the_ref() {
        token();
        // The 600 s limit counts from pickup (about 110 s), so 300 s is still running.
        for skip_after_s in [30u64, 300] {
            let r = repo();
            let t = tempfile::tempdir().unwrap();
            let zip = artifact(t.path(), GREEN, 0, None);
            // Queued for a long time, then running: the skip arrives in either state.
            let mut gh = Arc::try_unwrap(FakeGh::new(&r, &zip, Mode::Normal))
                .ok()
                .unwrap();
            gh.queued = 10;
            gh.running = 1000;
            let gh = Arc::new(gh);
            let clk = clock();
            let s = site(&r, gh.clone(), clk.clone(), false);
            let logs = tempfile::tempdir().unwrap();
            let start = clk.now_ms();
            let out = execute(
                &s,
                &spec("x6"),
                logs.path(),
                &|| (clk.now_ms() - start >= skip_after_s * 1000).then_some(StopWhy::Skipped),
                &Grant::borrowed(None, units_for("ubuntu-latest", 1)),
            )
            .unwrap();
            assert!(matches!(out, Outcome::Stopped(StopWhy::Skipped)));
            assert_eq!(gh.cancels.lock().unwrap().len(), 1, "after {skip_after_s}");
            assert_eq!(refs(&r.bare), "");
            assert!(!record_path(logs.path(), "x6").exists());
        }
    }

    fn post_requests(gh: &FakeGh) -> Vec<String> {
        gh.requests()
            .into_iter()
            .filter(|q| q.starts_with("POST"))
            .collect()
    }

    #[test]
    fn untracked_run_a_skip_before_the_push_sends_nothing() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let out = execute(
            &s,
            &spec("u1"),
            logs.path(),
            &|| Some(StopWhy::Skipped),
            &Grant::test(),
        )
        .unwrap();
        assert!(matches!(out, Outcome::Stopped(StopWhy::Skipped)));
        assert!(post_requests(&gh).is_empty(), "{:?}", gh.requests());
        assert!(gh.dispatches.lock().unwrap().is_empty());
        assert_eq!(refs(&r.bare), "");
        assert!(!record_path(logs.path(), "u1").exists());
    }

    #[test]
    fn untracked_run_a_skip_between_the_push_and_the_dispatch_sends_no_dispatch() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let looks = std::sync::atomic::AtomicU32::new(0);
        // The first look is before the push; the skip comes with the second, after it.
        let out = execute(
            &s,
            &spec("u2"),
            logs.path(),
            &|| (looks.fetch_add(1, Ordering::SeqCst) >= 1).then_some(StopWhy::Skipped),
            &Grant::test(),
        )
        .unwrap();
        assert!(matches!(out, Outcome::Stopped(StopWhy::Skipped)));
        assert!(gh.dispatches.lock().unwrap().is_empty());
        assert!(gh.cancels.lock().unwrap().is_empty());
        assert_eq!(refs(&r.bare), "");
        assert!(!record_path(logs.path(), "u2").exists());
        assert!(!hold_file(&logs.path().join("remote-holds"), "u2").exists());
    }

    #[test]
    fn untracked_run_a_skip_after_the_dispatch_is_cancelled_once_github_lists_the_run() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        // GitHub has not listed the run at the stop, nor at the first look after it.
        *gh.list_lag.lock().unwrap() = 2;
        let clk = clock();
        let s = site(&r, gh.clone(), clk.clone(), false);
        let logs = tempfile::tempdir().unwrap();
        let g = gh.clone();
        let out = execute(
            &s,
            &spec("u3"),
            logs.path(),
            &|| (!g.dispatches.lock().unwrap().is_empty()).then_some(StopWhy::Skipped),
            &Grant::test(),
        )
        .unwrap();
        assert!(matches!(out, Outcome::Stopped(StopWhy::Skipped)));
        // Nothing could be cancelled, so the record and the ref stay for the reaper.
        let rec = record_path(logs.path(), "u3");
        assert!(State::load(&rec).unwrap().cancel_pending);
        assert!(refs(&r.bare).contains("mason/run/proj/u3"));
        assert!(gh.cancels.lock().unwrap().is_empty());
        assert!(live_run_refs(&[logs.path().to_path_buf()]).contains("mason/run/proj/u3"));
        // The first look of the reaper still sees nothing; the next lists the run.
        assert_eq!(settle_pending(&s, &rec, clk.now_ms()), None);
        assert!(rec.exists());
        let said = settle_pending(&s, &rec, clk.now_ms()).unwrap();
        assert!(said.contains("cancelled"), "{said}");
        assert_eq!(*gh.cancels.lock().unwrap(), vec![4242]);
        assert_eq!(refs(&r.bare), "");
        assert!(!rec.exists());
        // Done once: another pass finds nothing to do.
        assert_eq!(settle_pending(&s, &rec, clk.now_ms()), None);
        assert_eq!(gh.cancels.lock().unwrap().len(), 1);
    }

    #[test]
    fn untracked_run_a_pending_cancel_is_given_up_after_the_orphan_age() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        *gh.list_lag.lock().unwrap() = 1_000;
        let clk = clock();
        let s = site(&r, gh.clone(), clk.clone(), false);
        let logs = tempfile::tempdir().unwrap();
        let g = gh.clone();
        execute(
            &s,
            &spec("u4"),
            logs.path(),
            &|| (!g.dispatches.lock().unwrap().is_empty()).then_some(StopWhy::Skipped),
            &Grant::test(),
        )
        .unwrap();
        let rec = record_path(logs.path(), "u4");
        assert_eq!(settle_pending(&s, &rec, clk.now_ms()), None);
        clk.sleep(orphan_after_ms(&s));
        let said = settle_pending(&s, &rec, clk.now_ms()).unwrap();
        assert!(said.contains("gave up"), "{said}");
        assert_eq!(refs(&r.bare), "");
        assert!(!rec.exists());
    }

    #[test]
    fn untracked_run_a_dispatch_accepted_but_not_answered_keeps_its_record_for_the_reaper() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        *gh.dispatch_lost.lock().unwrap() = true;
        *gh.list_lag.lock().unwrap() = 1;
        let clk = clock();
        let s = site(&r, gh.clone(), clk.clone(), false);
        let logs = tempfile::tempdir().unwrap();
        let e = execute(&s, &spec("u5"), logs.path(), &|| None, &Grant::test());
        assert!(matches!(e, Err(Fail::Environmental(_))), "{e:?}");
        assert_eq!(gh.dispatches.lock().unwrap().len(), 1);
        let rec = record_path(logs.path(), "u5");
        assert!(
            State::load(&rec).unwrap().cancel_pending,
            "kept for the reaper"
        );
        assert!(refs(&r.bare).contains("mason/run/proj/u5"));
        let said = settle_pending(&s, &rec, clk.now_ms()).unwrap();
        assert!(said.contains("cancelled"), "{said}");
        assert_eq!(*gh.cancels.lock().unwrap(), vec![4242]);
        assert_eq!(refs(&r.bare), "");
        assert!(!rec.exists());
    }

    #[test]
    fn untracked_run_a_dispatch_the_github_refused_leaves_nothing() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Status(422));
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let e = execute(&s, &spec("u6"), logs.path(), &|| None, &Grant::test());
        assert!(e.is_err());
        assert_eq!(refs(&r.bare), "");
        assert!(!record_path(logs.path(), "u6").exists());
    }

    #[test]
    fn untracked_run_the_backstop_cancels_only_old_unrecorded_runs_of_this_coordinator() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let mut s = site(&r, gh.clone(), clock(), false);
        s.owner_tag = "cabc".into();
        let now_s = parse_iso("2026-11-27T12:00:00Z").unwrap();
        let old = "2026-11-27T10:00:00Z";
        let run = |id: u64, status: &str, branch: &str, at: &str| {
            serde_json::json!({"id": id, "status": status, "head_branch": branch,
                "html_url": "", "created_at": at})
        };
        *gh.status_runs.lock().unwrap() = vec![
            run(1, "queued", "mason/run/proj/cabc-recorded", old),
            run(2, "in_progress", "mason/run/proj/cabc-orphan", old),
            run(
                3,
                "queued",
                "mason/run/proj/cabc-young",
                "2026-11-27T11:59:00Z",
            ),
            run(4, "in_progress", "mason/run/proj/cxyz-theirs", old),
            run(5, "queued", "mason/run/proj/untagged", old),
            run(6, "queued", "feature/x", old),
            run(7, "queued", "mason/run/other/cabc-elsewhere", old),
            run(8, "queued", "mason/run/proj/cabc-orphan2", "not a time"),
        ];
        let recorded =
            std::collections::HashSet::from(["mason/run/proj/cabc-recorded".to_string()]);
        // A listing that fails cancels nothing.
        *gh.list_fails.lock().unwrap() = true;
        assert!(reap_unrecorded(&s, "proj", &recorded, now_s, 1800).is_empty());
        assert!(gh.cancels.lock().unwrap().is_empty());
        *gh.list_fails.lock().unwrap() = false;
        // Without a tag nothing can be told from another coordinator's: none is cancelled.
        let mut untagged = site(&r, gh.clone(), clock(), false);
        untagged.owner_tag = String::new();
        assert!(reap_unrecorded(&untagged, "proj", &recorded, now_s, 1800).is_empty());
        let gone = reap_unrecorded(&s, "proj", &recorded, now_s, 1800);
        assert_eq!(gone, vec!["mason/run/proj/cabc-orphan".to_string()]);
        assert_eq!(*gh.cancels.lock().unwrap(), vec![2]);
    }

    #[test]
    fn untracked_run_github_refuses_to_cancel_is_asked_about_once() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let mut s = site(&r, gh.clone(), clock(), false);
        s.owner_tag = "cstuck".into();
        let now_s = parse_iso("2026-12-15T12:00:00Z").unwrap();
        let old = "2026-12-07T19:18:11Z";
        let run = |id: u64, branch: &str| {
            serde_json::json!({"id": id, "status": "queued", "head_branch": branch,
                "html_url": "", "created_at": old})
        };
        *gh.status_runs.lock().unwrap() = vec![
            run(
                47_899_956_152,
                "mason/run/proj/cstuck-t1686r11120-check-fmt0-r1",
            ),
            run(47_899_956_153, "mason/run/proj/cstuck-orphan"),
        ];
        *gh.cancel_409.lock().unwrap() = vec![47_899_956_152];
        let recorded = std::collections::HashSet::new();
        // First sweep: both are asked; only the one GitHub accepts is cancelled.
        let gone = reap_unrecorded(&s, "proj", &recorded, now_s, 1800);
        assert_eq!(gone, vec!["mason/run/proj/cstuck-orphan".to_string()]);
        assert_eq!(
            *gh.cancels.lock().unwrap(),
            vec![47_899_956_152, 47_899_956_153]
        );
        // Later sweeps leave the refused run alone.
        *gh.status_runs.lock().unwrap() = vec![run(
            47_899_956_152,
            "mason/run/proj/cstuck-t1686r11120-check-fmt0-r1",
        )];
        gh.cancels.lock().unwrap().clear();
        assert!(reap_unrecorded(&s, "proj", &recorded, now_s, 1800).is_empty());
        assert!(reap_unrecorded(&s, "proj", &recorded, now_s, 1800).is_empty());
        assert!(gh.cancels.lock().unwrap().is_empty());
    }

    #[test]
    fn reap_unrecorded_records_who_cancelled_the_run() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let mut s = site(&r, gh.clone(), clock(), false);
        s.owner_tag = "cabc".into();
        let now_s = parse_iso("2026-11-27T12:00:00Z").unwrap();
        *gh.status_runs.lock().unwrap() = vec![serde_json::json!({"id": 2,
            "status": "in_progress", "head_branch": "mason/run/proj/cabc-orphan",
            "html_url": "", "created_at": "2026-11-27T10:00:00Z"})];
        // A released record still names the run: it is told who cancels it.
        let roots = tempfile::tempdir().unwrap();
        let rec = roots.path().join("covmap-x.remote");
        State {
            sha: "abc".into(),
            ref_name: "mason/run/proj/cabc-orphan".into(),
            run_id: Some(2),
            released: true,
            ref_deleted: true,
            ..Default::default()
        }
        .save(&rec);
        let recorded = std::collections::HashSet::new();
        let gone = reap_unrecorded_in(
            &s,
            "proj",
            &recorded,
            now_s,
            1800,
            &[roots.path().to_path_buf()],
        );
        assert_eq!(gone.len(), 1);
        assert_eq!(
            State::load(&rec).unwrap().cancelled_by,
            REAP_UNRECORDED_CANCEL_BY
        );
    }

    #[test]
    fn a_reconcile_cancel_records_who_cancelled_the_run() {
        let roots = tempfile::tempdir().unwrap();
        let rec = roots.path().join("covmap-y.remote");
        let other = roots.path().join("covmap-z.remote");
        State {
            sha: "abc".into(),
            ref_name: "mason/run/proj/c-y".into(),
            run_id: Some(7),
            released: true,
            ..Default::default()
        }
        .save(&rec);
        State {
            sha: "abc".into(),
            ref_name: "mason/run/proj/c-z".into(),
            run_id: Some(8),
            ..Default::default()
        }
        .save(&other);
        let n = note_cancel(
            &[roots.path().to_path_buf()],
            Some(7),
            None,
            RECONCILE_CANCEL_BY,
        );
        assert_eq!(n, 1);
        assert_eq!(State::load(&rec).unwrap().cancelled_by, RECONCILE_CANCEL_BY);
        assert!(State::load(&other).unwrap().cancelled_by.is_empty());
    }

    fn released_map_record(dir: &Path) -> PathBuf {
        let rec = dir.join("covmap-abc.remote");
        State {
            sha: "abc".into(),
            ref_name: "mason/run/p/covmap-abc".into(),
            run_id: Some(5),
            released: true,
            completed: true,
            completed_ms: Some(1000),
            ref_deleted: true,
            ..Default::default()
        }
        .save(&rec);
        rec
    }

    #[test]
    fn a_released_map_run_completed_long_ago_is_no_longer_live() {
        let dir = tempfile::tempdir().unwrap();
        let rec = released_map_record(dir.path());
        assert!(live_run_ids_at(dir.path(), "covmap-", 1001 + MAP_MAX_AGE_MS).is_empty());
        assert_eq!(State::load(&rec).unwrap().cancelled_by, "stale");
    }

    #[test]
    fn a_released_map_run_within_the_bound_is_still_live() {
        let dir = tempfile::tempdir().unwrap();
        released_map_record(dir.path());
        assert_eq!(
            live_run_ids_at(dir.path(), "covmap-", 1000 + MAP_MAX_AGE_MS),
            vec!["covmap-abc"]
        );
    }

    #[test]
    fn three_failed_downloads_retire_a_recent_map_even_if_ref_cleanup_failed() {
        let dir = tempfile::tempdir().unwrap();
        let rec = released_map_record(dir.path());
        let mut st = State::load(&rec).unwrap();
        st.ref_deleted = false;
        st.dl_fails = 3;
        st.save(&rec);
        assert!(live_run_ids_at(dir.path(), "covmap-", 2000).is_empty());
        assert_eq!(State::load(&rec).unwrap().cancelled_by, "stale");
        assert!(live_run_ids_at(dir.path(), "covmap-", 2001).is_empty());
    }

    #[test]
    fn a_covmap_run_the_reaper_released_unread_is_still_live_until_collected() {
        let logs = tempfile::tempdir().unwrap();
        let rec = logs.path().join("covmap-abc.remote");
        let mut st = State {
            sha: "abc".into(),
            ref_name: "mason/run/proj/c-covmap-abc".into(),
            run_id: Some(5),
            released: true,
            ref_deleted: true,
            ..Default::default()
        };
        st.save(&rec);
        assert_eq!(live_run_ids(logs.path(), "covmap-"), vec!["covmap-abc"]);
        // Cancelled by MASON, or collected: nothing to read.
        st.cancelled_by = "limit".into();
        st.save(&rec);
        assert!(live_run_ids(logs.path(), "covmap-").is_empty());
        st.cancelled_by.clear();
        st.collected = true;
        st.save(&rec);
        assert!(live_run_ids(logs.path(), "covmap-").is_empty());
    }

    #[test]
    fn untracked_run_the_coordinator_tag_is_made_once_and_kept() {
        let d = tempfile::tempdir().unwrap();
        let a = coordinator_tag(d.path());
        assert!(a.starts_with('c') && a.len() > 4, "{a}");
        assert_eq!(coordinator_tag(d.path()), a);
        assert_eq!(tagged_id(&a, "t1r2-u-x"), format!("{a}-t1r2-u-x"));
        assert_eq!(tagged_id("", "t1r2-u-x"), "t1r2-u-x");
    }

    #[test]
    fn a_hold_with_no_record_yet_is_a_run_being_pushed() {
        let d = tempfile::tempdir().unwrap();
        let holds = d.path().join("remote-holds");
        let h = RemoteHold {
            key: "k".into(),
            label: "l".into(),
            units: units_for("ubuntu-latest", 1),
            record: d.path().join("late.remote"),
            ..Default::default()
        };
        write_hold(&holds, "late", &h);
        let w = wall_ms();
        // Young: listed, and a view reading it deletes nothing.
        assert_eq!(running_holds_at(&holds, w + 1000).len(), 1);
        assert_eq!(running_holds_at(&holds, w + 1000).len(), 1);
        assert!(hold_file(&holds, "late").exists());
        // Older than the window: not listed, but still not deleted by the reader.
        assert!(running_holds_at(&holds, w + ORPHAN_WINDOW_MS + 1000).is_empty());
        assert!(hold_file(&holds, "late").exists());
        // A hold from before the time was kept keeps the old rule.
        write_kv(
            &hold_file(&holds, "old"),
            &[
                ("key", "o".to_string()),
                ("units", "ubuntu-latest=1".to_string()),
                ("record", d.path().join("old.remote").display().to_string()),
            ],
        )
        .unwrap();
        assert_eq!(running_holds_at(&holds, w).len(), 1);
        assert!(!hold_file(&holds, "old").exists());
        // A collected record still removes its hold.
        let rec = d.path().join("done.remote");
        State {
            sha: "abc".into(),
            collected: true,
            ..Default::default()
        }
        .save(&rec);
        write_hold(
            &holds,
            "done",
            &RemoteHold {
                record: rec,
                key: "d".into(),
                units: units_for("ubuntu-latest", 1),
                ..Default::default()
            },
        );
        assert_eq!(running_holds_at(&holds, w).len(), 1);
        assert!(!hold_file(&holds, "done").exists());
    }

    #[test]
    fn reaping_keeps_a_young_recordless_hold_and_frees_an_old_one() {
        token();
        let d = tempfile::tempdir().unwrap();
        let r = repo();
        let holds = d.path().join("remote-holds");
        let rec = d.path().join("late.remote");
        write_hold(
            &holds,
            "late",
            &RemoteHold {
                key: "k".into(),
                record: rec.clone(),
                units: units_for("ubuntu-latest", 1),
                ..Default::default()
            },
        );
        let gh = FakeGh::new(&r, &r.wt.join("none.zip"), Mode::Normal);
        let c = clock();
        c.0.store(wall_ms(), Ordering::SeqCst);
        let s = site(&r, gh, c.clone(), false);
        assert!(!reap_hold_etag(&s, &holds, &rec, &mut None));
        assert!(hold_file(&holds, "late").exists());
        c.0.fetch_add(orphan_after_ms(&s) + 1000, Ordering::SeqCst);
        assert!(reap_hold_etag(&s, &holds, &rec, &mut None));
        assert!(!hold_file(&holds, "late").exists());
    }

    /// An adopted run: its ref pushed when the fake clock starts, its record saying it is out with
    /// run 4242, and its hold. Pushed "now", not at 0: a record pushed at 0 reads as queued for
    /// days, and the reaper cancels a run queued with no job past `QUEUED_NO_JOB_MS`.
    fn adopted(r: &Repo, logs: &Path, id: &str) -> (PathBuf, PathBuf) {
        let name = ref_name("proj", id);
        let sha = git_ok(&r.wt, &["rev-parse", "HEAD"]);
        git_ok(
            &r.wt,
            &["push", "-q", "origin", &format!("HEAD:refs/heads/{name}")],
        );
        let rec = record_path(logs, id);
        State {
            ref_name: name,
            sha,
            run_id: Some(4242),
            runs_on: "ubuntu-latest".into(),
            pushed_ms: CLOCK_START_MS,
            ..Default::default()
        }
        .save(&rec);
        let holds = logs.join("remote-holds");
        write_hold(
            &holds,
            id,
            &RemoteHold {
                key: id.into(),
                label: id.into(),
                units: units_for("ubuntu-latest", 1),
                record: rec.clone(),
                ..Default::default()
            },
        );
        (holds, rec)
    }

    #[test]
    fn a_hold_whose_run_completed_while_no_daemon_ran_is_freed_and_its_ref_deleted() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let mut gh = Arc::try_unwrap(FakeGh::new(&r, &zip, Mode::Normal))
            .ok()
            .unwrap();
        gh.queued = 0;
        gh.running = 0;
        let s = site(&r, Arc::new(gh), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let (holds, rec) = adopted(&r, logs.path(), "d1");
        assert_eq!(running_holds(&holds).len(), 1);
        assert!(reap_hold(&s, &holds, &rec));
        assert!(running_holds(&holds).is_empty());
        assert!(record_ended(&rec), "the record no longer counts as out");
        assert_eq!(refs(&r.bare), "", "the ref is deleted");
        // The result is still there for a call that attaches later.
        let st = State::load(&rec).unwrap();
        assert!(st.released && st.ref_deleted && !st.collected);
    }

    #[test]
    fn a_hold_whose_record_says_the_run_completed_is_freed_without_asking_github() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        // Every call to GitHub fails: the answer must come from the record.
        let s = site(&r, FakeGh::new(&r, &zip, Mode::Status(500)), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let (holds, rec) = adopted(&r, logs.path(), "c1");
        let mut st = State::load(&rec).unwrap();
        st.completed = true;
        st.save(&rec);
        assert!(matches!(look_at_run(&s, &rec, None), Look::Over(_)));
        assert!(reap_hold(&s, &holds, &rec));
        assert!(running_holds(&holds).is_empty());
        let st = State::load(&rec).unwrap();
        assert!(st.released && st.ref_deleted && st.completed);
    }

    #[test]
    fn a_cancel_pending_record_of_a_completed_run_is_settled_without_a_cancel() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        // GitHub answers a cancel of the run with 409, as it does for a completed one.
        *gh.cancel_409.lock().unwrap() = vec![4242];
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let (_, rec) = adopted(&r, logs.path(), "c2");
        let mut st = State::load(&rec).unwrap();
        st.completed = true;
        st.cancel_pending = true;
        st.save(&rec);
        let said = settle_pending(&s, &rec, 0).expect("settled");
        assert!(said.contains("cancelled"), "{said}");
        assert!(gh.cancels.lock().unwrap().is_empty(), "no cancel was asked");
        assert!(!rec.exists());
        assert_eq!(refs(&r.bare), "");
    }

    #[test]
    fn a_409_that_says_the_run_is_completed_is_not_a_failed_cancel() {
        assert!(cancel_refused_as_over(
            "Invalid: HTTP 409: Cannot cancel a workflow run that is completed."
        ));
        assert!(!cancel_refused_as_over(
            "Invalid: HTTP 409: Cannot cancel a workflow run that has not been queued yet."
        ));
        assert!(!cancel_refused_as_over("HTTP 502: bad gateway"));
    }

    #[test]
    fn a_hold_whose_run_github_says_is_not_found_is_released() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let s = site(&r, FakeGh::new(&r, &zip, Mode::Status(404)), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let (holds, rec) = adopted(&r, logs.path(), "n4");
        match look_at_run(&s, &rec, None) {
            Look::Over(why) => assert_eq!(why, "GitHub has no such run"),
            _ => panic!("a 404 is over"),
        }
        assert!(reap_hold(&s, &holds, &rec));
        assert!(running_holds(&holds).is_empty());
        assert!(record_ended(&rec));
    }

    #[test]
    fn a_hold_with_no_site_is_over_once_old() {
        let now = 10 * ORPHAN_WINDOW_MS;
        assert!(matches!(
            no_site_look(Some(now - 1000), now),
            Look::Active(_)
        ));
        assert!(matches!(
            no_site_look(Some(now - ORPHAN_WINDOW_MS), now),
            Look::Over(_)
        ));
        assert!(matches!(no_site_look(None, now), Look::Over(_)));
    }

    #[test]
    fn a_reaper_that_panics_leaves_its_busy_flag_clear() {
        static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
        let r = std::panic::catch_unwind(|| {
            let _busy = BusyGuard(&BUSY);
            panic!("reaper blew up");
        });
        assert!(r.is_err());
        assert!(!BUSY.load(Ordering::SeqCst));
    }

    #[test]
    fn a_hold_with_no_run_on_github_is_kept_while_young_and_freed_once_old() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        // Nothing was dispatched: GitHub lists no run for the commit.
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let clk = clock();
        let s = site(&r, gh, clk.clone(), false);
        let logs = tempfile::tempdir().unwrap();
        let (holds, rec) = adopted(&r, logs.path(), "d9");
        let mut st = State::load(&rec).unwrap();
        st.run_id = None;
        st.pushed_ms = clk.now_ms();
        st.save(&rec);
        assert!(
            !reap_hold(&s, &holds, &rec),
            "a fresh push may still get its run"
        );
        assert_eq!(running_holds(&holds).len(), 1);
        clk.sleep(orphan_after_ms(&s) - 1);
        assert!(!reap_hold(&s, &holds, &rec), "not yet past the window");
        clk.sleep(1);
        assert!(
            reap_hold(&s, &holds, &rec),
            "no run was ever made: the unit is freed"
        );
        assert!(running_holds(&holds).is_empty());
        assert!(record_ended(&rec), "the record no longer counts as out");
        assert_eq!(refs(&r.bare), "", "the ref is deleted");
    }

    #[test]
    fn a_run_queued_at_github_with_no_job_past_the_limit_is_cancelled_and_its_record_closed() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let clk = clock();
        let s = site(&r, gh.clone(), clk.clone(), false);
        let logs = tempfile::tempdir().unwrap();
        let (holds, rec) = adopted(&r, logs.path(), "d24");
        let mut st = State::load(&rec).unwrap();
        st.pushed_ms = clk.now_ms();
        st.picked_ms = None;
        st.save(&rec);
        assert!(
            !reap_hold(&s, &holds, &rec),
            "queued for a short while only"
        );
        clk.sleep(QUEUED_NO_JOB_MS);
        assert!(reap_hold(&s, &holds, &rec));
        assert!(!rec.exists(), "its record is closed");
        assert!(running_holds(&holds).is_empty());
        assert!(
            !gh.cancels.lock().unwrap().is_empty(),
            "GitHub was asked to cancel it"
        );
    }

    #[test]
    fn a_hold_whose_run_is_still_going_is_kept() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let mut gh = Arc::try_unwrap(FakeGh::new(&r, &zip, Mode::Normal))
            .ok()
            .unwrap();
        gh.queued = 0;
        gh.running = 1000;
        let s = site(&r, Arc::new(gh), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let (holds, rec) = adopted(&r, logs.path(), "d2");
        assert!(!reap_hold(&s, &holds, &rec));
        assert_eq!(running_holds(&holds).len(), 1);
        assert!(refs(&r.bare).contains("d2"));
    }

    #[test]
    fn an_unwanted_run_is_cancelled_its_hold_removed_and_its_ref_deleted() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let (holds, rec) = adopted(&r, logs.path(), "t7r9-check-cargo-workspace0");
        cancel_hold(&s, &holds, &rec);
        assert_eq!(gh.cancels.lock().unwrap().len(), 1);
        assert!(running_holds(&holds).is_empty());
        assert!(!rec.exists());
        assert_eq!(refs(&r.bare), "");
    }

    #[test]
    fn a_replaced_step_attempt_is_cancelled_and_gives_its_unit_back_and_the_newer_one_stays() {
        // #1074: after a restart the step cancels the attempt a retry replaced (the same call
        // `suites::recover_attempts` makes); the retry it attaches to keeps its hold.
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let (holds, old) = adopted(&r, logs.path(), "t7r9-u-unit");
        let (_, newer) = adopted(&r, logs.path(), "t7r9-u1700000000000-unit");
        assert_eq!(running_holds(&holds).len(), 2);
        cancel_hold(&s, &holds, &old);
        assert_eq!(gh.cancels.lock().unwrap().len(), 1, "one run cancelled");
        assert!(record_ended(&old) && !old.exists());
        let left = running_holds(&holds);
        assert_eq!(left.len(), 1, "only the older attempt's unit came back");
        assert_eq!(left[0].record, newer);
        assert!(!record_ended(&newer));
    }

    #[test]
    fn a_superseded_check_is_cancelled_queued_or_in_progress_and_its_hold_is_gone() {
        token();
        for (id, picked) in [
            ("t7r9-check-cargo-workspace0", None),
            ("t7r9-check-cargo-workspace1", Some(1)),
        ] {
            let r = repo();
            let t = tempfile::tempdir().unwrap();
            let zip = artifact(t.path(), GREEN, 0, None);
            let gh = FakeGh::new(&r, &zip, Mode::Normal);
            let s = site(&r, gh.clone(), clock(), false);
            let logs = tempfile::tempdir().unwrap();
            let (holds, rec) = adopted(&r, logs.path(), id);
            let mut st = State::load(&rec).unwrap();
            st.picked_ms = picked;
            st.save(&rec);
            assert!(!record_ended(&rec));
            cancel_hold(&s, &holds, &rec);
            assert_eq!(gh.cancels.lock().unwrap().len(), 1, "{id}");
            assert!(record_ended(&rec), "{id}: the units come back");
            assert!(running_holds(&holds).is_empty(), "{id}");
            assert_eq!(refs(&r.bare), "", "{id}");
        }
    }

    #[test]
    fn the_reaper_names_a_check_whose_record_says_superseded_or_delivered() {
        let dir = tempfile::tempdir().unwrap();
        let mut adopted = vec![];
        for (n, kv) in [
            (
                "a",
                vec![
                    ("key", "k"),
                    ("delivered", "1"),
                    ("superseded", "t7r9-check-cargo-workspace3"),
                ],
            ),
            ("b", vec![("key", "k"), ("delivered", "1")]),
            ("c", vec![("key", "k"), ("delivered", "0")]),
        ] {
            let id = format!("t7r9-check-{n}0");
            let kv: Vec<(&str, String)> = kv.into_iter().map(|(a, b)| (a, b.to_string())).collect();
            write_kv(&dir.path().join(format!("{id}.check")), &kv).unwrap();
            adopted.push((id.clone(), dir.path().join(format!("{id}.remote"))));
        }
        // Prefixes differ, so none is "newer"; the task's open run is this one for all.
        let got = unwanted(&adopted, &|_| Some(9));
        let names: Vec<String> = got
            .iter()
            .map(|p| p.file_stem().unwrap().to_str().unwrap().to_string())
            .collect();
        assert_eq!(names, vec!["t7r9-check-a0", "t7r9-check-b0"]);
    }

    #[test]
    fn checks_of_a_landed_task_or_an_older_run_or_superseded_are_unwanted() {
        let rec = |id: &str| (id.to_string(), PathBuf::from(format!("/x/{id}.remote")));
        let adopted = vec![
            rec("t7r9-check-cargo-workspace0"),
            rec("t7r9-check-cargo-workspace1"),
            rec("t7r9-check-cargo-workspace2"),
            rec("t7r9-check-other0"),
            rec("t8r3-check-cargo-workspace0"),
            ("task 9".to_string(), PathBuf::from("/x/step.remote")),
            ("debt-1".to_string(), PathBuf::from("/x/debt.remote")),
        ];
        // Task 7's open run is 9; task 8 has landed; task 9 has none.
        let open = |t: u64| (t == 7).then_some(9);
        let got: Vec<String> = unwanted(&adopted, &open)
            .iter()
            .map(|p| p.file_stem().unwrap().to_str().unwrap().to_string())
            .collect();
        assert_eq!(
            got,
            vec![
                "t7r9-check-cargo-workspace0",
                "t7r9-check-cargo-workspace1",
                "t8r3-check-cargo-workspace0",
                "step"
            ]
        );
    }

    /// A fake GitHub whose run stays queued, and a clock.
    fn queued_gh(r: &Repo) -> (Arc<FakeGh>, Arc<FakeClock>) {
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let mut gh = Arc::try_unwrap(FakeGh::new(r, &zip, Mode::Normal))
            .ok()
            .unwrap();
        gh.queued = 1000;
        (Arc::new(gh), clock())
    }

    #[allow(clippy::too_many_arguments)]
    fn pass(
        r: &Repo,
        gh: &Arc<FakeGh>,
        clk: &Arc<FakeClock>,
        adopted: &[(String, PathBuf)],
        live: &[(String, PathBuf)],
        holds: &Path,
        memo: &mut ReapMemo,
        quota_wait: Option<u64>,
    ) -> Vec<String> {
        reap_pass(
            adopted,
            live,
            &|t| (t == 7).then_some(9),
            &|_| Some(site(r, gh.clone(), clk.clone(), false)),
            holds,
            memo,
            clk.now_ms(),
            120,
            quota_wait,
        )
    }

    #[test]
    fn an_adopted_run_an_open_call_has_run_again_is_cancelled_and_the_newer_one_kept() {
        token();
        let r = repo();
        let (gh, clk) = queued_gh(&r);
        let logs = tempfile::tempdir().unwrap();
        let (holds, old) = adopted(&r, logs.path(), "t7r9-check-cargo-workspace-build19");
        // The replayed call's run was started by this daemon: a hold, not adopted.
        let (_, new) = adopted(&r, logs.path(), "t7r9-check-cargo-workspace-build20");
        let ad = vec![(
            "t7r9-check-cargo-workspace-build19".to_string(),
            old.clone(),
        )];
        let live = vec![(
            "t7r9-check-cargo-workspace-build20".to_string(),
            new.clone(),
        )];
        let mut memo = ReapMemo::default();
        let done = pass(&r, &gh, &clk, &ad, &live, &holds, &mut memo, None);
        assert_eq!(done.len(), 1, "{done:?}");
        assert!(done[0].contains("superseded by t7r9-check-cargo-workspace-build20"));
        assert_eq!(gh.cancels.lock().unwrap().len(), 1);
        assert!(!old.exists(), "the older record ends");
        assert!(new.exists(), "the newer run is kept");
        let kept: Vec<PathBuf> = running_holds(&holds)
            .into_iter()
            .map(|h| h.record)
            .collect();
        assert_eq!(kept, vec![new]);
    }

    /// A run a newer check took over (#1253) is judged like an adopted one: cancelled, record
    /// and hold gone, when its check record says superseded; kept when the new call attached.
    #[test]
    fn a_taken_over_run_is_cancelled_unless_the_new_call_attaches_to_it() {
        token();
        let r = repo();
        let (gh, clk) = queued_gh(&r);
        let logs = tempfile::tempdir().unwrap();
        let (holds, gone) = adopted(&r, logs.path(), "t7r9-check-cargo-workspace-build19");
        let (_, kept) = adopted(&r, logs.path(), "t7r9-check-cargo-workspace-other3");
        std::fs::write(gone.with_extension("check"), "superseded=1\n").unwrap();
        let b = crate::sched::tests::runner_broker(logs.path(), 4, 1, 0);
        b.adopt_remote(&running_holds(&holds));
        assert!(b.take_over_remote_where(&|k| k.starts_with("t7r9-check-cargo-workspace")));
        assert!(b.adopted_remote().is_empty());
        let ad = b.taken_over_remote();
        assert_eq!(ad.len(), 2);
        let mut memo = ReapMemo::default();
        let done = pass(&r, &gh, &clk, &ad, &[], &holds, &mut memo, None);
        assert_eq!(done.len(), 1, "{done:?}");
        assert!(!gone.exists() && kept.exists());
        let left: Vec<PathBuf> = running_holds(&holds)
            .into_iter()
            .map(|h| h.record)
            .collect();
        assert_eq!(left, vec![kept]);
    }

    fn out_record(
        logs: &Path,
        id: &str,
        shards: u32,
        dispatched: bool,
        completed: bool,
    ) -> PathBuf {
        let rec = record_path(logs, id);
        State {
            ref_name: format!("mason/run/proj/{id}"),
            sha: "abc".into(),
            runs_on: "ubuntu-latest".into(),
            dispatched,
            completed,
            shards: (1..=shards).collect(),
            ..Default::default()
        }
        .save(&rec);
        rec
    }

    /// #1957: the guard counts a dispatched, uncompleted run no lease holds, with its shard
    /// units; a completed, collected, released or undispatched one is left alone.
    #[test]
    fn reconcile_adopts_a_dispatched_uncompleted_run_with_no_holder() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("t").join("1688");
        std::fs::create_dir_all(&logs).unwrap();
        let out = out_record(&logs, "t1688r1-check-exit-scripts3", 4, true, false);
        out_record(&logs, "t1688r1-check-done0", 2, true, true);
        out_record(&logs, "t1688r1-check-fresh0", 2, false, false);
        let gone = out_record(&logs, "t1688r1-check-gone0", 2, true, false);
        let mut st = State::load(&gone).unwrap();
        st.released = true;
        st.save(&gone);
        let col = out_record(&logs, "t1688r1-check-col0", 2, true, false);
        let mut st = State::load(&col).unwrap();
        st.collected = true;
        st.save(&col);
        let b = crate::sched::tests::runner_broker(root.path(), 18, 1, 0);
        let found = reconcile_out_runs_in(&b, std::slice::from_ref(&logs));
        assert_eq!(found, vec![out.clone()]);
        assert_eq!(
            b.adopted_remote(),
            vec![("t1688r1-check-exit-scripts3".to_string(), out.clone())]
        );
        assert_eq!(
            b.lease_units_of_adopted(&out),
            units_for("ubuntu-latest", 4)
        );
        // A second pass counts nothing twice.
        assert!(reconcile_out_runs_in(&b, std::slice::from_ref(&logs)).is_empty());
        // The run completing frees the units at the next probe.
        let mut st = State::load(&out).unwrap();
        st.collected = true;
        st.save(&out);
        b.probe_remote_for_test();
        assert!(b.adopted_remote().is_empty());
    }

    /// #1957: a grant that holds the run's units (or gave some back as jobs finished) is a
    /// holder, so the reconcile does not count the run twice; an empty one is not.
    #[test]
    fn a_grant_holding_units_is_a_holder_and_an_empty_one_is_not() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("t").join("7");
        std::fs::create_dir_all(&logs).unwrap();
        let id = "t7r1-check-held-grant0";
        let out = out_record(&logs, id, 2, true, false);
        let grant = Grant::borrowed(None, units_for("ubuntu-latest", 2));
        grant.note_hold(&root.path().join("remote-holds"), id);
        assert!(grant.holds_for(&units_for("ubuntu-latest", 2)));
        let b = crate::sched::tests::runner_broker(root.path(), 18, 1, 0);
        assert!(reconcile_out_runs_in(&b, std::slice::from_ref(&logs)).is_empty());
        let empty = Grant::attached();
        empty.note_hold(&root.path().join("remote-holds"), id);
        assert!(!empty.holds_for(&units_for("ubuntu-latest", 2)));
        assert_eq!(reconcile_out_runs_in(&b, &[logs]), vec![out]);
    }

    /// #1957: an undispatched run is pushed only once its grant holds its units.
    #[test]
    fn a_grant_without_its_units_is_not_pushed_with() {
        let st = State {
            runs_on: "ubuntu-latest".into(),
            shards: vec![1, 2],
            ..Default::default()
        };
        let held = Grant::borrowed(None, units_for("ubuntu-latest", 2));
        assert_eq!(ensure_units_held(&held, &st, "x", &|| None), Held::Yes);
        assert!(!Grant::attached().holds_for(&units_for("ubuntu-latest", 2)));
    }

    #[test]
    fn the_newest_wanted_adopted_run_is_not_cancelled() {
        token();
        let r = repo();
        let (gh, clk) = queued_gh(&r);
        let logs = tempfile::tempdir().unwrap();
        let (holds, rec) = adopted(&r, logs.path(), "t7r9-check-cargo-workspace-build20");
        let ad = vec![(
            "t7r9-check-cargo-workspace-build20".to_string(),
            rec.clone(),
        )];
        let mut memo = ReapMemo::default();
        let done = pass(&r, &gh, &clk, &ad, &[], &holds, &mut memo, None);
        assert!(done.is_empty(), "{done:?}");
        assert!(gh.cancels.lock().unwrap().is_empty());
        assert!(rec.exists());
        assert_eq!(running_holds(&holds).len(), 1);
    }

    #[test]
    fn an_older_test_step_attempt_beside_a_newer_one_is_cancelled() {
        token();
        let r = repo();
        let (gh, clk) = queued_gh(&r);
        let logs = tempfile::tempdir().unwrap();
        let (holds, old) = adopted(&r, logs.path(), "t7r9-u-unit");
        let (_, new) = adopted(&r, logs.path(), "t7r9-u1700000000000-unit");
        let ad = vec![("task 7".to_string(), old.clone())];
        let live = vec![("task 7".to_string(), new.clone())];
        let mut memo = ReapMemo::default();
        let done = pass(&r, &gh, &clk, &ad, &live, &holds, &mut memo, None);
        assert_eq!(done.len(), 1, "{done:?}");
        assert!(!old.exists() && new.exists());
    }

    #[test]
    fn adopted_holds_are_not_asked_about_again_before_their_next_time() {
        token();
        let r = repo();
        let (gh, clk) = queued_gh(&r);
        let logs = tempfile::tempdir().unwrap();
        let (holds, rec) = adopted(&r, logs.path(), "t7r9-check-cargo-workspace-build20");
        let ad = vec![("t7r9-check-cargo-workspace-build20".to_string(), rec)];
        let mut memo = ReapMemo::default();
        let looks = || *gh.looks.lock().unwrap();
        pass(&r, &gh, &clk, &ad, &[], &holds, &mut memo, None);
        assert_eq!(looks(), 1);
        clk.sleep(30_000);
        pass(&r, &gh, &clk, &ad, &[], &holds, &mut memo, None);
        clk.sleep(60_000);
        pass(&r, &gh, &clk, &ad, &[], &holds, &mut memo, None);
        assert_eq!(looks(), 1, "no look before the next time");
        clk.sleep(30_000);
        pass(&r, &gh, &clk, &ad, &[], &holds, &mut memo, None);
        assert_eq!(looks(), 2);
        assert_eq!(memo.etag.len(), 1, "the ETag of the last look is kept");
    }

    #[test]
    fn nothing_is_sent_while_the_quota_is_used_up() {
        token();
        let r = repo();
        let (gh, clk) = queued_gh(&r);
        let logs = tempfile::tempdir().unwrap();
        let (holds, old) = adopted(&r, logs.path(), "t7r9-check-cargo-workspace-build19");
        let (_, new) = adopted(&r, logs.path(), "t7r9-check-cargo-workspace-build20");
        let ad = vec![
            ("a".to_string(), old.clone()),
            ("b".to_string(), new.clone()),
        ];
        let mut memo = ReapMemo::default();
        let done = pass(&r, &gh, &clk, &ad, &[], &holds, &mut memo, Some(600));
        assert!(done.is_empty());
        assert!(gh.requests().is_empty(), "{:?}", gh.requests());
        assert!(old.exists() && new.exists());
        // The quota back: the older one is cancelled.
        let done = pass(&r, &gh, &clk, &ad, &[], &holds, &mut memo, None);
        assert_eq!(done.len(), 1, "{done:?}");
    }

    const HUNG_OUT: &str = "test a ... ok\ntest holds_one has been running for over 60 seconds\ntest holds_two has been running for over 60 seconds\ntest holds_two ... ok\n";

    #[test]
    fn a_run_past_its_limit_keeps_the_artifact_output_and_names_the_unfinished_tests() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), HUNG_OUT, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Hung);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let Outcome::Done(f) =
            execute(&s, &spec("x9"), logs.path(), &|| None, &Grant::test()).unwrap()
        else {
            panic!("not done");
        };
        assert!(f.timed_out);
        assert!(f.output.starts_with("test a ... ok\n"), "{}", f.output);
        assert!(f
            .output
            .contains("the run was cancelled after its limit of 600 s"));
        assert!(
            f.output.contains("never finished: holds_one\n"),
            "{}",
            f.output
        );
        assert!(!f.output.contains("never finished: holds_one, holds_two"));
        assert_eq!(gh.cancels.lock().unwrap().len(), 1);
    }

    /// A run of `mode` picked up, after which every request is refused for the quota until past
    /// its limit of 600 s.
    fn blacked_out(mode: Mode, id: &str) -> (Finished, Arc<FakeGh>) {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), HUNG_OUT, 0, None);
        let gh = FakeGh::new(&r, &zip, mode);
        let clk = clock();
        *gh.blackout.lock().unwrap() = Some(Blackout {
            status: 429,
            clock: clk.clone(),
            looks: 2,
            len_ms: 900_000,
            until: None,
        });
        let s = site(&r, gh.clone(), clk, false);
        let logs = tempfile::tempdir().unwrap();
        let Outcome::Done(f) =
            execute(&s, &spec(id), logs.path(), &|| None, &Grant::test()).unwrap()
        else {
            panic!("not done");
        };
        assert!(gh
            .blackout
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .until
            .is_some());
        (f, gh)
    }

    fn cancels_sent(gh: &FakeGh) -> usize {
        let sent = gh.requests();
        sent.iter().filter(|q| q.ends_with("/cancel")).count()
    }

    #[test]
    fn a_run_that_ended_while_the_quota_refused_requests_is_collected_not_timed_out() {
        let (f, gh) = blacked_out(Mode::Normal, "q1");
        assert!(!f.timed_out && f.code == 0, "{}", f.output);
        assert_eq!(f.output, HUNG_OUT);
        assert_eq!(cancels_sent(&gh), 0);
    }

    #[test]
    fn a_run_still_going_when_the_quota_is_back_past_its_limit_is_cut_off() {
        let (f, gh) = blacked_out(Mode::Hung, "q2");
        assert!(f.timed_out);
        assert!(f
            .output
            .contains("the run was cancelled after its limit of 600 s"));
        assert_eq!(cancels_sent(&gh), 1);
    }

    /// A run left (a detached stop) once picked up and attached to again past its limit, when
    /// `then` has set what GitHub answers from there on.
    fn taken_over_past_its_limit(
        id: &str,
        then: impl FnOnce(&Repo, &Path, Arc<FakeGh>) -> Arc<FakeGh>,
    ) -> (Result<Outcome, Fail>, Arc<FakeGh>) {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), HUNG_OUT, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let clk = clock();
        let s = site(&r, gh.clone(), clk.clone(), false);
        let logs = tempfile::tempdir().unwrap();
        let picked = || (*gh.looks.lock().unwrap() >= 2).then_some(StopWhy::Detached);
        let left = execute(&s, &spec(id), logs.path(), &picked, &Grant::test()).unwrap();
        assert!(matches!(left, Outcome::Stopped(StopWhy::Detached)));
        clk.sleep(900_000);
        let gh = then(&r, &zip, gh.clone());
        let s = site(&r, gh.clone(), clk, false);
        let got = execute(&s, &spec(id), logs.path(), &|| None, &Grant::test());
        (got, gh)
    }

    #[test]
    fn a_run_taken_over_past_its_limit_that_ended_green_is_collected() {
        // The second time its artifact answers late: a run seen to have ended is not cut off.
        for (id, late) in [("q3", 0), ("q4", 1)] {
            let (got, gh) = taken_over_past_its_limit(id, |_, _, gh| {
                *gh.download_fails.lock().unwrap() = late;
                gh
            });
            let Ok(Outcome::Done(f)) = got else {
                panic!("not done");
            };
            assert!(!f.timed_out && f.code == 0, "{id}: {}", f.output);
            assert_eq!(f.output, HUNG_OUT, "{id}");
            assert_eq!(cancels_sent(&gh), 0, "{id}");
        }
    }

    #[test]
    fn a_run_taken_over_past_its_limit_that_github_never_answers_for_ends_as_an_outage() {
        let (got, _) =
            taken_over_past_its_limit("q5", |r, zip, _| FakeGh::new(r, zip, Mode::Status(502)));
        let Err(Fail::Environmental(why)) = got else {
            panic!("not an outage");
        };
        assert!(why.contains("GitHub did not answer"), "{why}");
    }

    #[test]
    fn a_run_cancelled_at_its_limit_writes_the_result_files_its_artifact_holds() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), HUNG_OUT, 0, Some(("covmap-shard-1.kv", "one")));
        let gh = FakeGh::new(&r, &zip, Mode::Hung);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let mut sp = spec("x9r");
        sp.results_file = Some("covmap-shard-*.kv".into());
        let Outcome::Done(f) = execute(&s, &sp, logs.path(), &|| None, &Grant::test()).unwrap()
        else {
            panic!("not done");
        };
        assert!(f.timed_out);
        assert_eq!(
            std::fs::read_to_string(r.wt.join("covmap-shard-1.kv")).unwrap(),
            "one"
        );
    }

    #[test]
    fn a_cut_run_writes_the_finished_shards_result_files_into_the_checkout() {
        let d = tempfile::tempdir().unwrap();
        let files: Files = vec![
            (PathBuf::from("covmap-shard-2.kv"), b"two".to_vec()),
            (PathBuf::from("covmap-shard-5.kv"), b"five".to_vec()),
        ];
        write_results(d.path(), &files);
        assert_eq!(
            std::fs::read_to_string(d.path().join("covmap-shard-2.kv")).unwrap(),
            "two"
        );
        assert_eq!(
            std::fs::read_to_string(d.path().join("covmap-shard-5.kv")).unwrap(),
            "five"
        );
        // What an artifact of a cut shard holds is read from its `results` directory.
        let into = d.path().join("files-3");
        std::fs::create_dir_all(into.join("results")).unwrap();
        std::fs::write(into.join("results/covmap-shard-3.kv"), "three").unwrap();
        assert_eq!(
            cut_results(&into),
            vec![(PathBuf::from("covmap-shard-3.kv"), b"three".to_vec())]
        );
    }

    #[test]
    fn a_run_the_step_limit_stopped_is_timed_out_with_its_output_not_a_run_without_a_result() {
        token();
        let r = repo();
        let zip = cut_artifact(r._t.path(), HUNG_OUT);
        let gh = FakeGh::new(&r, &zip, Mode::StepTimeout);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let Outcome::Done(f) =
            execute(&s, &spec("st1"), logs.path(), &|| None, &Grant::test()).unwrap()
        else {
            panic!("not done");
        };
        assert!(f.timed_out && f.code == -1 && f.signal == 9);
        assert!(f.output.starts_with("test a ... ok\n"), "{}", f.output);
        assert!(f
            .output
            .contains("the run was cancelled after its limit of 600 s"));
        assert!(
            f.output.contains("never finished: holds_one\n"),
            "{}",
            f.output
        );
        assert!(
            gh.cancels.lock().unwrap().is_empty(),
            "it had ended already"
        );
    }

    /// `run_retrying` of a run on one runner of `wanted` that GitHub stops at the step limit.
    fn step_timeout_retry(wanted: u32, fallback: bool) -> (Retried, usize) {
        token();
        let r = repo();
        let zip = cut_artifact(r._t.path(), "test a ... ok\n");
        let gh = FakeGh::new(&r, &zip, Mode::StepTimeout);
        let s = site(&r, gh.clone(), clock(), fallback);
        let said = Mutex::new(vec![]);
        let dir = r._t.path().join("runs");
        let mut sp = spec("st2");
        sp.shards_wanted = wanted;
        let out = run_retrying(
            &s,
            &sp,
            &dir,
            &|| None,
            &|t| said.lock().unwrap().push(t.to_string()),
            &Grant::test(),
        );
        let pushes = gh.dispatches.lock().unwrap().len();
        ((out, gh, said.into_inner().unwrap()), pushes)
    }

    #[test]
    fn a_short_run_that_hit_the_step_limit_is_not_pushed_again_as_the_same_shape() {
        // 1 runner of 2 wanted (fewest 1): it ran, hit the limit, and goes to this Mac.
        let ((out, _, said), pushes) = step_timeout_retry(2, true);
        let (o, notes) = out.unwrap();
        assert!(o.is_none(), "the caller runs it here");
        assert_eq!(pushes, 1, "pushed once, not again");
        assert!(
            notes[0].contains("hit the runner's limit on 1 of 2 shards; not running it again"),
            "{notes:?}"
        );
        assert_eq!(said, notes);
        // Without a fallback it is an environmental error with the same wording.
        let ((out, _, _), pushes) = step_timeout_retry(2, false);
        let e = out.unwrap_err();
        assert!(
            environmental(&e).unwrap().contains("not running it again"),
            "{e}"
        );
        assert_eq!(pushes, 1);
    }

    #[test]
    fn a_run_with_its_full_runners_that_hit_the_step_limit_keeps_its_one_retry() {
        let ((out, _, _), pushes) = step_timeout_retry(1, false);
        let e = out.unwrap_err();
        assert!(environmental(&e).unwrap().contains("; then "), "{e}");
        assert_eq!(pushes, 2, "the one retry on GitHub");
    }

    #[test]
    fn a_split_run_whose_lease_was_granted_one_unit_is_not_pushed() {
        token();
        let r = repo();
        let zip = artifact(r._t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh.clone(), clock(), false);
        let dir = r._t.path().join("runs");
        let sg = short_grant();
        // Split for four shards when it was built; the lease it holds now was granted one.
        let mut sp = spec("sh4");
        sp.shards = 4;
        sp.shard_command = Some("shard-cmd".into());
        sp.shard_lists = vec![vec![]; 4];
        let why = short_grant_why(&sp, &sg.grant).unwrap();
        assert!(why.contains("granted 1 of 4 runner units"), "{why}");
        let out = execute_sharded(&s, &sp, &dir, &|| None, &sg.grant);
        assert!(matches!(out, Err(Fail::Environmental(w)) if w.contains("granted 1 of 4")));
        assert!(gh.dispatches.lock().unwrap().is_empty());
    }

    #[test]
    fn the_test_steps_exit_scripts_split_carries_the_shards_it_wanted() {
        let lists = |n: u32| vec![vec![]; n as usize];
        let one = split_for_grant(spec("e"), 4, "shard-cmd", Some(1), false, lists);
        assert_eq!((one.shards_wanted, one.shards), (4, 0));
        assert!(one.too_few_runners().is_some());
        let two = split_for_grant(spec("e"), 4, "shard-cmd", Some(2), false, lists);
        assert_eq!((two.shards_wanted, two.shards), (4, 2));
        assert!(two.too_few_runners().is_none());
    }

    #[test]
    fn a_run_granted_too_few_runners_is_never_pushed() {
        token();
        let r = repo();
        let zip = artifact(r._t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh.clone(), clock(), true);
        let dir = r._t.path().join("runs");
        let mut sp = spec("st3");
        sp.shards_wanted = 8;
        let (o, notes) = run_retrying(&s, &sp, &dir, &|| None, &|_| {}, &Grant::test()).unwrap();
        assert!(o.is_none());
        assert!(
            notes[0].contains("granted 1 of 8 runner units"),
            "{notes:?}"
        );
        assert!(gh.dispatches.lock().unwrap().is_empty());
    }

    #[test]
    fn a_refused_or_fallen_back_run_with_an_emptied_lease_asks_for_no_units_and_holds_none() {
        use crate::sched::tests::{is_held, queue_gha, runner_broker};
        token();
        for fallback in [false, true] {
            let r = repo();
            let zip = artifact(r._t.path(), GREEN, 0, None);
            let gh = FakeGh::new(&r, &zip, Mode::Normal);
            let s = site(&r, gh.clone(), clock(), fallback);
            let dir = r._t.path().join("runs");
            let bdir = tempfile::tempdir().unwrap();
            let b = runner_broker(bdir.path(), 2, 1, 0);
            let lease = b
                .acquire(
                    mason_core::TaskId(1),
                    "#1 test step",
                    mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                    mason_scheduler::Needs::of(&[("gha", 2)]),
                    &|| true,
                    &mut |_| {},
                )
                .unwrap();
            let grant = Grant::of(lease);
            // An earlier run of the same lease finished all its jobs: nothing is held.
            grant.give(&units_of(2));
            assert!(grant.units().is_empty());
            let mut sp = spec("rf");
            sp.shards_wanted = 8;
            let refused = execute_sharded(&s, &sp, &dir, &|| None, &grant);
            assert!(matches!(refused, Err(Fail::Environmental(_))));
            let r = run_retrying(&s, &sp, &dir, &|| None, &|_| {}, &grant);
            if fallback {
                assert!(r.unwrap().0.is_none(), "it runs on this Mac");
            } else {
                assert!(r.is_err());
            }
            // Nothing was pushed, nothing waits for units, and the grant holds none.
            assert!(gh.dispatches.lock().unwrap().is_empty());
            assert_eq!(b.gha_waiting(), 0);
            assert!(grant.units().is_empty());
            // So the whole pool is free for the next in line.
            let next = queue_gha(&b, 5);
            assert!(is_held(&b, next));
        }
    }

    #[test]
    fn the_fewest_runners_is_half_the_shards_and_a_grant_below_it_is_refused() {
        let lists = |n: u32| vec![vec![]; n as usize];
        let mk = |granted| split_for_grant(spec("m"), 8, "c", granted, false, lists);
        assert!(mk(Some(1)).too_few_runners().is_some());
        assert!(mk(Some(3)).too_few_runners().is_some());
        let five = mk(Some(5));
        assert_eq!(five.shards, 5);
        assert!(five.too_few_runners().is_none());
        assert!(mk(Some(4)).too_few_runners().is_none());
        let all = mk(None);
        assert_eq!(all.shards, 8);
        assert!(all.too_few_runners().is_none());
        // A suite of two or one shards can always run on one runner.
        let two = split_for_grant(spec("m"), 2, "c", Some(1), false, lists);
        assert!(two.too_few_runners().is_none());
        assert_eq!((min_shards(8), min_shards(3), min_shards(1)), (4, 2, 1));
    }

    #[test]
    fn a_run_past_its_limit_whose_artifact_never_comes_keeps_only_the_cut_off_line() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), HUNG_OUT, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::HungNoArtifact);
        let s = site(&r, gh, clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let Outcome::Done(f) =
            execute(&s, &spec("x10"), logs.path(), &|| None, &Grant::test()).unwrap()
        else {
            panic!("not done");
        };
        assert!(f.timed_out);
        assert_eq!(
            f.output,
            "(the run was cancelled after its limit of 600 s on the runner)\n"
        );
    }

    #[test]
    fn no_runner_within_the_pickup_timeout_is_a_wait_charged_to_no_task() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let clk = clock();
        let s = site(&r, gh.clone(), clk.clone(), false);
        let logs = tempfile::tempdir().unwrap();
        let start = clk.now_ms();
        let e = run_or_fallback(&s, &spec("x7"), logs.path(), &|| None, &Grant::test())
            .err()
            .unwrap();
        let why = environmental(&e).expect("environmental").to_string();
        assert!(why.contains("no runner picked up"), "{why}");
        // Driven by the injected clock: twenty minutes passed on it, none on the wall.
        assert!(clk.now_ms() - start >= 1_200_000);
        assert_eq!(gh.cancels.lock().unwrap().len(), 1);
        assert_eq!(refs(&r.bare), "");
        // With `fallback = "local"` the same run takes the local path.
        let r2 = repo();
        let gh2 = FakeGh::new(&r2, &zip, Mode::NeverPicked);
        let s2 = site(&r2, gh2, clock(), true);
        let out = run_or_fallback(&s2, &spec("x7"), logs.path(), &|| None, &Grant::test()).unwrap();
        assert!(out.is_none());
    }

    /// #3912: a run left before this process read it, and attached to again long past the
    /// pickup timeout (masond was down), is read before it is judged: one that finished is
    /// collected.
    #[test]
    fn a_resumed_run_older_than_the_pickup_timeout_that_finished_is_collected() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let clk = clock();
        let s = site(&r, gh.clone(), clk.clone(), false);
        let logs = tempfile::tempdir().unwrap();
        let down = || (!gh.dispatches.lock().unwrap().is_empty()).then_some(StopWhy::Detached);
        let left = execute(&s, &spec("x13"), logs.path(), &down, &Grant::test()).unwrap();
        assert!(matches!(left, Outcome::Stopped(StopWhy::Detached)));
        clk.sleep(30_600_000);
        // It ran and ended while nothing looked.
        *gh.looks.lock().unwrap() = 10;
        let out = execute(&s, &spec("x13"), logs.path(), &|| None, &Grant::test());
        let Ok(Outcome::Done(f)) = out else {
            panic!("not collected");
        };
        assert_eq!((f.code, f.output.as_str()), (0, GREEN));
        assert!(gh.cancels.lock().unwrap().is_empty());
    }

    /// #3912: GitHub not reached while the pickup timeout passes: whether a runner has the run
    /// cannot be seen, so it is not retired, and it is collected once GitHub answers.
    #[test]
    fn an_unreachable_github_does_not_start_the_pickup_verdict() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::picked_after(&r, &zip, Mode::Normal, 1);
        let clk = clock();
        // Queued and read once, then an outage that starts before the pickup timeout and is
        // over well within the outage's own limit of the same length. A runner took the run in the
        // meantime, which the first read after it shows.
        *gh.blackout.lock().unwrap() = Some(Blackout {
            status: 502,
            clock: clk.clone(),
            looks: 1,
            len_ms: 1_150_000,
            until: None,
        });
        let s = site(&r, gh.clone(), clk.clone(), false);
        let logs = tempfile::tempdir().unwrap();
        let out = execute(
            &s,
            &spec("x14"),
            logs.path(),
            &give_up_after_many_looks(),
            &Grant::test(),
        );
        let Ok(Outcome::Done(f)) = out else {
            panic!("not collected");
        };
        assert_eq!((f.code, f.output.as_str()), (0, GREEN));
        assert!(clk.now_ms() - CLOCK_START_MS >= s.pickup_timeout.as_millis() as u64);
        assert!(gh.cancels.lock().unwrap().is_empty());
    }

    /// A `github_only` run (its command refuses a Mac without CI) that no runner picks up is
    /// never run here: not at the timeout, not as a favor-remote spill. It ends as an
    /// environmental failure instead.
    #[test]
    fn a_github_only_run_is_never_taken_back_here() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let r = repo();
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let mut s = site(&r, gh, clock(), true);
        s.spill_after = Some(Duration::from_secs(30));
        s.local_room = Some(Arc::new(|| None));
        let s = s.never_here();
        assert!(!s.fallback_local && s.local_room.is_none() && s.spill_after.is_none());
        let logs = tempfile::tempdir().unwrap();
        let out = run_or_fallback(&s, &spec("x7g"), logs.path(), &|| None, &Grant::test());
        assert!(!matches!(out, Ok(None)), "a github_only run came back here");
    }

    /// A room function that says no (with a reason) for its first `no_for` asks and room after,
    /// and counts the asks.
    fn room_after(no_for: usize) -> (RoomFn, Arc<std::sync::atomic::AtomicUsize>) {
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let a = asked.clone();
        let f: RoomFn = Arc::new(move || {
            (a.fetch_add(1, Ordering::SeqCst) < no_for)
                .then(|| "this machine held for heat (die 94 C)".to_string())
        });
        (f, asked)
    }

    /// A stop that ends a wait that a bug would make endless (it is asked twice a second of the
    /// fake clock, so this is far more than any of these runs needs).
    fn give_up_after_many_looks() -> impl Fn() -> Option<StopWhy> {
        let n = std::sync::atomic::AtomicUsize::new(0);
        move || (n.fetch_add(1, Ordering::SeqCst) > 200_000).then_some(StopWhy::Gone)
    }

    /// #833: a favor-remote run unpicked past `spill_after` comes back at once when this machine
    /// has room (cancelled on GitHub, ref deleted), not after the pickup timeout; without room it
    /// keeps waiting on GitHub and comes back when room appears (it is no longer sent back at the
    /// timeout into a held queue); under plain `remote` it is not spilled. `favor-local` does the
    /// same with the project's default Linux label on a Mac, and a suite that names Windows
    /// stays on GitHub. The fake clock drives time; only outcomes are asserted.
    #[test]
    fn an_unpicked_favor_remote_run_comes_back_early_when_this_machine_has_room() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        use crate::nodes::Os;
        let mut windows = mason_testing::Suite::new("w", "c", mason_testing::ParserKind::Tap);
        windows.runs_on = Some("windows-2022".into());
        // (fallback, favor-local on a Mac, the suite, asks answered "no room" before room
        // appears, comes back before the timeout?, comes back?)
        for (fallback, favor_local, suite, no_for, early, local) in [
            (true, false, None, 0, true, true),
            (true, false, None, 1000, false, true),
            (false, false, None, 0, false, false),
            (true, true, None, 0, true, true),
            (true, true, Some(&windows), 0, false, false),
        ] {
            let case = format!("{fallback} {favor_local} {} {no_for}", suite.is_some());
            let r = repo();
            let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
            let clk = clock();
            let mut s = site(&r, gh.clone(), clk.clone(), fallback);
            s.spill_after = Some(Duration::from_secs(30));
            s.local_room = Some(room_after(no_for).0);
            if favor_local {
                s.host_os = Os::Macos;
                s.default_label_free = true;
            }
            let s = s.for_suite(suite);
            let logs = tempfile::tempdir().unwrap();
            let start = clk.now_ms();
            // Plain `remote` is not spilled and, with no fallback, ends at the timeout.
            let mut run = spec("x9");
            if let Some(r) = suite.and_then(|w| w.runs_on.clone()) {
                run.runs_on = r;
            }
            let out = run_or_fallback(
                &s,
                &run,
                logs.path(),
                &give_up_after_many_looks(),
                &Grant::test(),
            );
            assert_eq!(matches!(out, Ok(None)), local, "{case}");
            let waited = clk.now_ms() - start;
            assert_eq!(
                waited < s.pickup_timeout.as_millis() as u64,
                early,
                "{case}: {waited}"
            );
            assert_eq!(gh.cancels.lock().unwrap().len(), 1);
            assert_eq!(refs(&r.bare), "");
        }
    }

    /// The pickup timeout has passed and this machine has no room: the run is not cancelled and
    /// keeps waiting on GitHub; it comes back the first time there is room. The room function
    /// was asked after the timeout, not only before it.
    #[test]
    fn a_run_past_the_pickup_timeout_waits_on_github_until_this_machine_has_room() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let r = repo();
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let clk = clock();
        let mut s = site(&r, gh.clone(), clk.clone(), true);
        s.pickup_timeout = Duration::from_secs(60);
        s.no_place_wait = Some(Duration::from_secs(86_400));
        let (room, asked) = room_after(40);
        s.local_room = Some(room);
        let logs = tempfile::tempdir().unwrap();
        let out = run_or_fallback(
            &s,
            &spec("x10"),
            logs.path(),
            &give_up_after_many_looks(),
            &Grant::test(),
        );
        assert!(matches!(out, Ok(None)), "it came back to this machine");
        assert!(
            asked.load(Ordering::SeqCst) > 40,
            "asked until there was room"
        );
        // Cancelled once, at the end, not when the timeout passed.
        assert_eq!(gh.cancels.lock().unwrap().len(), 1);
        assert_eq!(refs(&r.bare), "");
    }

    /// With no runner and no room, the run ends as "no result (infrastructure)" after the bound
    /// and gives its ref back.
    #[test]
    fn a_held_back_run_with_no_place_ends_as_no_result_after_the_bound() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let r = repo();
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let clk = clock();
        let mut s = site(&r, gh.clone(), clk.clone(), true);
        s.pickup_timeout = Duration::from_secs(60);
        let (room, _asked) = room_after(usize::MAX);
        s.local_room = Some(room);
        let logs = tempfile::tempdir().unwrap();
        let out = run_or_fallback(
            &s,
            &spec("x12"),
            logs.path(),
            &give_up_after_many_looks(),
            &Grant::test(),
        );
        match out {
            Err(why) => assert!(why.contains("no result (infrastructure)"), "{why}"),
            Ok(_) => panic!("expected an environmental end"),
        }
        assert_eq!(refs(&r.bare), "");
    }

    /// No room at the timeout, then a runner takes the job: it runs on GitHub, with no fallback.
    #[test]
    fn a_run_held_back_for_room_that_gets_a_runner_runs_on_github() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let r = repo();
        // Picked up on the 20th look, well after the (shortened) timeout.
        let gh = FakeGh::picked_after(&r, &zip, Mode::Normal, 20);
        let clk = clock();
        let mut s = site(&r, gh.clone(), clk.clone(), true);
        s.pickup_timeout = Duration::from_secs(30);
        s.no_place_wait = Some(Duration::from_secs(86_400));
        let (room, asked) = room_after(usize::MAX);
        s.local_room = Some(room);
        let logs = tempfile::tempdir().unwrap();
        let out = run_or_fallback(
            &s,
            &spec("x11"),
            logs.path(),
            &give_up_after_many_looks(),
            &Grant::test(),
        );
        assert!(matches!(out, Ok(Some(Outcome::Done(_)))), "ran on GitHub");
        assert!(
            asked.load(Ordering::SeqCst) > 0,
            "it was held back, not skipped"
        );
        assert!(gh.cancels.lock().unwrap().is_empty());
        assert_eq!(refs(&r.bare), "");
    }

    /// Without a room function the run comes back at the timeout as it always did, whatever this
    /// machine is doing.
    #[test]
    fn a_run_with_no_room_function_falls_back_at_the_pickup_timeout() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let r = repo();
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let clk = clock();
        let mut s = site(&r, gh.clone(), clk.clone(), true);
        s.spill_after = Some(Duration::from_secs(30));
        assert!(s.local_room.is_none());
        let logs = tempfile::tempdir().unwrap();
        let start = clk.now_ms();
        let out = run_or_fallback(
            &s,
            &spec("x12"),
            logs.path(),
            &give_up_after_many_looks(),
            &Grant::test(),
        );
        assert!(matches!(out, Ok(None)));
        // Not before the timeout: spill needs a room function to say yes.
        assert!(clk.now_ms() - start >= s.pickup_timeout.as_millis() as u64);
        assert_eq!(gh.cancels.lock().unwrap().len(), 1);
        assert_eq!(refs(&r.bare), "");
    }

    /// The same run on a Mac host: an `ubuntu-latest` run never falls back to a machine of
    /// another OS, so it ends as an environmental failure instead of coming back here.
    #[test]
    fn a_linux_run_never_falls_back_to_a_mac_host() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let r = repo();
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let clk = clock();
        let mut s = site(&r, gh.clone(), clk.clone(), true);
        s.host_os = crate::nodes::Os::Macos;
        s.spill_after = Some(Duration::from_secs(30));
        let logs = tempfile::tempdir().unwrap();
        let out = run_or_fallback(
            &s,
            &spec("x12m"),
            logs.path(),
            &give_up_after_many_looks(),
            &Grant::test(),
        );
        assert!(out.is_err(), "{:?}", out.map(|o| o.is_some()));
        assert_eq!(refs(&r.bare), "");
    }

    #[test]
    fn foreign_os_depends_on_the_host_not_the_build_machine() {
        use crate::nodes::Os;
        assert!(foreign_os("ubuntu-latest", Os::Macos));
        assert!(!foreign_os("ubuntu-latest", Os::Linux));
        assert!(foreign_os("windows-2022", Os::Linux));
        assert!(!foreign_os("windows-2022", Os::Windows));
        // A macOS run and a label naming no OS are never foreign.
        assert!(!foreign_os("macos-latest", Os::Linux));
        assert!(!foreign_os("self-hosted", Os::Macos));
    }

    /// The tree key of [`spec`]: moves are counted per run of a tree.
    const TREE: &str = "treekey+abc";

    /// A node move that takes a real unit of a node with plenty when `room`, and none otherwise;
    /// its record is in the directory returned, which keeps it.
    fn test_move(after_s: u64, room: bool) -> (NodeMove, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = crate::sched::ResourceCfg {
            pools: std::collections::BTreeMap::from([("node:n1".to_string(), 8)]),
            ..Default::default()
        };
        let broker = crate::sched::Broker::new(
            dir.path().join("locks"),
            dir.path().join("limits.kv"),
            &cfg,
            2,
            crate::cpu::FakeCpu::new(0),
            &[],
        )
        .unwrap();
        let reserve: ReserveFn = Arc::new(move || {
            room.then(|| Reserved {
                nid: "n1".into(),
                name: "marmot".into(),
                lease: broker
                    .acquire(
                        mason_core::TaskId(1),
                        "move",
                        mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                        mason_scheduler::Needs::of(&[("node:n1", 1)]),
                        &|| true,
                        &mut |_| {},
                    )
                    .unwrap(),
                on_move: None,
            })
        });
        let record = dir.path().join("moves");
        let m = NodeMove::new(
            "test-step".into(),
            Duration::from_secs(after_s),
            record,
            reserve,
        );
        (m, dir)
    }

    /// #2523: a run no runner has picked up for the move bound is cancelled when a node has room
    /// for it, and the caller places it there. The run did no work; its ref is deleted.
    #[test]
    fn a_queued_run_no_runner_picked_up_moves_to_a_node_with_room() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let r = repo();
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let clk = clock();
        let mut s = site(&r, gh.clone(), clk.clone(), false);
        // Well under the pickup timeout: it is the node's room that ends the wait.
        let (mv, _kept) = test_move(30, true);
        s.node_move = Some(mv);
        let logs = tempfile::tempdir().unwrap();
        let start = clk.now_ms();
        let out = run_or_fallback(
            &s,
            &spec("x20"),
            logs.path(),
            &give_up_after_many_looks(),
            &Grant::test(),
        );
        assert!(matches!(out, Ok(None)), "handed back for a node");
        let waited = clk.now_ms() - start;
        assert!(waited >= 30_000, "not before the bound");
        assert!(waited < s.pickup_timeout.as_millis() as u64);
        assert_eq!(gh.cancels.lock().unwrap().len(), 1);
        assert_eq!(refs(&r.bare), "");
    }

    /// #2523: with no node room the queued run stays on GitHub past the bound and is picked up.
    #[test]
    fn a_queued_run_stays_on_github_while_no_node_has_room() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let r = repo();
        let gh = FakeGh::picked_after(&r, &zip, Mode::Normal, 20);
        let clk = clock();
        let mut s = site(&r, gh.clone(), clk.clone(), false);
        let asked = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let a = asked.clone();
        let (mut mv, _kept) = test_move(30, false);
        mv.reserve = Arc::new(move || {
            a.fetch_add(1, Ordering::SeqCst);
            None
        });
        s.node_move = Some(mv);
        let logs = tempfile::tempdir().unwrap();
        let out = run_or_fallback(
            &s,
            &spec("x21"),
            logs.path(),
            &give_up_after_many_looks(),
            &Grant::test(),
        );
        assert!(matches!(out, Ok(Some(Outcome::Done(_)))), "ran on GitHub");
        assert!(asked.load(Ordering::SeqCst) > 0, "asked after the bound");
        assert!(gh.cancels.lock().unwrap().is_empty());
    }

    /// #2523: a run a runner has picked up is never moved, whatever the nodes have. (The move is
    /// looked at only while `picked_ms` is empty; this run is picked up well inside the bound.)
    #[test]
    fn a_run_a_runner_started_is_never_moved_to_a_node() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let r = repo();
        let gh = FakeGh::picked_after(&r, &zip, Mode::Normal, 1);
        let clk = clock();
        let mut s = site(&r, gh.clone(), clk.clone(), false);
        let (mv, _kept) = test_move(3600, true);
        s.node_move = Some(mv);
        let logs = tempfile::tempdir().unwrap();
        let out = run_or_fallback(
            &s,
            &spec("x22"),
            logs.path(),
            &give_up_after_many_looks(),
            &Grant::test(),
        );
        assert!(matches!(out, Ok(Some(Outcome::Done(_)))), "ran on GitHub");
        assert!(gh.cancels.lock().unwrap().is_empty());
    }

    /// Runs a never-picked run for 20 minutes on the fake clock with `build` in the given state;
    /// returns the outcome, the cancels made and how often the step was moved.
    fn run_unpicked_with_build(
        id: &str,
        mv: &NodeMove,
        build: Option<&'static str>,
    ) -> (Result<Option<Outcome>, String>, usize) {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let r = repo();
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        *gh.build_status.lock().unwrap() = build;
        let clk = clock();
        let mut s = site(&r, gh.clone(), clk.clone(), false);
        s.node_move = Some(mv.clone());
        let logs = tempfile::tempdir().unwrap();
        let end = clk.now_ms() + 20 * 60_000;
        let c = clk.clone();
        let stop = move || (c.now_ms() > end).then_some(StopWhy::Gone);
        let out = run_or_fallback(&s, &spec(id), logs.path(), &stop, &Grant::test());
        let cancels = gh.cancels.lock().unwrap().len();
        (out, cancels)
    }

    /// A sharded run whose `build` job compiles is being worked: it is not moved to a node.
    #[test]
    fn a_run_with_its_build_job_running_is_not_moved_to_a_node_as_unpicked() {
        let (mv, _kept) = test_move(120, true);
        let (out, _) = run_unpicked_with_build("x30", &mv, Some("in_progress"));
        assert!(!matches!(out, Ok(None)), "not handed back for a node");
        if let Err(e) = &out {
            assert!(!e.contains(MOVED_TO_NODE), "{e}");
        }
        assert_eq!(moves_of(&mv, TREE), 0);
    }

    /// With no job started (the build still queued) the run is moved after the bound as before.
    #[test]
    fn a_run_with_nothing_started_is_still_moved_after_the_bound() {
        let (mv, _kept) = test_move(120, true);
        let (out, cancels) = run_unpicked_with_build("x31", &mv, Some("queued"));
        assert!(matches!(out, Ok(None)), "handed back for a node");
        assert_eq!(cancels, 1);
        assert_eq!(moves_of(&mv, TREE), 1);
        assert!(mv.take().is_some(), "the unit is held for the caller");
    }

    /// A step moved twice already is not moved a third time: it runs where it is.
    #[test]
    fn a_step_moved_twice_runs_where_it_is() {
        let (mv, _kept) = test_move(1, true);
        note_move(&mv, TREE);
        note_move(&mv, TREE);
        assert_eq!(moves_of(&mv, TREE), 2);
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let mut s = site(&r, gh, clock(), false);
        s.node_move = Some(mv.clone());
        assert!(live_move(&s, TREE).is_none());
        let (once, _kept_once) = test_move(1, true);
        note_move(&once, TREE);
        s.node_move = Some(once);
        assert!(live_move(&s, TREE).is_some());
        let (out, _) = run_unpicked_with_build("x32", &mv, None);
        assert!(!matches!(out, Ok(None)), "stays on GitHub");
    }

    /// The phase text says how often the step was moved.
    #[test]
    fn a_moved_step_says_how_often_it_moved() {
        let base = phase_text(&[], 0, 600_000, 0);
        assert_eq!(phase_text_moved(&[], 0, 600_000, 0, 0), base);
        assert_eq!(
            phase_text_moved(&[], 0, 600_000, 0, 1),
            format!("{base} (moved 1 time)")
        );
        assert_eq!(
            phase_text_moved(&[], 0, 600_000, 0, 2),
            format!("{base} (moved 2 times)")
        );
    }

    /// #1025: the pickup clock starts when GitHub reports the run queued, not when it was pushed,
    /// and ignores a time before the push or in the future.
    #[test]
    fn the_pickup_clock_starts_at_the_runs_creation() {
        assert_eq!(pickup_clock_from(1_000, Some(5_000), 9_000), 5_000);
        assert_eq!(pickup_clock_from(1_000, None, 9_000), 1_000);
        assert_eq!(pickup_clock_from(1_000, Some(500), 9_000), 1_000);
        assert_eq!(pickup_clock_from(1_000, Some(20_000), 9_000), 1_000);
    }

    /// #1025: two runs reach their pickup timeout with one free unit between them. The room
    /// function takes the unit (as `try_take_fallback` does, atomically); the first run gets it
    /// and falls back, the second finds none, is not cancelled and is picked up on GitHub.
    #[test]
    fn two_runs_at_the_timeout_with_one_free_unit_send_only_one_back() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let units = Arc::new(std::sync::atomic::AtomicU32::new(1));
        let take = |units: Arc<std::sync::atomic::AtomicU32>| -> RoomFn {
            Arc::new(move || {
                units
                    .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
                    .err()
                    .map(|_| "no compile unit free here".to_string())
            })
        };
        let mut outs = Vec::new();
        for (i, mode) in [Mode::NeverPicked, Mode::Normal].into_iter().enumerate() {
            let r = repo();
            let gh = if i == 0 {
                FakeGh::new(&r, &zip, mode)
            } else {
                FakeGh::picked_after(&r, &zip, mode, 20)
            };
            let clk = clock();
            let mut s = site(&r, gh.clone(), clk.clone(), true);
            s.pickup_timeout = Duration::from_secs(30);
            s.no_place_wait = Some(Duration::from_secs(86_400));
            s.local_room = Some(take(units.clone()));
            let logs = tempfile::tempdir().unwrap();
            let id = format!("two{i}");
            let out = run_or_fallback(
                &s,
                &spec(&id),
                logs.path(),
                &give_up_after_many_looks(),
                &Grant::test(),
            );
            outs.push((out, gh.cancels.lock().unwrap().len()));
        }
        assert!(matches!(outs[0], (Ok(None), 1)), "the first came back");
        assert!(
            matches!(outs[1], (Ok(Some(Outcome::Done(_))), 0)),
            "the second stayed on GitHub, uncancelled, and got its result"
        );
        assert_eq!(units.load(Ordering::SeqCst), 0);
    }

    /// #1025: after a restart ten runs are in flight with their timeout long past; while this
    /// machine's gate is held none of them falls back, and each gets its one result when GitHub
    /// picks it up.
    #[test]
    fn runs_resent_after_a_restart_stay_on_github_while_the_gate_is_held() {
        token();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        for i in 0..10 {
            let r = repo();
            let gh = FakeGh::picked_after(&r, &zip, Mode::Normal, 200);
            let clk = clock();
            let mut s = site(&r, gh.clone(), clk.clone(), true);
            s.pickup_timeout = Duration::from_secs(5 + i);
            s.no_place_wait = Some(Duration::from_secs(86_400));
            s.spill_after = Some(Duration::from_secs(1));
            s.local_room = Some(Arc::new(|| {
                Some("this machine held for heat (CPU held to 32% of its speed)".to_string())
            }));
            let logs = tempfile::tempdir().unwrap();
            let id = format!("rs{i}");
            let out = run_or_fallback(
                &s,
                &spec(&id),
                logs.path(),
                &give_up_after_many_looks(),
                &Grant::test(),
            );
            assert!(matches!(out, Ok(Some(Outcome::Done(_)))), "run {i}");
            assert!(gh.cancels.lock().unwrap().is_empty(), "run {i}");
        }
    }

    #[test]
    fn an_outage_or_a_refused_token_is_environmental() {
        token();
        let t = tempfile::tempdir().unwrap();
        // GitHub refusing the dispatch itself ends the attempt at once; waiting out an outage
        // applies once the run is started. An outage (503) may have taken the dispatch, so the
        // ref and a `cancel_pending` record stay for the reaper (s1256). A refused token (401)
        // cannot have, so neither is left.
        for (code, kept) in [(503u16, true), (401, false)] {
            let r = repo();
            let zip = artifact(t.path(), GREEN, 0, None);
            let gh = FakeGh::new(&r, &zip, Mode::Status(code));
            let clk = clock();
            let s = site(&r, gh, clk.clone(), false);
            let logs = tempfile::tempdir().unwrap();
            let e = execute(
                &s,
                &spec("x8"),
                logs.path(),
                &|| None,
                &Grant::borrowed(None, units_for("ubuntu-latest", 1)),
            )
            .err()
            .unwrap();
            assert!(matches!(e, Fail::Environmental(_)), "{code}: {e:?}");
            let rec = record_path(logs.path(), "x8");
            if kept {
                let left = refs(&r.bare);
                assert!(left.contains("mason/run/proj/x8"), "{code}: {left}");
                assert!(State::load(&rec).unwrap().cancel_pending, "{code}");
            } else {
                assert_eq!(refs(&r.bare), "", "{code}");
                assert!(!rec.exists(), "{code}");
            }
        }
    }

    #[test]
    fn a_run_that_ends_without_an_artifact_is_environmental() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::NoArtifact);
        let s = site(&r, gh, clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let e = execute(&s, &spec("x9"), logs.path(), &|| None, &Grant::test())
            .err()
            .unwrap();
        assert!(
            matches!(&e, Fail::Environmental(w) if w.contains("without a result artifact")),
            "{e:?}"
        );
        assert_eq!(refs(&r.bare), "");
    }

    /// #1541: a download that fails once (Azure's 503) is tried again; the run's 304 after its
    /// end still means "completed", so the next poll fetches the artifact.
    #[test]
    fn a_503_on_the_artifact_download_is_tried_again_and_collected() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        *gh.download_fails.lock().unwrap() = 1;
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let out = execute(&s, &spec("x1541a"), logs.path(), &|| None, &Grant::test());
        assert!(out.is_ok(), "{:?}", out.err());
        let names = gh.download_names.lock().unwrap().clone();
        assert_eq!(names.len(), 2, "{names:?}");
        let recs: Vec<_> = std::fs::read_dir(logs.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".remote"))
            .collect();
        assert_eq!(recs.len(), 1);
        let st = State::load(&recs[0].path()).unwrap();
        assert!(st.collected && st.completed, "{st:?}");
    }

    /// #1541: a download that keeps failing ends the check as environmental, naming the error;
    /// an error body is never written under the artifact's own name.
    #[test]
    fn a_download_that_keeps_failing_is_environmental_and_leaves_no_error_body() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        *gh.download_fails.lock().unwrap() = u32::MAX;
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let e = execute(&s, &spec("x1541b"), logs.path(), &|| None, &Grant::test())
            .err()
            .unwrap();
        assert!(
            matches!(&e, Fail::Environmental(w) if w.contains("could not be downloaded")),
            "{e:?}"
        );
        let names = gh.download_names.lock().unwrap().clone();
        assert_eq!(names.len() as u32, DOWNLOAD_FAILS_MAX, "{names:?}");
        assert!(names.iter().all(|n| n != "artifact.zip"), "{names:?}");
    }

    /// #1541: a record saved before the fields existed loads, with today's behaviour.
    #[test]
    fn a_record_without_the_download_fields_still_loads() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a.remote");
        let st = State {
            sha: "abc".into(),
            completed: true,
            dl_fails: 2,
            dl_by: BTreeMap::from([(artifact_name(true, 2), (3, 7))]),
            ..Default::default()
        };
        st.save(&p);
        let back = State::load(&p).unwrap();
        assert!(back.completed && back.dl_fails == 2);
        assert_eq!(back.dl_by, st.dl_by);
        let text = std::fs::read_to_string(&p).unwrap();
        let old: String = text
            .lines()
            .filter(|l| !l.starts_with("completed") && !l.starts_with("dl_"))
            .map(|l| format!("{l}\n"))
            .collect();
        std::fs::write(&p, old).unwrap();
        let back = State::load(&p).unwrap();
        assert!(!back.completed && back.dl_fails == 0 && back.dl_by.is_empty());
    }

    #[test]
    fn a_setup_failure_is_environmental_and_its_retries_back_off() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::NoArtifact);
        let s = site(&r, gh, clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let e = execute(&s, &spec("x9b"), logs.path(), &|| None, &Grant::test())
            .err()
            .unwrap();
        assert!(
            matches!(&e, Fail::Environmental(w) if w.contains("failed in setup")),
            "{e:?}"
        );
        assert!(
            format!("{e:?}").contains("at the step `Set up job`"),
            "{e:?}"
        );
        let base = Duration::from_secs(30);
        assert_eq!(env_backoff(base, 0), base);
        assert!(env_backoff(base, 3) > env_backoff(base, 2));
        assert_eq!(env_backoff(base, 40), base * 64);
    }

    #[test]
    fn the_run_json_names_the_xcode_the_command_asks_for() {
        let mut sp = spec("x3x");
        sp.command =
            "DEVELOPER_DIR=/Applications/Xcode_16.4.app/Contents/Developer swift test".into();
        let v: serde_json::Value = serde_json::from_str(&run_json(&sp)).unwrap();
        assert_eq!(v["xcode"], "16.4");
    }

    #[test]
    fn a_limit_counts_from_when_a_runner_took_the_job_and_cancels_the_run() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let mut gh = Arc::try_unwrap(FakeGh::new(&r, &zip, Mode::Normal))
            .ok()
            .unwrap();
        gh.queued = 15; // 15 looks at 60 s: fifteen minutes queued, which is not the limit's time
        gh.running = 100_000;
        let gh = Arc::new(gh);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let mut sp = spec("x10");
        sp.limit = Duration::from_secs(120);
        let Outcome::Done(f) = execute(&s, &sp, logs.path(), &|| None, &Grant::test()).unwrap()
        else {
            panic!("not done")
        };
        assert!(f.timed_out);
        assert_eq!(gh.cancels.lock().unwrap().len(), 1);
        assert_eq!(refs(&r.bare), "");
    }

    /// A collected run is the answer for its tree and no other (#1244).
    #[test]
    fn a_collected_run_is_read_back_for_its_own_tree_only() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let logs = tempfile::tempdir().unwrap();
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh, clock(), false);
        let sp = spec("x11");
        assert!(collected(logs.path(), "x11", &sp.tree_key).is_none());
        let Outcome::Done(f) = execute(&s, &sp, logs.path(), &|| None, &Grant::test()).unwrap()
        else {
            panic!("not done")
        };
        let again = collected(logs.path(), "x11", &sp.tree_key).expect("kept");
        assert_eq!((again.code, again.output), (f.code, f.output));
        assert!(collected(logs.path(), "x11", "another-tree").is_none());
    }

    #[test]
    fn a_daemon_that_restarts_collects_the_same_run_and_starts_no_second_one() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let logs = tempfile::tempdir().unwrap();
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        *gh.die_at.lock().unwrap() = Some(2);
        let s = site(&r, gh.clone(), clock(), false);
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = execute(&s, &spec("x11"), logs.path(), &|| None, &Grant::test());
        }));
        assert!(died.is_err(), "the first daemon died mid-run");
        let first = State::load(&record_path(logs.path(), "x11")).expect("the record survives");
        assert!(first.run_id.is_some() && !first.collected);
        assert_ne!(refs(&r.bare), "", "the ref is still there");
        // A new daemon: nothing in memory but the record.
        *gh.die_at.lock().unwrap() = None;
        let s2 = site(&r, gh.clone(), clock(), false);
        let Outcome::Done(f) =
            execute(&s2, &spec("x11"), logs.path(), &|| None, &Grant::test()).unwrap()
        else {
            panic!("not done")
        };
        assert_eq!(f.output, GREEN);
        let after = State::load(&record_path(logs.path(), "x11")).unwrap();
        assert_eq!(after.sha, first.sha, "the same snapshot");
        assert_eq!(after.run_id, first.run_id, "the same run");
        assert_eq!(
            gh.runs_seen.lock().unwrap().len(),
            1,
            "one commit was ever run"
        );
        assert_eq!(refs(&r.bare), "");
        assert_eq!(
            gh.dispatches.lock().unwrap().len(),
            1,
            "the restarted daemon did not dispatch again"
        );
        // Asked again once collected, it answers from the record and starts nothing.
        let again = execute(&s2, &spec("x11"), logs.path(), &|| None, &Grant::test()).unwrap();
        assert!(matches!(again, Outcome::Done(g) if g.output == GREEN));
        assert_eq!(gh.runs_seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn an_environmental_retry_in_flight_at_a_restart_is_reattached_and_collected_once() {
        // #1074: the retry (`-u<ms>-`) was out when the daemon died; the recovered step names
        // it from its attempts record, and it is collected with no second push.
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let logs = tempfile::tempdir().unwrap();
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        *gh.die_at.lock().unwrap() = Some(2);
        let id = "t7r9-u1700000000000-unit";
        let s = site(&r, gh.clone(), clock(), false);
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = execute(&s, &spec(id), logs.path(), &|| None, &Grant::test());
        }));
        assert!(died.is_err());
        *gh.die_at.lock().unwrap() = None;
        let s2 = site(&r, gh.clone(), clock(), false);
        let Outcome::Done(f) =
            execute(&s2, &spec(id), logs.path(), &|| None, &Grant::test()).unwrap()
        else {
            panic!("not done")
        };
        assert_eq!(f.output, GREEN);
        assert_eq!(
            gh.dispatches.lock().unwrap().len(),
            1,
            "no extra push or dispatch"
        );
        assert_eq!(gh.runs_seen.lock().unwrap().len(), 1);
        assert_eq!(gh.cancels.lock().unwrap().len(), 0);
        assert_eq!(refs(&r.bare), "");
    }

    #[test]
    fn a_collected_run_is_reused_only_for_the_tree_it_ran_on() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let logs = tempfile::tempdir().unwrap();
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh.clone(), clock(), false);
        let a = spec("tk1");
        assert!(matches!(
            execute(&s, &a, logs.path(), &|| None, &Grant::test()).unwrap(),
            Outcome::Done(_)
        ));
        assert_eq!(gh.dispatches.lock().unwrap().len(), 1);
        // The same tree: answered from the record, nothing pushed or dispatched.
        assert!(matches!(
            execute(&s, &a, logs.path(), &|| None, &Grant::test()).unwrap(),
            Outcome::Done(_)
        ));
        assert_eq!(gh.dispatches.lock().unwrap().len(), 1);
        // Another tree: A's result is not B's.
        let mut b = spec("tk1");
        b.tree_key = "treekey+other".into();
        assert!(matches!(
            execute(&s, &b, logs.path(), &|| None, &Grant::test()).unwrap(),
            Outcome::Done(_)
        ));
        assert_eq!(gh.dispatches.lock().unwrap().len(), 2, "a new run was made");
        assert_eq!(
            State::load(&record_path(logs.path(), "tk1"))
                .unwrap()
                .tree_key,
            "treekey+other"
        );
        // A record from before keys were kept counts as another tree.
        let mut old = State::load(&record_path(logs.path(), "tk1")).unwrap();
        old.tree_key = String::new();
        old.save(&record_path(logs.path(), "tk1"));
        assert!(matches!(
            execute(&s, &b, logs.path(), &|| None, &Grant::test()).unwrap(),
            Outcome::Done(_)
        ));
        assert_eq!(gh.dispatches.lock().unwrap().len(), 3);
        assert_eq!(refs(&r.bare), "");
    }

    #[test]
    fn a_run_in_flight_on_another_tree_is_cancelled_and_started_again() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let logs = tempfile::tempdir().unwrap();
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        *gh.die_at.lock().unwrap() = Some(2);
        let s = site(&r, gh.clone(), clock(), false);
        let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = execute(&s, &spec("tk2"), logs.path(), &|| None, &Grant::test());
        }));
        assert!(died.is_err());
        *gh.die_at.lock().unwrap() = None;
        let mut b = spec("tk2");
        b.tree_key = "treekey+other".into();
        let s2 = site(&r, gh.clone(), clock(), false);
        let Outcome::Done(f) = execute(&s2, &b, logs.path(), &|| None, &Grant::test()).unwrap()
        else {
            panic!("not done")
        };
        assert_eq!(f.output, GREEN);
        assert_eq!(
            gh.cancels.lock().unwrap().len(),
            1,
            "the old run was cancelled"
        );
        assert_eq!(gh.dispatches.lock().unwrap().len(), 2, "and a new one made");
        assert_eq!(refs(&r.bare), "");
    }

    /// The inputs of the one dispatch the fake saw, as JSON.
    fn dispatched_inputs(gh: &FakeGh) -> serde_json::Value {
        let d = gh.dispatches.lock().unwrap();
        assert_eq!(d.len(), 1, "{d:?}");
        let body = d[0].split_once(' ').unwrap().1;
        serde_json::from_str(body).unwrap()
    }

    #[test]
    fn execute_pushes_the_ref_then_starts_the_run_once_with_the_runner_and_shards_of_the_spec() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let mut sp = spec("d1");
        sp.shards = 3;
        sp.shard_lists = vec![vec![], vec![], vec![]];
        sp.runs_on = "macos-15".into();
        // Stop once the jobs have been looked at.
        let g2 = gh.clone();
        let stop = move || {
            g2.requests()
                .iter()
                .any(|q| q.contains("/jobs"))
                .then_some(StopWhy::Skipped)
        };
        let out = execute(&s, &sp, logs.path(), &stop, &Grant::test()).unwrap();
        assert!(matches!(out, Outcome::Stopped(StopWhy::Skipped)));
        let log = gh.requests();
        let at = |needle: &str| log.iter().position(|q| q.contains(needle));
        // The dispatch is one POST to the workflow, on the pushed ref, and it came before any
        // look for the run.
        let posts: Vec<_> = log
            .iter()
            .filter(|q| q.starts_with("POST") && q.contains("/dispatches"))
            .collect();
        assert_eq!(posts.len(), 1, "{log:?}");
        assert!(posts[0].contains("/actions/workflows/mason-run.yml/dispatches"));
        assert!(at("/dispatches").unwrap() < at("head_sha=").unwrap());
        let body = dispatched_inputs(&gh);
        assert!(body["ref"].as_str().unwrap().starts_with("mason/run/proj/"));
        assert_eq!(body["inputs"]["runs_on"], "\"macos-15\"");
        assert_eq!(body["inputs"]["matrix"], "[1,2,3]");
        assert_eq!(body["inputs"]["sharded"], "true");
        assert_eq!(body["inputs"]["timeout_min"], "8");
        // The inputs are what run.json says, so the workflow's check passes.
        let j: serde_json::Value = serde_json::from_str(&run_json(&sp)).unwrap();
        assert_eq!(body["inputs"]["matrix"], j["matrix"].to_string());
        assert_eq!(body["inputs"]["runs_on"], j["runs_on"].to_string());
        assert_eq!(body["inputs"]["toolchains"], j["toolchains"].to_string());
        // From the first look the run's jobs are run (1) to run (3), with no `plan` job.
        let names: Vec<String> =
            s.gh.run_jobs(4242)
                .unwrap()
                .into_iter()
                .map(|j| j.name)
                .collect();
        assert_eq!(names, vec!["run (1)", "run (2)", "run (3)"]);
        assert!(refs(&r.bare).is_empty(), "a stopped run's ref is deleted");
    }

    #[test]
    fn a_restarted_daemon_finds_the_run_by_its_sha_and_does_not_start_it_again() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let sp = spec("d2");
        // A record written and a ref pushed by a daemon that died before it dispatched.
        let write = |logs: &Path| {
            let sha = snapshot(
                &r.wt,
                "origin/main",
                Some("mason-run.yml"),
                &run_json(&sp),
                "m",
            )
            .unwrap();
            let st = State {
                ref_name: ref_name(&sp.project, &sp.id),
                sha,
                tree_key: sp.tree_key.clone(),
                pushed_ms: 1_000_000_000,
                runs_on: sp.runs_on.clone(),
                ..Default::default()
            };
            st.save(&record_path(logs, &sp.id));
            git_ok(
                &r.wt,
                &[
                    "push",
                    "-q",
                    "origin",
                    &format!("{}:refs/heads/{}", st.sha, st.ref_name),
                ],
            );
        };
        // GitHub already has the run (the dispatch got through): no second dispatch.
        let logs = tempfile::tempdir().unwrap();
        write(logs.path());
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        gh.dispatches.lock().unwrap().push("earlier {}".into());
        let s = site(&r, gh.clone(), clock(), false);
        let out = execute(&s, &sp, logs.path(), &|| None, &Grant::test()).unwrap();
        assert!(matches!(out, Outcome::Done(f) if f.output == GREEN));
        assert_eq!(gh.dispatches.lock().unwrap().len(), 1, "started once only");
        // GitHub has none: the restarted daemon starts it, once.
        let r2 = repo();
        let logs2 = tempfile::tempdir().unwrap();
        let rec = |l: &Path| record_path(l, &sp.id);
        let sha = snapshot(
            &r2.wt,
            "origin/main",
            Some("mason-run.yml"),
            &run_json(&sp),
            "m",
        )
        .unwrap();
        State {
            ref_name: ref_name(&sp.project, &sp.id),
            sha,
            tree_key: sp.tree_key.clone(),
            pushed_ms: 1_000_000_000,
            runs_on: sp.runs_on.clone(),
            ..Default::default()
        }
        .save(&rec(logs2.path()));
        let gh2 = FakeGh::new(&r2, &zip, Mode::Normal);
        let s2 = site(&r2, gh2.clone(), clock(), false);
        let out = execute(&s2, &sp, logs2.path(), &|| None, &Grant::test()).unwrap();
        assert!(matches!(out, Outcome::Done(f) if f.output == GREEN));
        assert_eq!(gh2.dispatches.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_dispatch_github_refuses_leaves_no_ref_and_no_record() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Status(403));
        let s = site(&r, gh, clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let Err(e) = execute(&s, &spec("d3"), logs.path(), &|| None, &Grant::test()) else {
            panic!("the run started")
        };
        assert!(matches!(e, Fail::Environmental(m) if m.contains("could not start")));
        assert_eq!(refs(&r.bare), "");
        assert!(!record_path(logs.path(), "d3").exists());
    }

    #[test]
    fn the_run_workflow_is_one_wave_that_refuses_inputs_that_differ_from_run_json() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for rel in [
            ".github/workflows/mason-run.yml",
            "templates/github/mason-run.yml",
        ] {
            let text = std::fs::read_to_string(root.join(rel)).unwrap();
            // Started by dispatch only: a push to a run ref must not start it a second time.
            assert!(mason_adapters::runref::dispatches(&text), "{rel}");
            assert!(
                !mason_adapters::runref::fires_on(
                    &mason_adapters::runref::push_trigger(&text),
                    mason_adapters::runref::SAMPLE_REF
                ),
                "{rel} runs on push"
            );
            // No planning job: the one job takes its runner and matrix from the inputs.
            assert!(!text.contains("  plan:"), "{rel}");
            // The only job a run may wait for is the build (it takes no decision).
            assert!(
                text.lines()
                    .filter(|l| l.trim_start().starts_with("needs:"))
                    .all(|l| l.trim() == "needs: build"),
                "{rel}"
            );
            assert!(text.contains("runs-on: ${{ fromJSON(inputs.runs_on) }}"));
            assert!(text.contains("shard: ${{ fromJSON(inputs.matrix) }}"));
            // The first step after checkout compares every input to run.json and fails the job.
            let at = text.find("name: inputs match run.json").expect(rel);
            let step = &text[at..];
            for (input, jq) in [
                ("runs_on", "jq -c .runs_on .mason/run.json"),
                ("matrix", "jq -c '.matrix // [1]' .mason/run.json"),
                ("timeout_min", "jq -c .timeout_min .mason/run.json"),
                ("sharded", "jq -r '(.shards // 1) > 1' .mason/run.json"),
                (
                    "toolchains",
                    "jq -c '.toolchains // [\"rust\"]' .mason/run.json",
                ),
            ] {
                assert!(
                    step.contains(&format!("same {input} ")) && step.contains(jq),
                    "{rel}: {input}"
                );
            }
            assert!(step.contains("exit \"$bad\""), "{rel}");
            // It comes before the step that runs the command.
            assert!(at < text.find("- name: run\n").unwrap(), "{rel}");
        }
    }

    /// A lease of `n` runner units, noted under hold id `id` for `record`.
    fn leased_hold(
        b: &Arc<crate::sched::Broker>,
        holds: &Path,
        id: &str,
        record: &Path,
        n: u32,
    ) -> Grant {
        let lease = b
            .acquire(
                mason_core::TaskId(1),
                "#1 check",
                mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                mason_scheduler::Needs::of(&[("gha", n)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let grant = Grant::of(lease);
        write_hold(
            holds,
            id,
            &RemoteHold {
                key: "task 1".into(),
                label: "#1 check".into(),
                units: units_of(n),
                record: record.to_path_buf(),
                kind: "check".into(),
                task: 1,
                ..Default::default()
            },
        );
        grant.note_hold(holds, id);
        grant
    }

    #[test]
    fn a_lease_whose_run_is_over_is_freed_after_the_grace_and_a_live_one_is_kept() {
        use crate::sched::tests::runner_broker;
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let logs = tempfile::tempdir().unwrap();
        let bdir = tempfile::tempdir().unwrap();
        let b = runner_broker(bdir.path(), 4, 1, 0);
        let holds = logs.path().join("remote-holds");
        let (_, done_rec) = adopted(&r, logs.path(), "stale1");
        let (_, live_rec) = adopted(&r, logs.path(), "live1");
        let g_done = leased_hold(&b, &holds, "stale1", &done_rec, 1);
        let g_live = leased_hold(&b, &holds, "live1", &live_rec, 2);
        assert_eq!(b.used("gha"), 3);
        // GitHub: the first run completed, the second is queued.
        let mut over = Arc::try_unwrap(FakeGh::new(&r, &zip, Mode::Normal))
            .ok()
            .unwrap();
        over.queued = 0;
        over.running = 0;
        let site_over = site(&r, Arc::new(over), clock(), false);
        let site_live = site(&r, FakeGh::new(&r, &zip, Mode::NeverPicked), clock(), false);
        let view: Vec<LeaseHold> = lease_holds()
            .into_iter()
            .filter(|h| h.id == "stale1" || h.id == "live1")
            .collect();
        assert_eq!(view.len(), 2);
        let look = |h: &LeaseHold| {
            if h.id == "stale1" {
                look_at_run(&site_over, &h.record, h.written_ms)
            } else {
                look_at_run(&site_live, &h.record, h.written_ms)
            }
        };
        let mut memo = Default::default();
        // First sight of the finished run: inside the grace, nothing is freed.
        assert!(reap_leases(&view, &look, &mut memo, 1_000, OVER_GRACE_MS).is_empty());
        assert_eq!(b.used("gha"), 3);
        let freed = reap_leases(
            &view,
            &look,
            &mut memo,
            1_000 + OVER_GRACE_MS,
            OVER_GRACE_MS,
        );
        assert_eq!(freed.len(), 1, "{freed:?}");
        assert!(
            freed[0].contains("#1 check") && freed[0].contains("completed"),
            "{freed:?}"
        );
        assert_eq!(b.used("gha"), 2, "only the live run's units remain");
        assert!(!hold_file(&holds, "stale1").exists());
        assert!(hold_file(&holds, "live1").exists());
        assert_eq!(g_live.units(), units_of(2));
        assert!(g_done.units().is_empty());
        // The status sees one confirmed run and no stale one beyond the freed.
        let (confirmed, _) = confirmation_of(
            &seen_holds()
                .into_iter()
                .filter(|(rec, _)| *rec == live_rec)
                .collect::<Vec<_>>(),
            1_000,
        );
        assert_eq!(confirmed, 2);
    }

    #[test]
    fn a_record_held_by_a_lease_under_another_key_is_not_adopted_again() {
        use crate::sched::tests::runner_broker;
        let logs = tempfile::tempdir().unwrap();
        let bdir = tempfile::tempdir().unwrap();
        let b = runner_broker(bdir.path(), 4, 1, 0);
        let holds = logs.path().join("remote-holds");
        let rec = logs.path().join("77").join("t77r1-check-x0.remote");
        State {
            dispatched: true,
            runs_on: "ubuntu-latest".into(),
            ..Default::default()
        }
        .save(&rec);
        // The lease's hold is noted under an id that is not the record's.
        let _g = leased_hold(&b, &holds, "other-key", &rec, 1);
        assert_eq!(b.used("gha"), 1);
        assert!(!adopt_out_run_in(&b, &rec, "#77 check", "test"));
        assert_eq!(b.used("gha"), 1, "one run, one hold");
    }

    fn dispatched_record(dir: &Path, name: &str, shards: u32) -> PathBuf {
        let rec = dir.join("77").join(format!("{name}.remote"));
        std::fs::create_dir_all(rec.parent().unwrap()).unwrap();
        State {
            sha: "abc123".into(),
            dispatched: true,
            runs_on: "ubuntu-latest".into(),
            shards: (1..=shards).collect(),
            ..Default::default()
        }
        .save(&rec);
        rec
    }

    #[test]
    fn a_run_adopted_after_a_takeover_then_taken_by_its_lease_is_counted_once() {
        use crate::sched::tests::runner_broker;
        let logs = tempfile::tempdir().unwrap();
        let bdir = tempfile::tempdir().unwrap();
        let b = runner_broker(bdir.path(), 8, 1, 0);
        let holds = logs.path().join("remote-holds");
        let rec = dispatched_record(logs.path(), "t77r1-check-x0", 1);
        assert!(adopt_out_run_in(&b, &rec, "#77 check", "test"));
        assert_eq!(b.used("gha"), 1);
        // The agent's call re-attaches and takes a lease for the same run.
        let _g = leased_hold(&b, &holds, "t77r1-check-x0", &rec, 1);
        assert_eq!(b.used("gha"), 2, "both count until the reconcile");
        reconcile_out_runs_in(&b, &[logs.path().to_path_buf()]);
        assert_eq!(
            b.used("gha"),
            1,
            "one run, one hold: the lease replaces the adoption"
        );
        assert!(b.adopted_remote().is_empty());
    }

    #[test]
    fn a_four_shard_run_with_two_jobs_finished_holds_two_units() {
        use crate::sched::tests::runner_broker;
        let logs = tempfile::tempdir().unwrap();
        let bdir = tempfile::tempdir().unwrap();
        let b = runner_broker(bdir.path(), 8, 1, 0);
        let rec = dispatched_record(logs.path(), "t77r1-check-y0", 4);
        let mut st = State::load(&rec).unwrap();
        st.parts = vec![(1, 0, 0, 0, 0, 0), (3, 0, 0, 0, 0, 0)];
        st.save(&rec);
        assert!(adopt_out_run_in(&b, &rec, "#77 check", "test"));
        assert_eq!(b.used("gha"), 2);
    }

    /// An adopted run is booked at its jobs still out when found; as GitHub finishes more of
    /// them, the units of the finished ones go back, down to one, and the hold never grows.
    #[test]
    fn an_adopted_run_gives_back_the_units_of_jobs_github_has_finished() {
        use crate::sched::tests::runner_broker;
        let logs = tempfile::tempdir().unwrap();
        let bdir = tempfile::tempdir().unwrap();
        let b = runner_broker(bdir.path(), 10, 1, 0);
        let rec = dispatched_record(logs.path(), "t77r1-check-w0", 8);
        let mut st = State::load(&rec).unwrap();
        st.run_id = Some(4242);
        st.save(&rec);
        assert!(adopt_out_run_in(&b, &rec, "#77 check", "test"));
        assert_eq!(b.used("gha"), 8);
        // Another run's count changes nothing.
        shrink_adopted(&b, &std::collections::BTreeMap::from([(99, 5)]));
        assert_eq!(b.used("gha"), 8);
        shrink_adopted(&b, &std::collections::BTreeMap::from([(4242, 7)]));
        assert_eq!(
            b.used("gha"),
            1,
            "7 of 8 jobs done: one runner still in use"
        );
        assert_eq!(b.adopted_remote().len(), 1, "the run is still counted");
        // A smaller count read later does not grow it, and every job done gives the last unit back.
        shrink_adopted(&b, &std::collections::BTreeMap::from([(4242, 2)]));
        assert_eq!(b.used("gha"), 1);
        shrink_adopted(&b, &std::collections::BTreeMap::from([(4242, 8)]));
        assert_eq!(b.used("gha"), 0);
    }

    #[test]
    fn a_counted_run_that_github_reports_completed_is_released_by_the_reconcile() {
        use crate::sched::tests::runner_broker;
        let logs = tempfile::tempdir().unwrap();
        let bdir = tempfile::tempdir().unwrap();
        let b = runner_broker(bdir.path(), 8, 1, 0);
        let rec = dispatched_record(logs.path(), "t77r1-check-z0", 2);
        assert!(adopt_out_run_in(&b, &rec, "#77 check", "test"));
        assert_eq!(b.used("gha"), 2);
        let mut st = State::load(&rec).unwrap();
        st.completed = true;
        st.save(&rec);
        reconcile_out_runs_in(&b, &[logs.path().to_path_buf()]);
        assert_eq!(b.used("gha"), 0);
        assert!(b.adopted_remote().is_empty());
    }

    #[test]
    fn a_status_names_a_stalled_hold_and_an_over_one() {
        let seen = vec![
            (
                PathBuf::from("a.remote"),
                Seen {
                    label: "#9 check".into(),
                    units: 2,
                    active: true,
                    status: "queued".into(),
                    since_ms: 1,
                    over: None,
                },
            ),
            (
                PathBuf::from("b.remote"),
                Seen {
                    label: "#8 check".into(),
                    units: 1,
                    active: false,
                    over: Some("completed".into()),
                    ..Default::default()
                },
            ),
        ];
        let (confirmed, stale) = confirmation_of(&seen, 2 + STALL_BOUND_MS);
        assert_eq!(confirmed, 2);
        assert_eq!(stale.len(), 2);
        assert!(stale[0].1.starts_with("stalled"), "{stale:?}");
        assert!(stale[1].1.starts_with("run over"), "{stale:?}");
    }

    fn units_of(n: u32) -> std::collections::BTreeMap<String, u32> {
        std::collections::BTreeMap::from([("gha".to_string(), n)])
    }

    #[test]
    fn a_finished_shard_gives_its_unit_back_at_once_and_a_restart_counts_only_those_still_out() {
        use crate::sched::tests::{is_held, queue_gha, runner_broker};
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Hung);
        // Shard 2 of three has finished; 1 and 3 are still running.
        *gh.job_status.lock().unwrap() = Some(vec!["in_progress", "completed", "in_progress"]);
        let s = site(&r, gh.clone(), clock(), false);
        let logs = tempfile::tempdir().unwrap();
        let mut sp = spec("g1");
        sp.shards = 3;
        sp.shard_lists = vec![vec![], vec![], vec![]];
        let bdir = tempfile::tempdir().unwrap();
        let b = runner_broker(bdir.path(), 3, 1, 0);
        let lease = b
            .acquire(
                mason_core::TaskId(1),
                "#1 test step",
                mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                mason_scheduler::Needs::of(&[("gha", 3)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let grant = Grant::of(lease);
        let holds = logs.path().join("remote-holds");
        write_hold(
            &holds,
            "g1",
            &RemoteHold {
                key: "task 1".into(),
                label: "#1".into(),
                units: units_of(3),
                record: record_path(logs.path(), "g1"),
                kind: "test_step".into(),
                task: 1,
                ..Default::default()
            },
        );
        grant.note_hold(&holds, "g1");
        // The next in line needs one unit and waits: all three are held.
        let waiter = queue_gha(&b, 9);
        assert!(!is_held(&b, waiter));
        // The run is left as soon as the waiter is granted, with two shards still running.
        // The hold file is read then, while the run (and its record) is still out.
        let b2 = b.clone();
        let seen: Mutex<Vec<RemoteHold>> = Mutex::new(vec![]);
        let stop = || {
            is_held(&b2, waiter).then(|| {
                *seen.lock().unwrap() = running_holds(&holds);
                StopWhy::Skipped
            })
        };
        let out = execute(&s, &sp, logs.path(), &stop, &grant).unwrap();
        assert!(matches!(out, Outcome::Stopped(StopWhy::Skipped)));
        assert!(
            is_held(&b, waiter),
            "granted while shards 1 and 3 still ran"
        );
        assert_eq!(grant.units(), units_of(2));
        let kept = seen.lock().unwrap().clone();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].units, units_of(2));
        // A daemon started with that hold file counts two units: of three, one more is free.
        let again = tempfile::tempdir().unwrap();
        let b3 = runner_broker(again.path(), 3, 1, 0);
        // The daemon died with the run still out: its record is there.
        State {
            sha: "abc".into(),
            ..Default::default()
        }
        .save(&kept[0].record);
        b3.adopt_remote(&kept);
        let first = queue_gha(&b3, 1);
        let second = queue_gha(&b3, 2);
        assert!(is_held(&b3, first));
        assert!(
            !is_held(&b3, second),
            "two of the three units are the run's"
        );
    }

    #[test]
    fn shards_run_again_ask_for_their_units_again_at_the_runs_own_rank() {
        use crate::sched::tests::{is_held, queue_gha, runner_broker};
        let bdir = tempfile::tempdir().unwrap();
        let b = runner_broker(bdir.path(), 1, 1, 0);
        let lease = b
            .acquire(
                mason_core::TaskId(1),
                "#1 test step",
                mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                mason_scheduler::Needs::of(&[("gha", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let grant = Grant::of(lease);
        let first = queue_gha(&b, 8);
        // The shard finished: its unit goes to the one waiting.
        grant.give(&units_of(1));
        assert!(grant.units().is_empty());
        assert!(is_held(&b, first));
        // A younger request of the same kind queues; then the missing shard asks again.
        // (Through `acquire`, so it has waited as long as it says: `queue_gha` would age it.)
        let (tx, younger) = std::sync::mpsc::channel();
        let b9 = b.clone();
        std::thread::spawn(move || {
            let lease = b9.acquire(
                mason_core::TaskId(9),
                "#9 test step",
                mason_scheduler::Rank::new(false, 3, 0, 9, 9, false),
                mason_scheduler::Needs::of(&[("gha", 1)]),
                &|| true,
                &mut |_| {},
            );
            let _ = tx.send(lease);
        });
        let began = std::time::Instant::now();
        let queued = |n: usize| {
            while b.gha_waiting() < n {
                assert!(began.elapsed().as_secs() < 60, "{n} never queued");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        queued(1);
        let g2 = grant.clone();
        let again = std::thread::spawn(move || g2.ask_again(units_of(1), &|| None));
        queued(2);
        b.release_for_test(first, mason_core::TaskId(8));
        while !again.is_finished() {
            assert!(began.elapsed().as_secs() < 60, "the rerun was not granted");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(again.join().unwrap());
        assert_eq!(grant.units(), units_of(1));
        assert!(
            younger.try_recv().is_err(),
            "the rerun went before the younger request"
        );
    }

    /// A check queued for GitHub that is run on a node uses no runner: its unit goes back when
    /// the node takes it, and the one waiting is granted while the node still runs.
    #[test]
    fn a_check_sent_to_a_node_gives_its_runner_unit_to_the_next_in_line_while_it_runs() {
        use crate::sched::tests::{is_held, queue_gha, runner_broker};
        let bdir = tempfile::tempdir().unwrap();
        let b = runner_broker(bdir.path(), 1, 1, 0);
        let lease = b
            .acquire(
                mason_core::TaskId(1),
                "#1 check",
                mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                mason_scheduler::Needs::of(&[("gha", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let grant = Grant::of(lease);
        let waiting = queue_gha(&b, 2);
        assert_eq!(b.used("gha"), 1);
        assert!(!is_held(&b, waiting), "the pool is full");
        // The node takes the check: nothing of GitHub is used from here on.
        assert!(grant.give_runners());
        assert!(grant.units().is_empty());
        assert!(is_held(&b, waiting), "the waiting check got the unit");
        assert_eq!(b.used("gha"), 1, "only the other check holds it");
        assert!(!grant.give_runners(), "nothing more to give");
    }

    /// A node hands a check back after its runner units were given back: the check goes on to
    /// GitHub, and its lease (which still holds a local unit) asks for them again first.
    #[test]
    fn a_check_a_node_hands_back_asks_for_its_runner_units_again_though_its_lease_holds_a_local_unit(
    ) {
        let bdir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(bdir.path(), 2, 1, 0);
        let lease = b
            .acquire(
                mason_core::TaskId(1),
                "#1 check",
                mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                mason_scheduler::Needs::of(&[("compile", 1), ("gha", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let grant = Grant::of(lease);
        assert!(grant.give_runners());
        assert_eq!((b.used("gha"), b.used("compile")), (0, 1));
        assert!(grant.regain(units_of(1), &|| None));
        assert_eq!(grant.units(), units_of(1));
        assert_eq!(b.used("gha"), 1, "it holds a runner unit again");
        // The grant owns the lease, and the new lease replaces it: a run that goes to GitHub
        // needs no slot of this machine.
        assert_eq!(b.used("compile"), 0);
    }

    /// A check whose lease was for a slot alone (a node's, here a local one) and never held a
    /// runner unit goes on to GitHub when the slot's node gives it back: it asks the broker for
    /// the units first, in line, and does not push holding none ahead of every waiter.
    #[test]
    fn a_lease_never_granted_runner_units_asks_for_them_before_its_run_goes_to_github() {
        let bdir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(bdir.path(), 2, 1, 0);
        let lease = b
            .acquire(
                mason_core::TaskId(1),
                "#1 check",
                mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                mason_scheduler::Needs::of(&[("compile", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let grant = Grant::of(lease);
        assert!(!grant.give_runners(), "it holds no runner unit to give");
        assert_eq!(b.used("gha"), 0);
        assert!(grant.regain(units_of(1), &|| None));
        assert_eq!(grant.units(), units_of(1));
        assert_eq!(b.used("gha"), 1, "the run is counted before it is pushed");
        // Holding them now, it does not ask a second time.
        assert!(grant.regain(units_of(1), &|| None));
        assert_eq!(b.used("gha"), 1);
    }

    /// A batch's lease goes on holding this machine's slots when its runner units are given back;
    /// the next run on GitHub through that lease asks for units again before it pushes.
    #[test]
    fn a_given_up_grant_asks_again_though_its_lease_still_holds_a_local_slot() {
        let bdir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(bdir.path(), 2, 1, 0);
        let lease = b
            .acquire(
                mason_core::TaskId(1),
                "batch #1",
                mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                mason_scheduler::Needs::of(&[("compile", 1), ("gha", 2)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let giver = lease.giver();
        // A grant that says its units are held does not ask while the lease holds them.
        let held = Grant::borrowed(Some(giver.clone()), units_of(2));
        assert!(held.regain(units_of(2), &|| None));
        assert_eq!(
            (b.used("gha"), b.used("compile")),
            (2, 1),
            "nothing was asked"
        );
        // The lease gives its units back (jobs of an earlier run finished).
        giver.shrink(&units_of(2));
        assert_eq!((b.used("gha"), b.used("compile")), (0, 1));
        // One that says they were given back asks, and holds them until it is dropped.
        let again = Grant::borrowed_given_up(Some(giver));
        assert!(again.regain(units_of(2), &|| None));
        assert_eq!(again.units(), units_of(2));
        assert_eq!(b.used("gha"), 2);
        drop(again);
        assert_eq!(b.used("gha"), 0, "the units go with the run");
        assert_eq!(b.used("compile"), 1, "the lease keeps its slot");
        drop(lease);
    }

    /// The suites of a landing batch share the batch's lease: one that falls back to this machine
    /// gives back what it was lent, never the units another suite's run is out with.
    #[test]
    fn a_borrowed_grant_gives_back_only_what_it_was_lent() {
        let bdir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(bdir.path(), 3, 1, 0);
        let lease = b
            .acquire(
                mason_core::TaskId(1),
                "batch #1",
                mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                mason_scheduler::Needs::of(&[("compile", 1), ("gha", 3)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let out = Grant::borrowed(Some(lease.giver()), units_of(2));
        // A run that was lent nothing gives nothing back.
        assert!(!Grant::borrowed_given_up(Some(lease.giver())).give_back());
        assert_eq!(b.used("gha"), 3);
        // One lent a unit gives back that unit.
        assert!(Grant::borrowed(Some(lease.giver()), units_of(1)).give_back());
        assert_eq!(b.used("gha"), 2);
        assert_eq!(out.units(), units_of(2));
        assert_eq!(b.used("compile"), 1, "the lease keeps its slot");
        // The other run, granted fewer than it asked for, gives back what the lease has left.
        assert!(Grant::borrowed(Some(lease.giver()), units_of(4)).give_back());
        assert_eq!(b.used("gha"), 0);
    }

    #[test]
    fn a_macos_run_holds_a_unit_of_each_pool_and_a_sharded_one_holds_one_per_job() {
        let u = units_for("macos-14", 1);
        assert_eq!((u["gha"], u["gha-macos"]), (1, 1));
        let u = units_for("ubuntu-latest", 3);
        assert_eq!(u["gha"], 3);
        assert!(!u.contains_key("gha-macos"));
        assert_eq!(units_for("macos-latest", 3)["gha-macos"], 3);
        assert!(is_macos("[\"macos-14\"]") && !is_macos("ubuntu-latest"));
        assert_eq!(units_for("xcode-27", 1)["gha-macos"], 1);
        assert!(is_macos("[\"xcode-27-xlarge\"]"));
    }

    #[test]
    fn a_hold_is_kept_until_the_run_ends_and_is_dropped_once_its_record_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let holds = dir.path().join("remote-holds");
        let rec = dir.path().join("a.remote");
        let st = State {
            sha: "abc".into(),
            ..Default::default()
        };
        st.save(&rec);
        let h = RemoteHold {
            key: "task 4".into(),
            label: "#4".into(),
            units: units_for("macos-14", 1),
            record: rec.clone(),
            kind: "debt".into(),
            task: 4,
            suite: "unit".into(),
            project: "p".into(),
            // The record has no runner yet.
            queued: true,
        };
        write_hold(&holds, "a", &h);
        assert_eq!(running_holds(&holds), vec![h]);
        State {
            collected: true,
            ..st
        }
        .save(&rec);
        assert!(running_holds(&holds).is_empty());
    }

    fn job(
        name: &str,
        status: &str,
        steps: &[(&str, &str, &str)],
    ) -> mason_adapters::github::ActionJob {
        mason_adapters::github::ActionJob {
            id: 0,
            name: name.into(),
            status: status.into(),
            started_at: None,
            completed_at: None,
            conclusion: None,
            labels: vec![],
            html_url: String::new(),
            steps: steps
                .iter()
                .map(|(n, st, at)| mason_adapters::github::ActionStep {
                    name: (*n).into(),
                    status: (*st).into(),
                    started_at: (!at.is_empty()).then(|| (*at).into()),
                    conclusion: None,
                })
                .collect(),
        }
    }

    #[test]
    fn the_phase_of_a_run_in_progress_is_its_current_step_not_a_percentage() {
        let t0 = parse_iso("2026-11-20T10:00:00Z").unwrap() * 1000;
        let now = t0 + 4 * 60_000 + 5_000;
        let jobs = vec![
            job("plan", "completed", &[]),
            job(
                "run",
                "in_progress",
                &[
                    ("Set up job", "completed", "2026-11-20T10:00:00Z"),
                    ("run", "in_progress", "2026-11-20T10:00:00Z"),
                ],
            ),
        ];
        let text = phase_text(&jobs, 0, now, t0);
        assert_eq!(text, "on GitHub: running, 4 min");
        assert!(!text.contains('%'));
        let queued = vec![job("run", "queued", &[])];
        assert_eq!(
            phase_text(&queued, 0, now, t0),
            "on GitHub: waiting for a runner, 4 min"
        );
    }

    #[test]
    fn a_check_granted_fewer_units_than_its_shards_splits_that_many_ways_and_holds_them() {
        let spec = |id: &str| {
            spec_for(
                "p",
                id,
                None,
                "cargo test",
                Duration::from_secs(60),
                &[],
                "ubuntu-latest",
                "",
            )
        };
        let lists = |n: u32| vec![vec![]; n as usize];
        let dir = tempfile::tempdir().unwrap();
        let hosts = dir.path().join("hosts");
        let logs = dir.path().join("logs");
        let hold_units = |id: &str| {
            let kv = read_kv(&hold_file(&holds_dir(&hosts), id)).unwrap();
            kv.get("units").cloned().unwrap_or_default()
        };
        // Granted 3 of 8: three shards, three lists, and the hold records 3 units.
        let rs = split_for_grant(spec("c1"), 8, "shard-cmd", Some(3), false, lists);
        assert_eq!((rs.shards, rs.shard_lists.len()), (3, 3));
        assert_eq!(rs.shard_command.as_deref(), Some("shard-cmd"));
        let guard = HoldGuard::new(&hosts, &rs, "c1", "c1", rs.shards.max(1), &logs, "check", 1);
        assert_eq!(hold_units("c1"), "gha=3");
        drop(guard);
        // Granted 1: the whole command on one runner, one unit.
        let rs = split_for_grant(spec("c2"), 8, "shard-cmd", Some(1), false, lists);
        assert_eq!(rs.shards, 0);
        assert!(rs.shard_command.is_none() && rs.shard_lists.is_empty());
        let _guard = HoldGuard::new(&hosts, &rs, "c2", "c2", rs.shards.max(1), &logs, "check", 1);
        assert_eq!(hold_units("c2"), "gha=1");
        // Not a flexible lease: all eight.
        let rs = split_for_grant(spec("c3"), 8, "shard-cmd", None, false, lists);
        assert_eq!(rs.shards, 8);
    }

    #[test]
    fn a_prefixed_exit_check_splits_by_its_grant_and_waits_below_the_minimum() {
        let mk = |shards: u32, granted: u32| {
            let rs = spec_for(
                "p",
                "x",
                None,
                "MASON_EXIT_ONLY='a b' bash scripts/run-changed-exit-scripts.sh",
                Duration::from_secs(60),
                &[],
                "ubuntu-latest",
                "",
            );
            split_for_grant(rs, shards, "shard-cmd", Some(granted), false, |n| {
                vec![vec![]; n as usize]
            })
        };
        // exit-scripts, 4 shards: 4 units give 4 jobs; 2 is the least; 1 waits.
        assert_eq!(mk(4, 4).shards, 4);
        assert!(mk(4, 4).too_few_runners().is_none());
        assert!(mk(4, 2).too_few_runners().is_none());
        assert!(mk(4, 1).too_few_runners().is_some());
        // cargo-workspace, 8 shards: 8 give 8 jobs; 4 is the least; 3 waits.
        assert_eq!(mk(8, 8).shards, 8);
        assert_eq!(min_shards(8), 4);
        assert!(mk(8, 4).too_few_runners().is_none());
        assert!(mk(8, 3).too_few_runners().is_some());
        // A check narrowed to named tests has no shards: whole, never held back.
        let whole = mk(0, 1);
        assert_eq!(whole.shards_wanted, 0);
        assert!(whole.too_few_runners().is_none());
    }

    #[test]
    fn a_sharded_run_says_how_many_shards_are_done() {
        let mut jobs: Vec<_> = (1..=8)
            .map(|k| {
                let st = if k <= 3 { "completed" } else { "in_progress" };
                job(&format!("run ({k})"), st, &[])
            })
            .collect();
        jobs.insert(0, job("plan", "completed", &[]));
        assert_eq!(phase_text(&jobs, 8, 0, 0), "on GitHub: 3 of 8 shards done");
    }

    #[test]
    fn a_run_in_progress_reports_its_phase_without_repeating_it() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let mut s = site(&r, gh, clock(), false);
        let said: Arc<Mutex<Vec<String>>> = Arc::default();
        let sink = said.clone();
        s.on_phase = Some(Arc::new(move |t: &str| {
            sink.lock().unwrap().push(t.to_string())
        }));
        let logs = tempfile::tempdir().unwrap();
        let Ok(Outcome::Done(_)) = execute(&s, &spec("ph1"), logs.path(), &|| None, &Grant::test())
        else {
            panic!("not done")
        };
        let said = said.lock().unwrap();
        assert!(!said.is_empty());
        assert!(
            said.iter()
                .all(|t| t.starts_with("on GitHub: ") && !t.contains('%')),
            "{said:?}"
        );
        assert!(said.windows(2).all(|w| w[0] != w[1]), "{said:?}");
    }

    #[test]
    fn every_answered_poll_of_a_run_in_progress_is_told() {
        token();
        let r = repo();
        let t = tempfile::tempdir().unwrap();
        let zip = artifact(t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let mut s = site(&r, gh, clock(), false);
        let told: Arc<Mutex<Vec<String>>> = Arc::default();
        let sink = told.clone();
        s.on_poll = Some(Arc::new(move |id: &str, _: &str, _: &[_], every: u64| {
            assert!(every > 0);
            sink.lock().unwrap().push(id.to_string())
        }));
        let logs = tempfile::tempdir().unwrap();
        let Ok(Outcome::Done(_)) = execute(&s, &spec("po1"), logs.path(), &|| None, &Grant::test())
        else {
            panic!("not done")
        };
        let told = told.lock().unwrap();
        assert!(!told.is_empty());
        assert!(told.iter().all(|id| id == "po1"), "{told:?}");
    }

    #[test]
    fn iso_times_and_ref_names() {
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_iso("2026-11-20T10:00:06Z").unwrap() - parse_iso("2026-11-20T10:00:00Z").unwrap(),
            6
        );
        assert_eq!(
            parse_iso("2028-03-01T00:00:00Z").unwrap() - parse_iso("2028-02-28T00:00:00Z").unwrap(),
            2 * 86400
        );
        assert_eq!(
            parse_iso("2026-03-01T00:00:00Z").unwrap() - parse_iso("2026-02-28T00:00:00Z").unwrap(),
            86400
        );
        assert_eq!(parse_iso("garbage"), None);
        assert_eq!(
            ref_name("star app", "t5r7-u-cargo workspace"),
            "mason/run/star-app/t5r7-u-cargo-workspace"
        );
    }

    #[test]
    fn nothing_goes_remote_unless_a_test_forces_it() {
        assert_eq!(environmental(&env_err("x")), Some("x"));
        assert_eq!(environmental("plain"), None);
    }

    // ---- sharded runs (#701) ----

    /// A fake GitHub for a run split three ways: every shard has an artifact, except the shards
    /// in `lost` on the first run (its branch has no `-s` rerun suffix).
    struct ShardGh {
        bare: PathBuf,
        zips: std::collections::BTreeMap<u32, PathBuf>,
        lost: Vec<u32>,
        shas: Mutex<Vec<String>>,
        /// The wave (0-based) whose run never ends by itself: it completes once cancelled.
        hang_wave: Option<usize>,
        cancels: Mutex<u32>,
        /// Shards whose first-run artifact is a cut-off one (output, no `result.json`).
        cut_zips: std::collections::BTreeMap<u32, PathBuf>,
        /// The jobs ran for longer than the step limit allows (a cut-off at GitHub's limit); else
        /// a runner that was shut down part way.
        at_limit: bool,
        /// How many more downloads of a shard's first-run artifact answer 503.
        fails: Mutex<std::collections::BTreeMap<u32, u32>>,
        /// The shard of each first-run download asked for.
        downloads: Mutex<Vec<u32>>,
    }

    impl ShardGh {
        fn branch(&self) -> String {
            git_ok(
                &self.bare,
                &[
                    "for-each-ref",
                    "--format=%(refname:short)",
                    "refs/heads/mason/run",
                ],
            )
            .lines()
            .next()
            .unwrap_or("")
            .to_string()
        }
    }

    impl Http for ShardGh {
        fn send(&self, r: &Request) -> Result<Response, Transport> {
            let u = r.url.as_str();
            let run = |branch: &str| {
                let hung = self
                    .hang_wave
                    .is_some_and(|w| self.shas.lock().unwrap().len() == w + 1)
                    && *self.cancels.lock().unwrap() == 0;
                let status = if hung { "in_progress" } else { "completed" };
                serde_json::json!({"id": 77, "status": status, "conclusion": "success",
                    "head_branch": branch, "event": "push",
                    "html_url": "https://github.com/o/r/actions/runs/77",
                    "created_at": "2026-11-20T10:00:00Z"})
            };
            if r.method == "POST" && u.ends_with("/cancel") {
                *self.cancels.lock().unwrap() += 1;
                return Ok(Response {
                    status: 202,
                    headers: vec![],
                    body: "{}".into(),
                });
            }
            if r.method == "POST" && u.ends_with("/dispatches") {
                return Ok(Response {
                    status: 204,
                    headers: vec![],
                    body: String::new(),
                });
            }
            if u.contains("/actions/runs?head_sha=") {
                let sha = u
                    .split("head_sha=")
                    .nth(1)
                    .unwrap()
                    .split('&')
                    .next()
                    .unwrap();
                {
                    let mut shas = self.shas.lock().unwrap();
                    if !shas.iter().any(|s| s == sha) {
                        shas.push(sha.to_string());
                    }
                }
                return ok(serde_json::json!({"workflow_runs": [run(&self.branch())]}));
            }
            if u.ends_with("/actions/runs/77") {
                return ok(run(&self.branch()));
            }
            if u.contains("/actions/runs/77/jobs") {
                // Only a run that is still out has jobs worth reading: one a runner took.
                let status = run(&self.branch())["status"].clone();
                let ended = if self.at_limit && !self.branch().contains("-s1") {
                    serde_json::json!("2026-11-20T11:00:06Z")
                } else {
                    serde_json::Value::Null
                };
                return ok(serde_json::json!({"jobs": [{"id": 9000, "name": "run (1)",
                    "status": status, "started_at": "2026-11-20T10:00:06Z",
                    "completed_at": ended}]}));
            }
            if u.contains("/actions/runs/77/artifacts") {
                let rerun = self.branch().contains("-s1");
                let name = u.split("name=").nth(1).unwrap_or("");
                let k: u32 = name.rsplit('-').next().unwrap().parse().unwrap();
                if !rerun && self.lost.contains(&k) {
                    return ok(serde_json::json!({"artifacts": []}));
                }
                return ok(
                    serde_json::json!({"artifacts": [{"name": name, "expired": false,
                    "archive_download_url": format!("https://api.github.com/artifact/zip/{k}")}]}),
                );
            }
            Err(Transport(format!("fake GitHub: no answer for {u}")))
        }

        fn download(&self, r: &Request, dest: &Path) -> Result<Response, Transport> {
            let k: u32 = r.url.rsplit('/').next().unwrap().parse().unwrap();
            if !self.branch().contains("-s1") {
                self.downloads.lock().unwrap().push(k);
                if let Some(n) = self.fails.lock().unwrap().get_mut(&k).filter(|n| **n > 0) {
                    *n -= 1;
                    return Ok(Response {
                        status: 503,
                        headers: vec![],
                        body: "ServerBusy".into(),
                    });
                }
            }
            let from = match self.cut_zips.get(&k) {
                Some(z) if !self.branch().contains("-s1") => z,
                _ => &self.zips[&k],
            };
            std::fs::copy(from, dest).map_err(|e| Transport(e.to_string()))?;
            Ok(Response {
                status: 200,
                headers: vec![],
                body: String::new(),
            })
        }
    }

    #[test]
    fn the_leave_list_goes_to_run_json_under_its_own_key_for_a_sharded_run_only() {
        for (shard_command, leave) in [
            (Some("shard".to_string()), vec!["a::b", "c"]),
            (None, vec![]),
        ] {
            let mut s = spec("x1");
            s.shard_command = shard_command;
            s.env
                .push((LEAVE_TESTS_ENV.to_string(), "a::b\nc".to_string()));
            take_leave(&mut s);
            assert_eq!(s.leave, leave);
            assert!(s.skip.is_empty(), "left out is not credited");
            let v: serde_json::Value = serde_json::from_str(&run_json(&s)).unwrap();
            assert_eq!(v["leave"], serde_json::json!(leave));
            assert_eq!(v["skip"], serde_json::json!([]));
            assert!(v["env"].get(LEAVE_TESTS_ENV).is_none());
        }
        // A landing command does not carry the names: a run of the shard script that is not
        // split reads them from run.json, and never looks for this machine's list file.
        let mut s = spec("x2");
        s.command = "python3 -I scripts/test-shard.py -- cargo test".into();
        for (k, v) in [(LEAVE_TESTS_ENV, "a::b"), (RUN_JSON_ENV, "/here.json")] {
            s.env.push((k.to_string(), v.to_string()));
        }
        take_leave(&mut s);
        assert_eq!(s.leave, ["a::b"]);
        assert!(s.env.iter().all(|(k, _)| k != RUN_JSON_ENV));
    }

    fn sharded_spec(id: &str, lists: &[&[&str]]) -> RunSpec {
        RunSpec {
            shards: lists.len() as u32,
            shard_lists: lists
                .iter()
                .map(|l| l.iter().map(|t| t.to_string()).collect())
                .collect(),
            shard_command: Some("python3 -I scripts/test-shard.py -- cargo test".into()),
            ..spec(id)
        }
    }

    /// Run a 3-way spec against `lost`; returns the result and the fake.
    fn run_three(outputs: [(&str, i32); 3], lost: Vec<u32>) -> (Finished, Arc<ShardGh>, Repo) {
        run_shards(&outputs, lost, 0)
    }

    /// Run a spec with one shard per output, `width` of them at a time (0: all together).
    fn run_shards(
        outputs: &[(&str, i32)],
        lost: Vec<u32>,
        width: u32,
    ) -> (Finished, Arc<ShardGh>, Repo) {
        run_shards_hanging(outputs, lost, width, None)
    }

    /// [`run_shards`] where the run of wave `hang_wave` (0-based) never ends until cancelled.
    fn run_shards_hanging(
        outputs: &[(&str, i32)],
        lost: Vec<u32>,
        width: u32,
        hang_wave: Option<usize>,
    ) -> (Finished, Arc<ShardGh>, Repo) {
        run_shards_full(outputs, lost, width, hang_wave, &[], false, &[])
    }

    /// [`run_shards_hanging`] where the first run of the shards in `cut` (with the output given
    /// for them) left no `result.json`; `at_limit`: its job ran past the step limit; `fails`:
    /// (shard, how many downloads of its first-run artifact fail). A run still asking after a
    /// hundred downloads is stopped, and so does not finish.
    fn run_shards_full(
        outputs: &[(&str, i32)],
        lost: Vec<u32>,
        width: u32,
        hang_wave: Option<usize>,
        cut: &[u32],
        at_limit: bool,
        fails: &[(u32, u32)],
    ) -> (Finished, Arc<ShardGh>, Repo) {
        let r = repo();
        token();
        let mut zips = std::collections::BTreeMap::new();
        let mut cut_zips = std::collections::BTreeMap::new();
        for (i, (out, code)) in outputs.iter().enumerate() {
            let d = r._t.path().join(format!("shard{}", i + 1));
            std::fs::create_dir_all(&d).unwrap();
            zips.insert(i as u32 + 1, artifact(&d, out, *code, None));
            if cut.contains(&(i as u32 + 1)) {
                let c = r._t.path().join(format!("cut{}", i + 1));
                std::fs::create_dir_all(&c).unwrap();
                cut_zips.insert(i as u32 + 1, cut_artifact(&c, out));
            }
        }
        let gh = Arc::new(ShardGh {
            bare: r.bare.clone(),
            zips,
            lost,
            shas: Mutex::new(vec![]),
            hang_wave,
            cancels: Mutex::new(0),
            cut_zips,
            at_limit,
            fails: Mutex::new(fails.iter().copied().collect()),
            downloads: Default::default(),
        });
        let site = Site {
            cwd: r.wt.clone(),
            remote: "origin".into(),
            base_ref: "origin/main".into(),
            workflow: "mason-run.yml".into(),
            branch_workflows: Default::default(),
            pickup_timeout: Duration::from_secs(1200),
            fallback_local: false,
            spill_after: None,
            local_room: None,
            node_move: None,
            local_barred: None,
            no_place_wait: None,
            resplit: None,
            test_env: vec![],
            // Linux, the OS of the tests' `ubuntu-latest` runs, so a fallback here is allowed on any
            // machine that runs the test; the OS rule has its own test.
            host_os: crate::nodes::Os::Linux,
            default_label_free: false,
            gh: GitHub::new(
                gh.clone(),
                "https://api.github.com",
                "o/r",
                TokenRef::Env("MASON_TEST_REMOTE_TOKEN".into()),
            ),
            clock: clock(),
            poll_s: 10,
            env_retry: Duration::from_secs(30),
            on_phase: None,
            on_wait: None,
            grant_wait: None,
            on_poll: None,
            owner_tag: String::new(),
        };
        let dir = r._t.path().join("runs");
        let lists: Vec<&[&str]> = if outputs.len() == 3 {
            vec![&["a", "b"], &["c"], &["d"]]
        } else {
            ["a", "b", "c", "d", "e", "f"][..outputs.len()]
                .iter()
                .map(std::slice::from_ref)
                .collect()
        };
        let mut spec = sharded_spec("sh1", &lists);
        spec.width = width;
        let stop = || (gh.downloads.lock().unwrap().len() > 100).then_some(StopWhy::Skipped);
        let Ok(Outcome::Done(f)) = execute_sharded(&site, &spec, &dir, &stop, &Grant::test())
        else {
            panic!("the sharded run did not finish");
        };
        (f, gh, r)
    }

    const A: &str = "test a ... ok\ntest b ... ok\n";
    const C: &str = "test c ... ok\n";
    const D: &str = "test d ... ok\n";

    fn downloads_of(gh: &ShardGh, k: u32) -> usize {
        let all = gh.downloads.lock().unwrap();
        all.iter().filter(|d| **d == k).count()
    }

    /// #3992: the shards that do download do not clear the count of the one that never does: it
    /// ends as a missing shard, run again by itself, and the others' results are kept.
    #[test]
    fn a_shard_that_never_downloads_ends_as_missing_beside_shards_that_do() {
        let outputs = [(A, 0), (C, 0), (D, 0)];
        let (f, gh, _) = run_shards_full(&outputs, vec![], 0, None, &[], false, &[(2, u32::MAX)]);
        assert_eq!(f.output, format!("{A}{C}{D}"));
        assert_eq!((f.code, f.missing.len(), f.parts.len()), (0, 0, 3));
        assert!(downloads_of(&gh, 2) >= DOWNLOAD_FAILS_MAX as usize);
        assert_eq!((downloads_of(&gh, 1), downloads_of(&gh, 3)), (1, 1));
        // The first run and the rerun of the shard that was missing.
        assert_eq!(gh.shas.lock().unwrap().len(), 2);
    }

    /// #3992: a shard that arrived stays on disk while another's download is tried again.
    #[test]
    fn a_shard_already_downloaded_is_not_fetched_again() {
        let outputs = [(A, 0), (C, 0), (D, 0)];
        let (f, gh, _) = run_shards_full(&outputs, vec![], 0, None, &[], false, &[(2, 1)]);
        assert_eq!(f.output, format!("{A}{C}{D}"));
        assert_eq!(
            [1, 2, 3].map(|k| downloads_of(&gh, k)),
            [1, 2, 1],
            "{:?}",
            gh.downloads.lock().unwrap()
        );
        assert_eq!(gh.shas.lock().unwrap().len(), 1);
    }

    #[test]
    fn three_shards_are_one_result_in_shard_order() {
        let (f, gh, r) = run_three([(A, 0), (C, 0), (D, 0)], vec![]);
        assert_eq!(f.output, format!("{A}{C}{D}"));
        assert_eq!((f.code, f.missing.len(), f.parts.len()), (0, 0, 3));
        assert_eq!(
            f.parts.iter().map(|p| p.listed).collect::<Vec<_>>(),
            [2, 1, 1]
        );
        // One run, one snapshot: the runners are told the matrix and their lists.
        let shas = gh.shas.lock().unwrap().clone();
        assert_eq!(shas.len(), 1);
        let json: serde_json::Value = serde_json::from_str(&git_ok(
            &r.wt,
            &["show", &format!("{}:.mason/run.json", shas[0])],
        ))
        .unwrap();
        assert_eq!(json["matrix"], serde_json::json!([1, 2, 3]));
        assert_eq!(json["shard_lists"][0], serde_json::json!(["a", "b"]));
        assert!(json["shard_command"]
            .as_str()
            .unwrap()
            .contains("test-shard.py"));
    }

    fn matrix_of(gh: &ShardGh, r: &Repo, sha: &str) -> serde_json::Value {
        let _ = gh;
        let json: serde_json::Value =
            serde_json::from_str(&git_ok(&r.wt, &["show", &format!("{sha}:.mason/run.json")]))
                .unwrap();
        json["matrix"].clone()
    }

    #[test]
    fn a_bounded_split_starts_two_of_four_shards_and_the_others_follow_in_a_second_run() {
        let (f, gh, r) = run_shards(&[(A, 0), (C, 0), (D, 0), ("test e ... ok\n", 0)], vec![], 2);
        // One answer, in shard order, from four shards.
        assert_eq!(f.output, format!("{A}{C}{D}test e ... ok\n"));
        assert_eq!((f.code, f.missing.len(), f.parts.len()), (0, 0, 4));
        // Two dispatches: shards 1 and 2 first, then 3 and 4.
        let shas = gh.shas.lock().unwrap().clone();
        assert_eq!(shas.len(), 2, "{shas:?}");
        assert_eq!(matrix_of(&gh, &r, &shas[0]), serde_json::json!([1, 2]));
        assert_eq!(matrix_of(&gh, &r, &shas[1]), serde_json::json!([3, 4]));
    }

    #[test]
    fn a_wave_cut_off_at_its_limit_ends_the_whole_split_as_timed_out() {
        // Wave two of two never ends: it is cancelled at its limit, no later wave or rerun
        // follows, and the answer says it was cut off (decision 2437).
        let (f, gh, _) = run_shards_hanging(
            &[(A, 0), (C, 0), (D, 0), ("test e ... ok\n", 0)],
            vec![],
            2,
            Some(1),
        );
        assert!(f.timed_out, "{f:?}");
        assert_eq!(*gh.cancels.lock().unwrap(), 1);
        assert_eq!(gh.shas.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_split_with_width_for_every_shard_is_one_run_as_before() {
        let (_, gh, r) = run_shards(&[(A, 0), (C, 0), (D, 0)], vec![], 3);
        let shas = gh.shas.lock().unwrap().clone();
        assert_eq!(shas.len(), 1);
        assert_eq!(matrix_of(&gh, &r, &shas[0]), serde_json::json!([1, 2, 3]));
    }

    #[test]
    fn a_red_shard_of_a_later_wave_is_still_the_merged_answer() {
        let (f, _, _) = run_shards(
            &[(A, 0), (C, 0), (D, 0), ("test e ... FAILED\n", 101)],
            vec![],
            2,
        );
        assert_eq!(f.code, 101);
        assert!(f.output.contains("test a ... ok") && f.output.contains("test e ... FAILED"));
    }

    #[test]
    fn a_shell_expansion_is_not_an_unfilled_placeholder() {
        assert!(!unfilled(
            "python3 \"${MASON_GATES:-.}/scripts/test-shard.py\" -- cargo test"
        ));
        assert!(!unfilled(
            "RUSTDOC=\"${MASON_GATES:-$PWD}/x\" cargo test -p a --lib"
        ));
        assert!(unfilled("cargo test {tests_for_change}"));
        assert!(unfilled("${A} cargo test {packages}"));
        assert!(unfilled("{project_test} --lib"));
        assert!(!unfilled("cargo test -p a"));
    }

    #[test]
    fn a_narrowed_run_whose_shard_command_names_the_gate_scripts_is_split() {
        let mut s = mason_testing::Suite::new("w", "narrowed", mason_testing::ParserKind::Tap);
        s.shards = 4;
        s.narrowed = true;
        s.dev_shard_command = Some(
            "python3 -I \"${MASON_GATES:-.}/scripts/test-shard.py\" -- cargo test -p a --lib"
                .into(),
        );
        assert_eq!(jobs_of(Some(&s), "narrowed"), 4);
        // One still holding a placeholder was not filled in, and runs on one runner.
        s.dev_shard_command = Some("test-shard.py -- cargo test {tests_for_change}".into());
        assert_eq!(jobs_of(Some(&s), "narrowed"), 1);
    }

    #[test]
    fn a_narrowed_run_of_several_groups_in_one_call_of_the_script_gets_the_suites_shards() {
        let mut s = mason_testing::Suite::new("w", "narrowed", mason_testing::ParserKind::Tap);
        s.shards = 8;
        s.narrowed = true;
        s.command = "narrowed".into();
        // Seventeen groups, some filtered, as one call: no `{...}` is left in it.
        let groups: Vec<String> = (0..17)
            .map(|i| {
                if i == 3 {
                    "cargo test -p mason-daemon".to_string()
                } else {
                    format!("cargo test -p c{i} --lib -- m{i}::")
                }
            })
            .collect();
        let sc = format!(
            "python3 -I \"${{MASON_GATES:-.}}/scripts/test-shard.py\" -- {}",
            groups.join(" +++ ")
        );
        s.dev_shard_command = Some(sc.clone());
        assert_eq!(shard_command(&s, "narrowed"), Some(sc.as_str()));
        assert_eq!(jobs_of(Some(&s), "narrowed"), 8);
        // Not for another command, nor for an unsharded suite.
        assert_eq!(shard_command(&s, "other"), None);
        s.shards = 1;
        assert_eq!(jobs_of(Some(&s), "narrowed"), 1);
    }

    #[test]
    fn a_runs_concurrent_runners_are_its_width_or_all_its_shards() {
        let mut sp = spec("w");
        sp.shards = 4;
        assert_eq!(sp.concurrent(), 4);
        sp.width = 2;
        assert_eq!(sp.concurrent(), 2);
        sp.width = 9;
        assert_eq!(sp.concurrent(), 4);
        sp.shards = 0;
        sp.width = 0;
        assert_eq!(sp.concurrent(), 1);
    }

    #[test]
    fn one_red_shard_makes_the_merge_red_and_keeps_the_others_output() {
        let (f, _, _) = run_three([(A, 0), ("test c ... FAILED\n", 101), (D, 0)], vec![]);
        assert_eq!(f.code, 101);
        assert!(f.output.contains("test c ... FAILED") && f.output.contains("test d ... ok"));
    }

    #[test]
    fn a_shard_cut_off_at_the_step_limit_keeps_the_finished_shards_output_under_its_heading() {
        let (f, _, _) =
            run_shards_full(&[(A, 0), (C, 0), (D, 0)], vec![], 0, None, &[2], true, &[]);
        assert!(f.timed_out, "{f:?}");
        assert!(
            f.output
                .contains("--- shard 1 (finished) ---\ntest a ... ok"),
            "{}",
            f.output
        );
        assert!(
            f.output.contains("--- shard 2 ---\ntest c ... ok"),
            "{}",
            f.output
        );
        assert!(
            f.output.contains("--- shard 3 (finished) ---"),
            "{}",
            f.output
        );
    }

    #[test]
    fn a_shard_with_output_and_no_result_before_the_limit_is_made_again_alone() {
        // A runner shut down part way: its upload has output and no result. Not a cut-off, not a
        // red: that shard runs again by itself and the others are kept.
        let (f, gh, _) =
            run_shards_full(&[(A, 0), (C, 0), (D, 0)], vec![], 0, None, &[2], false, &[]);
        assert!(!f.timed_out);
        assert_eq!((f.code, f.missing.len(), f.parts.len()), (0, 0, 3));
        assert_eq!(f.output, format!("{A}{C}{D}"));
        assert_eq!(
            gh.shas.lock().unwrap().len(),
            2,
            "a second run for shard 2 only"
        );
    }

    #[test]
    fn a_wave_cut_off_keeps_the_earlier_waves_finished_shards_in_its_output() {
        let (f, _, _) = run_shards_hanging(
            &[(A, 0), (C, 0), (D, 0), ("test e ... ok\n", 0)],
            vec![],
            2,
            Some(1),
        );
        assert!(f.timed_out, "{f:?}");
        assert!(
            f.output
                .contains("--- shard 1 (finished) ---\ntest a ... ok"),
            "{}",
            f.output
        );
        assert!(
            f.output.contains("--- shard 2 (finished) ---"),
            "{}",
            f.output
        );
    }

    #[test]
    fn a_shard_that_never_ran_is_made_again_alone_and_the_others_are_kept() {
        let (f, gh, r) = run_three([(A, 0), (C, 0), (D, 0)], vec![2]);
        assert_eq!(f.output, format!("{A}{C}{D}"));
        assert_eq!(f.code, 0);
        let shas = gh.shas.lock().unwrap().clone();
        assert_eq!(shas.len(), 2, "a second run for the missing shard");
        let second: serde_json::Value = serde_json::from_str(&git_ok(
            &r.wt,
            &["show", &format!("{}:.mason/run.json", shas[1])],
        ))
        .unwrap();
        assert_eq!(second["matrix"], serde_json::json!([2]));
        assert_eq!(second["shards"], 3);
    }

    /// A 3-way map run against `lost`: each shard's artifact carries its result file, and a lost
    /// shard sends nothing in the first run. Returns the answer, the fake and the checkout.
    fn run_map_shards(lost: Vec<u32>) -> (Result<Outcome, Fail>, Arc<ShardGh>, Repo) {
        let r = repo();
        token();
        let mut zips = std::collections::BTreeMap::new();
        for k in 1..=3u32 {
            let d = r._t.path().join(format!("shard{k}"));
            std::fs::create_dir_all(&d).unwrap();
            let file = format!("covmap-shard-{k}.kv");
            zips.insert(k, artifact(&d, "measured\n", 0, Some((&file, "map\n"))));
        }
        let gh = Arc::new(ShardGh {
            bare: r.bare.clone(),
            zips,
            lost,
            shas: Mutex::new(vec![]),
            hang_wave: None,
            cancels: Mutex::new(0),
            cut_zips: Default::default(),
            at_limit: false,
            fails: Default::default(),
            downloads: Default::default(),
        });
        let mut s = site(
            &r,
            FakeGh::new(&r, &artifact(r._t.path(), GREEN, 0, None), Mode::Normal),
            clock(),
            false,
        );
        s.gh = GitHub::new(
            gh.clone(),
            "https://api.github.com",
            "o/r",
            TokenRef::Env("MASON_TEST_REMOTE_TOKEN".into()),
        );
        let mut sp = sharded_spec("cm1", &[&[], &[], &[]]);
        sp.partial_lists = true;
        sp.keep_delivered = true;
        sp.results_file = Some("covmap-shard-*.kv".into());
        let dir = r._t.path().join("runs");
        let out = execute_sharded(&s, &sp, &dir, &|| None, &Grant::test());
        (out, gh, r)
    }

    #[test]
    fn a_map_run_with_a_dead_shard_keeps_the_others_and_dispatches_once() {
        let (out, gh, r) = run_map_shards(vec![2]);
        let Ok(Outcome::Done(f)) = out else {
            panic!("the delivered shards are the answer: {out:?}");
        };
        assert_eq!((f.code, f.missing.len()), (0, 0));
        assert_eq!(f.parts.iter().map(|p| p.shard).collect::<Vec<_>>(), [1, 3]);
        assert_eq!(gh.shas.lock().unwrap().len(), 1, "no shard is run again");
        for (k, there) in [(1, true), (2, false), (3, true)] {
            let file = r.wt.join(format!("covmap-shard-{k}.kv"));
            assert_eq!(file.exists(), there, "shard {k}");
        }
    }

    #[test]
    fn a_map_run_where_every_shard_died_is_an_error() {
        let (out, gh, _r) = run_map_shards(vec![1, 2, 3]);
        assert!(matches!(out, Err(Fail::Environmental(_))), "{out:?}");
        assert_eq!(gh.shas.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_build_goes_in_its_own_field_not_joined_to_the_command() {
        let mut sp = spec("b1");
        sp.command = "cd sub && true".into();
        sp.shard_command = Some("cd sub && true {shard}".into());
        let sp = with_build(sp, Some("cd sub && true"));
        let v: serde_json::Value = serde_json::from_str(&run_json(&sp)).unwrap();
        assert_eq!(v["build"], "cd sub && true");
        assert_eq!(v["command"], "cd sub && true");
        assert_eq!(v["shard_command"], "cd sub && true {shard}");
        let none = with_build(spec("b2"), None);
        assert!(none.build.is_none());
    }
    #[test]
    fn job_names_of_a_sharded_run_are_run_jobs() {
        assert!(is_run_job("run") && is_run_job("run (3)"));
        assert!(!is_run_job("plan") && !is_run_job("running"));
    }

    /// A fake Actions API: per repository, runs in two lists (`in_progress`, `queued`) behind one
    /// ETag, jobs with labels, a repository the token cannot read, and a request log.
    type Retried = (
        Result<(Option<Outcome>, Vec<String>), String>,
        Arc<FakeGh>,
        Vec<String>,
    );
    type FakeJobs = Vec<(String, String)>;
    type FakeRuns = Vec<(u64, String, String, FakeJobs)>;
    type FakeSeed<'a> = Vec<(&'a str, Vec<(u64, &'a str, &'a str, FakeJobs)>)>;

    #[derive(Default)]
    struct FakeActions {
        etag: Mutex<String>,
        /// repo -> run id -> (workflow name, workflow file, jobs as (status, label))
        repos: Mutex<std::collections::BTreeMap<String, FakeRuns>>,
        log: Mutex<Vec<String>>,
        /// Runs GitHub lists as queued that have no job: (repo, id, workflow file, created_at).
        ghosts: Mutex<Vec<(String, u64, String, String)>>,
        /// The ETag of a run's jobs, where it differs from the lists'.
        job_etags: Mutex<std::collections::BTreeMap<u64, String>>,
        /// Runs whose jobs answer 500.
        broken: Mutex<Vec<u64>>,
    }

    impl Http for FakeActions {
        fn send(
            &self,
            r: &mason_adapter_api::http::Request,
        ) -> Result<mason_adapter_api::http::Response, mason_adapter_api::http::Transport> {
            use mason_adapter_api::http::Response;
            self.log.lock().unwrap().push(r.url.clone());
            let ok = |body: serde_json::Value, etag: Option<String>| {
                Ok(Response {
                    status: 200,
                    headers: etag.map(|e| ("etag".to_string(), e)).into_iter().collect(),
                    body: body.to_string(),
                })
            };
            let status = |code: u16| {
                Ok(Response {
                    status: code,
                    headers: vec![],
                    body: "{\"message\": \"x\"}".into(),
                })
            };
            let rest = r.url.split("/repos/").nth(1).unwrap_or_default();
            let repo: String = rest.split('/').take(2).collect::<Vec<_>>().join("/");
            let repos = self.repos.lock().unwrap();
            let Some(runs) = repos.get(&repo) else {
                return status(404);
            };
            let etag = self.etag.lock().unwrap().clone();
            let not_modified = r
                .headers
                .iter()
                .any(|(k, v)| k == "If-None-Match" && *v == etag);
            if let Some(q) = r.url.split("/actions/runs?status=").nth(1) {
                if not_modified {
                    return status(304);
                }
                let want = q.split('&').next().unwrap();
                let mut list: Vec<_> = runs
                    .iter()
                    .filter(|(_, _, _, jobs)| jobs.iter().any(|(st, _)| st == want))
                    .map(|(id, name, path, _)| {
                        serde_json::json!({"id": id, "name": name, "path": path})
                    })
                    .collect();
                if want == "queued" {
                    for (g_repo, id, path, created) in self.ghosts.lock().unwrap().iter() {
                        if *g_repo == repo {
                            list.push(serde_json::json!({
                                "id": id, "name": "mason-run", "path": path, "created_at": created
                            }));
                        }
                    }
                }
                return ok(serde_json::json!({"workflow_runs": list}), Some(etag));
            }
            if let Some(id) = r.url.split("/actions/runs/").nth(1) {
                let id: u64 = id.split('/').next().unwrap().parse().unwrap();
                if self.broken.lock().unwrap().contains(&id) {
                    return status(500);
                }
                let etag = self
                    .job_etags
                    .lock()
                    .unwrap()
                    .get(&id)
                    .cloned()
                    .unwrap_or(etag);
                if r.headers
                    .iter()
                    .any(|(k, v)| k == "If-None-Match" && *v == etag)
                {
                    return status(304);
                }
                let jobs: Vec<_> = runs
                    .iter()
                    .filter(|(i, ..)| *i == id)
                    .flat_map(|(_, _, _, jobs)| jobs)
                    .map(|(st, label)| serde_json::json!({"name": "j", "status": st, "labels": [label]}))
                    .collect();
                return ok(serde_json::json!({"jobs": jobs}), Some(etag));
            }
            Err(mason_adapter_api::http::Transport(format!(
                "unexpected {}",
                r.url
            )))
        }
    }

    fn jobs(n: usize, status: &str, label: &str) -> Vec<(String, String)> {
        (0..n)
            .map(|_| (status.to_string(), label.to_string()))
            .collect()
    }

    fn source(api: &Arc<FakeActions>, repo: &str, own: &[&str]) -> (AccountRepo, GitHub) {
        token();
        (
            AccountRepo {
                api: "https://api.github.com".into(),
                repo: repo.into(),
                token: "env:MASON_TEST_REMOTE_TOKEN".into(),
                own: own.iter().map(|s| s.to_string()).collect(),
            },
            GitHub::new(
                api.clone(),
                "https://api.github.com",
                repo,
                TokenRef::Env("MASON_TEST_REMOTE_TOKEN".into()),
            ),
        )
    }

    fn fake(repos: FakeSeed) -> Arc<FakeActions> {
        let api = Arc::new(FakeActions {
            etag: Mutex::new("\"a\"".into()),
            ..Default::default()
        });
        for (repo, runs) in repos {
            api.repos.lock().unwrap().insert(
                repo.into(),
                runs.into_iter()
                    .map(|(i, n, p, j)| (i, n.to_string(), p.to_string(), j))
                    .collect(),
            );
        }
        api
    }

    #[test]
    fn queued_jobs_in_other_repositories_and_the_ceiling_limit_what_mason_may_take() {
        let api = fake(vec![
            (
                "o/star",
                vec![(
                    1,
                    "pr-gate",
                    ".github/workflows/pr-gate.yml",
                    jobs(3, "queued", "ubuntu-latest"),
                )],
            ),
            (
                "o/mason",
                vec![
                    (
                        2,
                        "CI",
                        ".github/workflows/ci.yml",
                        jobs(2, "in_progress", "ubuntu-latest"),
                    ),
                    (
                        3,
                        "MASON run",
                        ".github/workflows/mason-run.yml",
                        jobs(4, "in_progress", "ubuntu-latest"),
                    ),
                ],
            ),
        ]);
        let sources = [
            source(&api, "o/mason", &["mason-run.yml"]),
            source(&api, "o/star", &[]),
        ];
        let mut seen = AccountJobs::default();
        let other = seen.poll(&sources, 1000);
        assert_eq!(
            (other.gha(), other.macos()),
            (5, 0),
            "MASON's own run is not counted"
        );
        assert!(
            other.label.contains("star pr-gate 3 queued"),
            "{}",
            other.label
        );
        assert!(
            other.label.contains("mason CI 2 running"),
            "{}",
            other.label
        );
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 16, 4, 0);
        b.set_limit("gha_ceiling", 6).unwrap();
        b.set_other_jobs(other);
        let ids: Vec<u64> = (1..=7)
            .map(|t| crate::sched::tests::queue_gha(&b, t))
            .collect();
        assert_eq!(
            ids.iter()
                .filter(|i| crate::sched::tests::is_held(&b, **i))
                .count(),
            4,
            "ceiling 6 less the 2 running jobs; the 3 queued ones take no unit (#818)"
        );
        // The jobs finish, under a new ETag.
        api.repos.lock().unwrap().get_mut("o/star").unwrap().clear();
        api.repos
            .lock()
            .unwrap()
            .get_mut("o/mason")
            .unwrap()
            .clear();
        *api.etag.lock().unwrap() = "\"b\"".into();
        let other = seen.poll(&sources, 2000);
        assert_eq!(other.gha(), 0);
        b.set_other_jobs(other);
        assert_eq!(
            ids.iter()
                .filter(|i| crate::sched::tests::is_held(&b, **i))
                .count(),
            6
        );
    }

    #[test]
    fn a_queued_run_with_no_job_for_hours_is_a_ghost_and_not_asked_about_again() {
        // Pure: only a queued run with no job, older than the bound, is one.
        let now = parse_iso("2026-12-16T18:00:00Z").unwrap() * 1000;
        assert!(is_ghost_run(1, "2026-12-07T10:00:00Z", true, now));
        assert!(!is_ghost_run(1, "2026-12-16T17:00:00Z", true, now), "young");
        assert!(
            !is_ghost_run(1, "2026-12-07T10:00:00Z", false, now),
            "has jobs"
        );
        assert!(
            !is_ghost_run(0, "2026-12-07T10:00:00Z", true, now),
            "running list"
        );
        assert!(!is_ghost_run(1, "", true, now), "age unknown");

        // Through the poll: the ghost counts nothing, and its jobs are read once, not again.
        let api = fake(vec![("o/r", vec![])]);
        api.ghosts.lock().unwrap().push((
            "o/r".into(),
            47_899_956_152,
            ".github/workflows/mason-run.yml".into(),
            "2026-12-07T10:00:00Z".into(),
        ));
        let sources = [source(&api, "o/r", &["mason-run.yml"])];
        let mut seen = AccountJobs::default();
        let jobs_asked = |api: &Arc<FakeActions>| {
            api.log
                .lock()
                .unwrap()
                .iter()
                .filter(|u| u.contains("/jobs"))
                .count()
        };
        assert_eq!(seen.poll(&sources, now).gha(), 0);
        assert_eq!(jobs_asked(&api), 1);
        // The lists change (a new ETag) and long enough has passed: a ghost is not read again.
        *api.etag.lock().unwrap() = "\"b\"".into();
        assert_eq!(seen.poll(&sources, now + 10 * JOBS_AGAIN_MS).gha(), 0);
        assert_eq!(jobs_asked(&api), 1, "the ghost's jobs are not asked again");

        // A young one with no job yet is read again as any queued run is.
        let api = fake(vec![("o/r", vec![])]);
        api.ghosts.lock().unwrap().push((
            "o/r".into(),
            7,
            ".github/workflows/mason-run.yml".into(),
            "2026-12-16T17:59:00Z".into(),
        ));
        let sources = [source(&api, "o/r", &["mason-run.yml"])];
        let mut seen = AccountJobs::default();
        seen.poll(&sources, now);
        *api.etag.lock().unwrap() = "\"b\"".into();
        seen.poll(&sources, now + 2 * JOBS_AGAIN_MS);
        assert_eq!(jobs_asked(&api), 2);
    }

    #[test]
    fn a_run_whose_list_status_is_unchanged_has_its_jobs_asked_again_only_after_a_while() {
        let one = |n: usize| {
            vec![(
                1,
                "CI",
                ".github/workflows/ci.yml",
                jobs(n, "in_progress", "ubuntu-latest"),
            )]
        };
        let put = |api: &Arc<FakeActions>, n: usize, etag: &str| {
            let (i, name, path, j) = one(n).remove(0);
            api.repos.lock().unwrap().insert(
                "o/r".into(),
                vec![(i, name.to_string(), path.to_string(), j)],
            );
            *api.etag.lock().unwrap() = etag.into();
        };
        let api = fake(vec![("o/r", one(3))]);
        let sources = [source(&api, "o/r", &[])];
        let mut seen = AccountJobs::default();
        assert_eq!(seen.poll(&sources, 1000).gha(), 3);
        // The lists changed (a new ETag) but the run is in the same list and was read a moment
        // ago: its jobs are not asked for again.
        put(&api, 1, "\"b\"");
        let asked = api.log.lock().unwrap().len();
        assert_eq!(seen.poll(&sources, 2000).gha(), 3);
        assert_eq!(
            api.log.lock().unwrap().len(),
            asked + 2,
            "only the two lists"
        );
        // Long enough later they are.
        put(&api, 1, "\"c\"");
        assert_eq!(seen.poll(&sources, 1000 + JOBS_AGAIN_MS).gha(), 1);
    }

    #[test]
    fn a_queued_run_is_looked_at_rarely_a_running_one_less_rarely_and_the_pickup_is_not_missed() {
        // Finding the run, or waiting for its artifact: the base interval.
        assert_eq!(run_poll_interval_s(10, false, false, false, 0, 600_000), 10);
        assert_eq!(run_poll_interval_s(10, true, true, true, 0, 600_000), 10);
        // Queued: a minute. Running: 30 s.
        assert_eq!(run_poll_interval_s(10, true, false, false, 0, 600_000), 60);
        assert_eq!(run_poll_interval_s(10, true, true, false, 0, 600_000), 30);
        // Queued and within two slow polls of the pickup timeout: quick again, so a runner that
        // takes it just before the timeout is seen.
        assert_eq!(
            run_poll_interval_s(10, true, false, false, 480_000, 600_000),
            10
        );
        assert_eq!(
            run_poll_interval_s(10, true, false, false, 479_999, 600_000),
            60
        );
    }

    #[test]
    fn macos_jobs_are_counted_apart() {
        let api = fake(vec![(
            "o/star",
            vec![(
                1,
                "CLI Build",
                ".github/workflows/cli.yml",
                jobs(2, "in_progress", "macos-14"),
            )],
        )]);
        let mut seen = AccountJobs::default();
        let other = seen.poll(&[source(&api, "o/star", &[])], 1);
        assert_eq!((other.gha(), other.macos()), (2, 2));
    }

    #[test]
    fn a_job_on_an_xcode_image_counts_as_macos() {
        let api = fake(vec![(
            "o/star",
            vec![(
                1,
                "CLI Build",
                ".github/workflows/cli.yml",
                jobs(2, "in_progress", "xcode-27"),
            )],
        )]);
        let mut seen = AccountJobs::default();
        let other = seen.poll(&[source(&api, "o/star", &[])], 1);
        assert_eq!((other.gha(), other.macos()), (2, 2));
    }

    /// Change a run's jobs: its own ETag changes, the lists' does not.
    fn set_jobs(api: &Arc<FakeActions>, repo: &str, id: u64, jobs: FakeJobs, etag: &str) {
        let mut repos = api.repos.lock().unwrap();
        let run = repos.get_mut(repo).unwrap().iter_mut().find(|r| r.0 == id);
        run.unwrap().3 = jobs;
        api.job_etags.lock().unwrap().insert(id, etag.into());
    }

    fn asked(api: &Arc<FakeActions>) -> usize {
        api.log.lock().unwrap().len()
    }

    fn one_ci_run(jobs: FakeJobs) -> Arc<FakeActions> {
        fake(vec![(
            "o/r",
            vec![(1, "CI", ".github/workflows/ci.yml", jobs)],
        )])
    }

    #[test]
    fn a_job_that_finishes_in_a_run_of_unchanged_lists_stops_counting() {
        let api = one_ci_run(jobs(3, "in_progress", "ubuntu-latest"));
        let sources = [source(&api, "o/r", &[])];
        let mut seen = AccountJobs::default();
        assert_eq!(seen.poll(&sources, 1000).gha(), 3);
        let mut left = jobs(1, "in_progress", "ubuntu-latest");
        left.extend(jobs(2, "completed", "ubuntu-latest"));
        set_jobs(&api, "o/r", 1, left, "\"j2\"");
        // Not long enough since the read: only the two lists are asked.
        let before = asked(&api);
        assert_eq!(seen.poll(&sources, 999 + JOBS_AGAIN_MS).gha(), 3);
        assert_eq!(asked(&api), before + 2);
        // Then the lists answer 304 and the run's jobs are read all the same.
        let before = asked(&api);
        let other = seen.poll(&sources, 1000 + JOBS_AGAIN_MS);
        assert_eq!((other.gha(), other.label.as_str()), (1, "r CI 1 running"));
        assert_eq!(asked(&api), before + 3);
    }

    #[test]
    fn a_queued_job_that_starts_in_a_run_of_unchanged_lists_counts_as_running() {
        let mut first = jobs(1, "in_progress", "macos-14");
        first.extend(jobs(1, "queued", "macos-14"));
        let api = one_ci_run(first);
        let sources = [source(&api, "o/r", &[])];
        let mut seen = AccountJobs::default();
        let other = seen.poll(&sources, 1000);
        assert_eq!((other.macos_running, other.macos_queued), (1, 1));
        set_jobs(&api, "o/r", 1, jobs(2, "in_progress", "macos-14"), "\"j2\"");
        let other = seen.poll(&sources, 1000 + JOBS_AGAIN_MS);
        assert_eq!((other.gha_running, other.gha_queued), (2, 0));
        assert_eq!((other.macos_running, other.macos_queued), (2, 0));
        assert_eq!(other.label, "r CI 2 running");
    }

    #[test]
    fn an_unchanged_run_is_asked_again_with_its_etag_and_keeps_its_count() {
        let api = one_ci_run(jobs(3, "in_progress", "ubuntu-latest"));
        let sources = [source(&api, "o/r", &[])];
        let mut seen = AccountJobs::default();
        assert_eq!(seen.poll(&sources, 1000).gha(), 3);
        let before = asked(&api);
        assert_eq!(seen.poll(&sources, 1000 + JOBS_AGAIN_MS).gha(), 3);
        assert_eq!(asked(&api), before + 3);
        // The 304 counts as a read: the next one is due a full interval later.
        assert_eq!(seen.poll(&sources, 999 + 2 * JOBS_AGAIN_MS).gha(), 3);
        assert_eq!(asked(&api), before + 5);
    }

    #[test]
    fn a_run_that_cannot_be_read_keeps_its_count_and_the_others_are_still_read() {
        let api = fake(vec![(
            "o/r",
            vec![
                (
                    1,
                    "CI",
                    ".github/workflows/ci.yml",
                    jobs(2, "in_progress", "ubuntu-latest"),
                ),
                (
                    2,
                    "Docs",
                    ".github/workflows/docs.yml",
                    jobs(2, "in_progress", "ubuntu-latest"),
                ),
            ],
        )]);
        let sources = [source(&api, "o/r", &[])];
        api.broken.lock().unwrap().push(1);
        // Never read in full: what was read counts, marked stale.
        let mut seen = AccountJobs::default();
        let other = seen.poll(&sources, 1000);
        assert_eq!((other.gha(), other.stale), (2, true));
        assert!(other.not_counted.is_empty(), "{:?}", other.not_counted);
        api.broken.lock().unwrap().clear();
        let other = seen.poll(&sources, 2000);
        assert_eq!((other.gha(), other.stale), (4, false));
        api.broken.lock().unwrap().push(1);
        set_jobs(
            &api,
            "o/r",
            2,
            jobs(1, "in_progress", "ubuntu-latest"),
            "\"j2\"",
        );
        let other = seen.poll(&sources, 2000 + JOBS_AGAIN_MS);
        assert_eq!(
            (other.gha(), other.stale, other.read_at_ms),
            (3, true, 2000)
        );
    }

    #[test]
    fn a_304_changes_nothing_and_asks_for_nothing_more() {
        let api = fake(vec![(
            "o/r",
            vec![(
                1,
                "CI",
                ".github/workflows/ci.yml",
                jobs(3, "in_progress", "ubuntu-latest"),
            )],
        )]);
        let sources = [source(&api, "o/r", &[])];
        let mut seen = AccountJobs::default();
        assert_eq!(seen.poll(&sources, 1).gha(), 3);
        api.repos.lock().unwrap().get_mut("o/r").unwrap().clear();
        let asked = api.log.lock().unwrap().len();
        // Nothing changed on GitHub's side: the count stays, and only the two conditional
        // list requests are made, with no job lookups.
        assert_eq!(seen.poll(&sources, 2).gha(), 3);
        assert_eq!(api.log.lock().unwrap().len(), asked + 2);
    }

    #[test]
    fn a_quiet_repository_is_asked_less_often_but_not_one_mason_runs_in() {
        let api = fake(vec![("o/quiet", vec![]), ("o/own", vec![])]);
        let sources = [
            source(&api, "o/quiet", &[]),
            source(&api, "o/own", &["mason-run.yml"]),
        ];
        let mut seen = AccountJobs::default();
        let asked = |repo: &str| {
            let log = api.log.lock().unwrap();
            log.iter().filter(|u| u.contains(repo)).count()
        };
        let min = 60_000;
        for m in 0..=30 {
            seen.poll(&sources, m * min);
        }
        // Two lists a look. Every minute up to 9, then at 14, 19, 24 and 29.
        assert_eq!((asked("o/quiet"), asked("o/own")), (2 * 14, 2 * 31));
        // A run shows up: found at the next look, and asked about every minute again.
        api.repos.lock().unwrap().insert(
            "o/quiet".into(),
            vec![(
                1,
                "CI".into(),
                ".github/workflows/ci.yml".into(),
                jobs(2, "in_progress", "ubuntu-latest"),
            )],
        );
        *api.etag.lock().unwrap() = "\"b\"".into();
        assert_eq!(seen.poll(&sources, 33 * min).gha(), 0);
        assert_eq!(seen.poll(&sources, 34 * min).gha(), 2);
        let before = asked("o/quiet");
        seen.poll(&sources, 35 * min);
        assert_eq!(asked("o/quiet"), before + 2);
    }

    #[test]
    fn a_repository_the_token_cannot_read_is_named_and_not_counted() {
        let api = fake(vec![(
            "o/r",
            vec![(
                1,
                "CI",
                ".github/workflows/ci.yml",
                jobs(2, "in_progress", "ubuntu-latest"),
            )],
        )]);
        let sources = [source(&api, "o/r", &[]), source(&api, "o/private", &[])];
        let mut seen = AccountJobs::default();
        let other = seen.poll(&sources, 1);
        assert_eq!(other.gha(), 2);
        assert_eq!(other.not_counted.len(), 1);
        assert!(
            other.not_counted[0].starts_with("o/private"),
            "{:?}",
            other.not_counted
        );
    }

    #[test]
    fn a_failed_look_keeps_the_last_count_and_says_it_is_stale() {
        let api = fake(vec![(
            "o/r",
            vec![(
                1,
                "CI",
                ".github/workflows/ci.yml",
                jobs(2, "in_progress", "ubuntu-latest"),
            )],
        )]);
        let sources = [source(&api, "o/r", &[])];
        let mut seen = AccountJobs::default();
        assert!(!seen.poll(&sources, 100).stale);
        api.repos.lock().unwrap().clear();
        let other = seen.poll(&sources, 200);
        assert_eq!((other.gha(), other.stale, other.read_at_ms), (2, true, 100));
    }

    #[test]
    fn a_suite_holds_one_gha_unit_per_job_and_a_macos_runner_adds_gha_macos() {
        use std::collections::BTreeMap;
        let mut s = mason_testing::Suite::new("w", "cargo test", mason_testing::ParserKind::Tap);
        s.shards = 3;
        s.shard_command = Some("cargo test --shard {shard}".into());
        // The whole command is split; a narrowed run or another command is one job.
        assert_eq!(jobs_of(Some(&s), "cargo test"), 3);
        assert_eq!(jobs_of(Some(&s), "cargo test one"), 1);
        assert_eq!(jobs_of(None, "cargo test"), 1);
        s.narrowed = true;
        assert_eq!(jobs_of(Some(&s), "cargo test"), 1);
        assert_eq!(
            units_for("ubuntu-latest", jobs_of(Some(&s), "cargo test")),
            BTreeMap::from([("gha".to_string(), 1)])
        );
        // A suite on macOS in a project whose runner is ubuntu: 1 gha and 1 gha-macos.
        assert_eq!(
            units_for("macos-latest", 1),
            BTreeMap::from([("gha".to_string(), 1), ("gha-macos".to_string(), 1)])
        );
        // A slot the project declares (`gradle`) guards work on this Mac too: a run placed on a
        // node or GitHub holds none of it while it waits there (#2556).
        let needs = mason_scheduler::Needs::of(&[("gradle", 1), ("device:x", 1)]);
        assert_eq!(
            with_units(&needs, units_for("ubuntu-latest", 1)).amounts,
            BTreeMap::from([("device:x".to_string(), 1), ("gha".to_string(), 1)])
        );
        let node = BTreeMap::from([(crate::nodes::resource("n1"), 1)]);
        assert_eq!(
            with_units(&mason_scheduler::Needs::of(&[("gradle", 1)]), node.clone()).amounts,
            node
        );
        // The machine's slots are replaced, other needs stay.
        let needs =
            mason_scheduler::Needs::of(&[("compile", 1), ("test-suite", 1), ("device:x", 1)]);
        let out = with_units(&needs, units_for("macos-latest", 1));
        assert_eq!(
            out.amounts,
            BTreeMap::from([
                ("device:x".to_string(), 1),
                ("gha".to_string(), 1),
                ("gha-macos".to_string(), 1)
            ])
        );
    }
    /// `run_retrying` against `mode`, with the pushes in `refuse_first` refused once.
    fn retrying(mode: Mode, refuse_first: bool, fallback: bool) -> Retried {
        let r = repo();
        token();
        if refuse_first {
            let hook = r.bare.join("hooks/pre-receive");
            let marker = r.bare.join("refused-once");
            std::fs::create_dir_all(r.bare.join("hooks")).unwrap();
            // GitHub refuses the first four pushes: the push's own tries (#772) are all used up
            // by the first run, and the fifth push is the retry's.
            std::fs::write(
                &hook,
                format!(
                    "#!/bin/sh\nn=$(cat '{m}' 2>/dev/null || echo 0)\nn=$((n + 1))\necho $n > '{m}'\nif [ $n -le 4 ]; then echo refused >&2; exit 1; fi\nexit 0\n",
                    m = marker.display()
                ),
            )
            .unwrap();
            // Executable bits are Unix-only; the Windows CI job builds these tests but does not run them.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        let zip = artifact(r._t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, mode);
        let s = site(&r, gh.clone(), clock(), fallback);
        let said = Mutex::new(vec![]);
        let dir = r._t.path().join("runs");
        let out = run_retrying(
            &s,
            &spec("rt1"),
            &dir,
            &|| None,
            &|t| said.lock().unwrap().push(t.to_string()),
            &Grant::test(),
        );
        let said = said.into_inner().unwrap();
        (out, gh, said)
    }

    #[test]
    fn a_run_nobody_picks_up_is_run_again_and_the_agent_sees_one_result() {
        let (out, gh, said) = retrying(Mode::MissFirst, false, false);
        let (Some(Outcome::Done(f)), notes) = out.unwrap() else {
            panic!("no result");
        };
        assert_eq!(f.code, 0);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("no runner picked up"), "{notes:?}");
        assert_eq!(said, notes, "the retry is shown in the check's progress");
        assert_eq!(gh.runs_seen.lock().unwrap().len(), 2);
    }

    #[test]
    fn a_refused_push_is_run_again_after_a_backoff() {
        let (out, _, said) = retrying(Mode::Normal, true, false);
        let (Some(Outcome::Done(f)), notes) = out.unwrap() else {
            panic!("no result");
        };
        assert_eq!(f.code, 0);
        assert!(notes[0].contains("could not push"), "{notes:?}");
        assert_eq!(said.len(), 1);
    }

    #[test]
    fn a_run_cancelled_at_the_limit_naming_no_test_is_run_again() {
        let (out, gh, _) = retrying(Mode::HangFirst, false, false);
        let (Some(Outcome::Done(f)), notes) = out.unwrap() else {
            panic!("no result");
        };
        assert!(!f.timed_out && f.code == 0, "the second run is the answer");
        assert!(notes[0].contains("runner limit"), "{notes:?}");
        assert_eq!(
            gh.cancels.lock().unwrap().len(),
            1,
            "the first run was cancelled"
        );
    }

    /// #822: two misses are not the end; the third in a row is, as an outage and not a red.
    #[test]
    fn two_misses_go_on_and_three_are_no_result_not_a_failure() {
        let (out, gh, said) = retrying(Mode::NeverPicked, false, false);
        let e = out.unwrap_err();
        let why = environmental(&e).expect("an environmental error, not a red result");
        assert_eq!(why.matches("; then ").count(), 2, "{why}");
        assert!(gave_up_in_place(why), "{why}");
        assert_eq!(said.len(), 2, "both waits were shown");
        assert_eq!(gh.dispatches.lock().unwrap().len(), 3);
        assert_eq!(gh.cancels.lock().unwrap().len(), 3);
    }

    /// #822: a run GitHub never took in at all keeps the longer wait for an outage (#772).
    #[test]
    fn a_push_refused_every_time_is_not_one_that_waited_in_place() {
        token();
        let r = repo();
        reject_first(&r.bare, 1000);
        let zip = artifact(r._t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh.clone(), clock(), false);
        let dir = r._t.path().join("runs");
        let e =
            run_retrying(&s, &spec("pr1"), &dir, &|| None, &|_| {}, &Grant::test()).unwrap_err();
        let why = environmental(&e).unwrap_or_else(|| panic!("not environmental: {e}"));
        assert!(why.contains("could not push"), "{why}");
        assert!(!gave_up_in_place(why), "{why}");
        assert!(gh.dispatches.lock().unwrap().is_empty());
    }

    /// #822: a run nobody picks up is cancelled, its unit goes to whoever is first in line, and
    /// it is granted again at its own rank and wait start: ahead of a younger waiter of its
    /// kind. The second run's result is the answer.
    fn nobody_picks_up_the_first_run(mine: mason_scheduler::Rank, id: &str) {
        use crate::sched::tests::runner_broker;
        use mason_core::TaskId;
        use mason_scheduler::{Needs, Rank};
        use std::sync::mpsc::{channel, Receiver};
        token();
        let r = repo();
        let zip = artifact(r._t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::MissFirst);
        let s = site(&r, gh.clone(), clock(), false);
        let bdir = tempfile::tempdir().unwrap();
        let b = runner_broker(bdir.path(), 1, 1, 0);
        let one = || Needs::of(&[("gha", 1)]);
        let lease = b
            .acquire(TaskId(5), "#5 mine", mine, one(), &|| true, &mut |_| {})
            .unwrap();
        let grant = Grant::of(lease);
        let queued = |b: &crate::sched::Broker, n: usize| {
            let began = std::time::Instant::now();
            while b.gha_waiting() != n {
                assert!(began.elapsed().as_secs() < 600, "timeout: {n}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let younger: Mutex<Option<Receiver<_>>> = Mutex::new(None);
        // Told of the miss before the unit goes back: queue an urgent request, which gets the
        // unit when it is free, and a younger one of the run's kind. The urgent one ends once
        // the run has queued again behind it.
        let said = |_: &str| {
            let (utx, urx) = channel();
            let b1 = b.clone();
            std::thread::spawn(move || {
                let urgent = Rank::new(true, 3, 0, 0, 1, false);
                let l = b1.acquire(TaskId(1), "#1 urgent", urgent, one(), &|| true, &mut |_| {});
                let _ = utx.send(l);
            });
            queued(&b, 1);
            let (ytx, yrx) = channel();
            let b9 = b.clone();
            std::thread::spawn(move || {
                let rank = Rank::new(false, 3, 0, 99, 99, false);
                let l = b9.acquire(
                    TaskId(99),
                    "#99 younger",
                    rank,
                    one(),
                    &|| true,
                    &mut |_| {},
                );
                let _ = ytx.send(l);
            });
            queued(&b, 2);
            *younger.lock().unwrap() = Some(yrx);
            let b2 = b.clone();
            std::thread::spawn(move || {
                // Granted only when the run's unit is free.
                let urgent = urx.recv().unwrap();
                let began = std::time::Instant::now();
                while b2.gha_waiting() != 2 && began.elapsed().as_secs() < 60 {
                    std::thread::sleep(Duration::from_millis(5));
                }
                drop(urgent);
            });
        };
        // What was so when the second run was out.
        let second: Mutex<Option<(u32, usize, bool)>> = Mutex::new(None);
        let stop = || {
            if gh.dispatches.lock().unwrap().len() == 2 {
                let mut seen = second.lock().unwrap();
                if seen.is_none() {
                    let held = grant.units().get("gha").copied().unwrap_or(0);
                    let waiting = b.gha_waiting();
                    let not_yet = younger
                        .lock()
                        .unwrap()
                        .as_ref()
                        .is_some_and(|y| y.try_recv().is_err());
                    *seen = Some((held, waiting, not_yet));
                }
            }
            None
        };
        let dir = r._t.path().join("runs");
        let start = s.clock.now_ms();
        let (out, notes) = run_retrying(&s, &spec(id), &dir, &stop, &said, &grant).unwrap();
        let Some(Outcome::Done(f)) = out else {
            panic!("no result");
        };
        assert_eq!(f.code, 0);
        assert!(s.clock.now_ms() - start >= 1_200_000, "the pickup timeout");
        assert_eq!(gh.cancels.lock().unwrap().len(), 1);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("waiting again at its place"), "{notes:?}");
        assert!(!notes[0].contains("run it again"), "{notes:?}");
        // The run had its unit and the younger one still waited for it.
        assert_eq!(*second.lock().unwrap(), Some((1, 1, true)));
        // The run over, its grant goes and the unit with it, on to the younger one.
        drop(grant);
        let y = younger.lock().unwrap().take().unwrap();
        assert!(y.recv_timeout(Duration::from_secs(60)).unwrap().is_ok());
    }

    #[test]
    fn a_run_nobody_picks_up_gives_its_units_back_and_is_granted_ahead_of_a_younger_waiter() {
        let rank = mason_scheduler::Rank::new(false, 3, 0, 5, 5, false);
        nobody_picks_up_the_first_run(rank, "q1");
    }

    #[test]
    fn a_landing_floor_build_nobody_picks_up_runs_again_at_landing_rank() {
        // Further from landed than the waiter, and later in line: only the landing rank puts
        // it first.
        let rank = mason_scheduler::Rank::new(false, 9, 0, 500, 500, false).landing();
        nobody_picks_up_the_first_run(rank, "b1-floor-u");
    }

    /// #822: from the second failure in a row the next grant also waits out the backoff, and
    /// holds nothing while it does: another waiter has the unit meanwhile.
    #[test]
    fn a_retry_backing_off_holds_no_unit_and_another_waiter_is_granted() {
        use crate::sched::tests::{is_held, queue_gha, runner_broker};
        let bdir = tempfile::tempdir().unwrap();
        let b = runner_broker(bdir.path(), 1, 1, 0);
        let lease = b
            .acquire(
                mason_core::TaskId(1),
                "#1 test step",
                mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                mason_scheduler::Needs::of(&[("gha", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        // The test step keeps its lease; the retry works through a borrowed grant.
        let grant = Grant::borrowed(Some(lease.giver()), lease.units());
        let waiter = queue_gha(&b, 9);
        assert!(!is_held(&b, waiter));
        let clk = clock();
        let start = clk.now_ms();
        let granted_in_the_backoff = std::sync::atomic::AtomicBool::new(false);
        let stop = || {
            if !granted_in_the_backoff.load(Ordering::SeqCst) {
                assert!(is_held(&b, waiter), "the unit is free during the backoff");
                assert!(lease.giver().held().is_empty());
                assert_eq!(b.gha_waiting(), 0, "and nothing is asked for yet");
                granted_in_the_backoff.store(true, Ordering::SeqCst);
                b.release_for_test(waiter, mason_core::TaskId(9));
            }
            None
        };
        let base = Duration::from_secs(30);
        assert!(wait_again(&*clk, base, &grant, units_of(1), 2, &stop));
        assert!(granted_in_the_backoff.load(Ordering::SeqCst));
        assert!(clk.now_ms() - start >= 30_000);
        assert_eq!(grant.units(), units_of(1));
        assert_eq!(grant.giver().unwrap().held(), units_of(1));
        // The first failure does not back off; the third waits twice as long as the second.
        for (fails, waits) in [(1, 0), (3, 60_000)] {
            let start = clk.now_ms();
            assert!(wait_again(&*clk, base, &grant, units_of(1), fails, &|| {
                None
            }));
            assert_eq!(clk.now_ms() - start, waits, "{fails}");
        }
        // Told to stop during a backoff: it ends there, holding nothing.
        let skip = || Some(StopWhy::Skipped);
        assert!(!wait_again(&*clk, base, &grant, units_of(1), 2, &skip));
        assert!(grant.giver().unwrap().held().is_empty());
    }

    #[test]
    fn two_misses_under_a_local_fallback_go_to_this_machine() {
        let (out, _, said) = retrying(Mode::NeverPicked, false, true);
        let (o, notes) = out.unwrap();
        assert!(o.is_none(), "the caller runs it here");
        assert_eq!(notes.len(), 1);
        assert_eq!(said.len(), 2, "the retry and the move to this Mac");
    }

    #[test]
    fn a_red_run_is_a_result_and_is_not_retried() {
        let r = repo();
        token();
        let zip = artifact(r._t.path(), "test a ... FAILED\n", 101, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        let s = site(&r, gh.clone(), clock(), false);
        let dir = r._t.path().join("runs");
        let (Some(Outcome::Done(f)), notes) =
            run_retrying(&s, &spec("rt2"), &dir, &|| None, &|_| {}, &Grant::test()).unwrap()
        else {
            panic!("no result");
        };
        assert_eq!(f.code, 101);
        assert!(notes.is_empty());
        assert_eq!(gh.runs_seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_skip_while_a_run_waits_cancels_it_on_github() {
        let r = repo();
        token();
        let zip = artifact(r._t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let clk = clock();
        let start = clk.now_ms();
        let s = site(&r, gh.clone(), clk.clone(), false);
        let dir = r._t.path().join("runs");
        let (o, _) = run_retrying(
            &s,
            &spec("rt3"),
            &dir,
            &|| (clk.now_ms() - start >= 60_000).then_some(StopWhy::Skipped),
            &|_| {},
            &Grant::test(),
        )
        .unwrap();
        assert!(matches!(o, Some(Outcome::Stopped(StopWhy::Skipped))));
        assert_eq!(gh.cancels.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_narrowed_run_of_three_targets_goes_out_as_two_jobs_with_the_narrowed_command() {
        let r = repo();
        token();
        let t = r._t.path();
        let mut zips = std::collections::BTreeMap::new();
        for k in 1..=2u32 {
            let d = t.join(format!("shard{k}"));
            std::fs::create_dir_all(&d).unwrap();
            zips.insert(k, artifact(&d, "test a ... ok\n", 0, None));
        }
        let gh = Arc::new(ShardGh {
            bare: r.bare.clone(),
            zips,
            lost: vec![],
            shas: Mutex::new(vec![]),
            hang_wave: None,
            cancels: Mutex::new(0),
            cut_zips: Default::default(),
            at_limit: false,
            fails: Default::default(),
            downloads: Default::default(),
        });
        let mut s = site(
            &r,
            FakeGh::new(&r, &artifact(t, GREEN, 0, None), Mode::Normal),
            clock(),
            false,
        );
        s.gh = GitHub::new(
            gh.clone(),
            "https://api.github.com",
            "o/r",
            TokenRef::Env("MASON_TEST_REMOTE_TOKEN".into()),
        );
        let narrowed = "mason_narrow_rc=0; ( python3 -I scripts/test-shard.py -- cargo test -p a --lib ) || mason_narrow_rc=1; ( python3 -I scripts/test-shard.py -- cargo test -p b --test it ) || mason_narrow_rc=1; ( python3 -I scripts/test-shard.py -- cargo test -p c --lib ) || mason_narrow_rc=1; [ $mason_narrow_rc -eq 0 ]";
        let mut sp = sharded_spec("nr1", &[&["a", "b"], &["c"]]);
        sp.shard_command = Some(narrowed.into());
        sp.partial_lists = true;
        let dir = t.join("runs");
        let Ok(Outcome::Done(f)) = execute_sharded(&s, &sp, &dir, &|| None, &Grant::test()) else {
            panic!("the sharded run did not finish");
        };
        assert_eq!(f.parts.len(), 2);
        // A shard whose share of the whole suite's lists holds none of this narrowed run's tests
        // is no defect: no shard counts as having listed any.
        assert!(f.parts.iter().all(|p| p.listed == 0));
        let shas = gh.shas.lock().unwrap().clone();
        assert_eq!(shas.len(), 1, "one run, two jobs");
        let json: serde_json::Value = serde_json::from_str(&git_ok(
            &r.wt,
            &["show", &format!("{}:.mason/run.json", shas[0])],
        ))
        .unwrap();
        assert_eq!(json["matrix"], serde_json::json!([1, 2]));
        let cmd = json["shard_command"].as_str().unwrap();
        for g in ["-p a --lib", "-p b --test it", "-p c --lib"] {
            assert!(cmd.contains(g), "{cmd}");
        }
    }

    // ---- a run this machine cannot take back waits on GitHub (the fallback dead end) ----

    use crate::sched::LoadReading;

    /// A machine reading: `held` is the hold in force, `limit` the `test-suite` limit.
    fn reading(held: Option<&str>, limit: u32) -> LoadReading {
        LoadReading {
            limits: [
                ("compile".to_string(), 3),
                ("test-suite".to_string(), limit),
            ]
            .into(),
            held: held.map(str::to_string),
            ..Default::default()
        }
    }

    /// A site that falls back to a machine in this state, with the way to split a run again.
    fn site_for_machine(r: &Repo, gh: Arc<FakeGh>, machine: LoadReading) -> Site {
        let mut s = site(r, gh, clock(), true);
        let uses = std::collections::BTreeMap::from([("test-suite".to_string(), 1)]);
        s.local_barred = Some(Arc::new(move || {
            crate::place::cannot_run_here(&machine, &uses)
        }));
        s.resplit = Some(Arc::new(|mut rs: RunSpec, n| {
            rs.shards = n;
            rs.shard_command = Some("shard-cmd".into());
            rs.shard_lists = vec![vec![]; n as usize];
            rs
        }));
        s
    }

    /// A broker whose 8 runner units are 7 held by another task, and a flexible lease of the
    /// run's that was given the one left: a run split for 1 of the 8 it wanted.
    struct ShortGrant {
        _dir: tempfile::TempDir,
        b: Arc<crate::sched::Broker>,
        other: Option<crate::sched::Lease>,
        grant: Grant,
        spec: RunSpec,
    }

    fn short_grant() -> ShortGrant {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 8, 1, 0);
        let rank = mason_scheduler::Rank::new(false, 3, 0, 1, 1, false);
        let other = b
            .acquire(
                mason_core::TaskId(9),
                "#9 other",
                rank,
                mason_scheduler::Needs::of(&[("gha", 7)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let lease = b
            .acquire(
                mason_core::TaskId(1),
                "#1 test step",
                rank,
                mason_scheduler::Needs::of(&[("gha", 8)]).flexible(),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        assert_eq!(lease.granted_runners(), Some(1));
        let mut sp = spec("w1");
        sp.shards_wanted = 8;
        ShortGrant {
            _dir: dir,
            b,
            other: Some(other),
            grant: Grant::of(lease),
            spec: sp,
        }
    }

    /// Runs `run` on a thread while the units it needs are not free; once it has queued for
    /// them, checks it holds nothing, then frees them and returns what `run` made.
    fn run_while_short<T: Send>(sg: &mut ShortGrant, run: impl FnOnce(&Grant) -> T + Send) -> T {
        let grant = sg.grant.clone();
        let b = sg.b.clone();
        let other = sg.other.take();
        std::thread::scope(|sc| {
            let h = sc.spawn(|| run(&grant));
            // It queues for the units the other task holds (a wait for a condition, not time).
            let mut looks = 0u64;
            while b.gha_waiting() == 0 {
                looks += 1;
                assert!(looks < 50_000_000, "it never asked again");
                std::thread::yield_now();
            }
            assert!(grant.units().is_empty(), "it holds nothing while it waits");
            assert_eq!(b.used("gha"), 7, "only the other task's units are held");
            drop(other);
            h.join().unwrap()
        })
    }

    /// Stops a run once it has looked at its jobs, so it ends after it was pushed.
    fn stop_once_pushed(gh: &Arc<FakeGh>) -> impl Fn() -> Option<StopWhy> + Send + Sync {
        let g = gh.clone();
        move || {
            g.requests()
                .iter()
                .any(|q| q.contains("/jobs"))
                .then_some(StopWhy::Skipped)
        }
    }

    #[test]
    fn a_refused_short_grant_waits_on_github_when_this_machine_cannot_run_it() {
        token();
        // A limit of 0 and a hold each mean it cannot.
        for (machine, why) in [
            (reading(None, 0), "test-suite limit 0"),
            (
                reading(Some("held for heat (die 94 C)"), 2),
                "held for heat",
            ),
        ] {
            let r = repo();
            let zip = artifact(r._t.path(), GREEN, 0, None);
            let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
            let s = site_for_machine(&r, gh.clone(), machine);
            let said: Mutex<Vec<String>> = Mutex::new(vec![]);
            let mut sg = short_grant();
            let (sp, dir) = (sg.spec.clone(), r._t.path().join("runs"));
            let stop = stop_once_pushed(&gh);
            let out = run_while_short(&mut sg, |grant| {
                run_retrying(
                    &s,
                    &sp,
                    &dir,
                    &stop,
                    &|t| said.lock().unwrap().push(t.into()),
                    grant,
                )
            });
            let (o, notes) = out.unwrap();
            assert!(
                matches!(o, Some(Outcome::Stopped(StopWhy::Skipped))),
                "it ran on GitHub, not here: {o:?}"
            );
            let said = said.into_inner().unwrap();
            assert!(
                said[0].contains("granted 1 of 8 runner units")
                    && said[0].contains("this Mac can't run it (")
                    && said[0].contains(why)
                    && said[0].contains("so it waits on GitHub for at least 4")
                    && said[0].contains(GRANT_WAIT_MARK),
                "{said:?}"
            );
            assert_eq!(notes[0], said[0]);
            // Pushed once, split the fewest ways that can finish: half of 8.
            assert_eq!(dispatched_inputs(&gh)["inputs"]["matrix"], "[1,2,3,4]");
            assert_eq!(sg.grant.units(), units_of(4));
        }
    }

    #[test]
    fn a_short_grant_with_no_fallback_waits_for_runners_instead_of_erroring() {
        token();
        let r = repo();
        let zip = artifact(r._t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let mut s = site(&r, gh.clone(), clock(), false);
        s.resplit = Some(Arc::new(|mut rs: RunSpec, n| {
            rs.shards = n;
            rs.shard_command = Some("shard-cmd".into());
            rs.shard_lists = vec![vec![]; n as usize];
            rs
        }));
        let said: Mutex<Vec<String>> = Mutex::new(vec![]);
        let mut sg = short_grant();
        let (sp, dir) = (sg.spec.clone(), r._t.path().join("runs"));
        let stop = stop_once_pushed(&gh);
        let out = run_while_short(&mut sg, |grant| {
            run_retrying(
                &s,
                &sp,
                &dir,
                &stop,
                &|t| said.lock().unwrap().push(t.into()),
                grant,
            )
        });
        // Not an environmental error: it waited, was pushed, and was then stopped.
        let (o, notes) = out.unwrap();
        assert!(
            matches!(o, Some(Outcome::Stopped(StopWhy::Skipped))),
            "{o:?}"
        );
        let said = said.into_inner().unwrap();
        assert!(
            said[0].contains("granted 1 of 8 runner units")
                && said[0].contains("waits on GitHub for at least 4"),
            "{said:?}"
        );
        assert_eq!(notes[0], said[0]);
        assert_eq!(dispatched_inputs(&gh)["inputs"]["matrix"], "[1,2,3,4]");
    }

    #[test]
    fn a_suite_run_refused_for_a_short_grant_also_waits_when_this_machine_cannot_run_it() {
        token();
        let r = repo();
        let zip = artifact(r._t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::NeverPicked);
        let s = site_for_machine(&r, gh.clone(), reading(None, 0));
        let mut sg = short_grant();
        let (sp, dir) = (sg.spec.clone(), r._t.path().join("runs"));
        let stop = stop_once_pushed(&gh);
        let out = run_while_short(&mut sg, |grant| {
            run_or_fallback(&s, &sp, &dir, &stop, grant)
        });
        assert!(matches!(out, Ok(Some(Outcome::Stopped(StopWhy::Skipped)))));
        assert_eq!(dispatched_inputs(&gh)["inputs"]["matrix"], "[1,2,3,4]");
    }

    #[test]
    fn a_refused_short_grant_still_falls_back_when_this_machine_can_run_it() {
        token();
        let r = repo();
        let zip = artifact(r._t.path(), GREEN, 0, None);
        let gh = FakeGh::new(&r, &zip, Mode::Normal);
        // A limit above 0 and nothing held: it can, so it goes there as before, at once.
        let s = site_for_machine(&r, gh.clone(), reading(None, 2));
        let dir = r._t.path().join("runs");
        let mut sg = short_grant();
        let (o, notes) = run_retrying(&s, &sg.spec, &dir, &|| None, &|_| {}, &sg.grant).unwrap();
        assert!(o.is_none(), "the caller runs it here");
        assert!(notes[0].contains("running it on this Mac"), "{notes:?}");
        assert!(!notes[0].contains("waits on GitHub"));
        assert!(gh.dispatches.lock().unwrap().is_empty());
        assert!(sg.grant.units().is_empty(), "its unit went back");
        let mut sg2 = short_grant();
        let out = run_or_fallback(&s, &sg2.spec, &dir, &|| None, &sg2.grant);
        assert!(matches!(out, Ok(None)));
        assert!(gh.dispatches.lock().unwrap().is_empty());
        sg.other.take();
        sg2.other.take();
    }

    #[test]
    fn a_run_that_hit_the_limit_on_a_short_grant_waits_for_all_its_runners_when_this_machine_cannot_run_it(
    ) {
        token();
        let r = repo();
        let zip = cut_artifact(r._t.path(), "test a ... ok\n");
        let gh = FakeGh::new(&r, &zip, Mode::StepTimeout);
        let s = site_for_machine(&r, gh.clone(), reading(None, 0));
        // 1 runner of 2 wanted (the fewest is 1): the run ends at the step limit.
        let dir = r._t.path().join("runs");
        let mut sp = spec("w2");
        sp.shards_wanted = 2;
        let said: Mutex<Vec<String>> = Mutex::new(vec![]);
        let out = run_retrying(
            &s,
            &sp,
            &dir,
            &|| None,
            &|t| said.lock().unwrap().push(t.to_string()),
            &Grant::test(),
        );
        // It is not sent here: it waits for the 2 runners the suite asked for and goes out
        // again at that size (the fake artifact has no shard results, so that run misses too,
        // and the miss is not sent here either).
        let e = out.unwrap_err();
        assert!(
            environmental(&e).unwrap().contains("this Mac can't run it"),
            "{e}"
        );
        let said = said.into_inner().unwrap();
        assert!(
            said.iter()
                .any(|t| t.contains("waits on GitHub for at least 2")),
            "{said:?}"
        );
        let d = gh.dispatches.lock().unwrap();
        assert!(d[1].contains("[1,2]"), "{d:?}");
        assert_eq!(d.len(), 2);
    }

    /// #3016: a map run outlives a daemon stop, a restarted daemon collects it, and a cancel
    /// says who made it. (Here, not in `tests/it`: the fake GitHub is private to these tests.)
    mod covmap_restart {
        use super::*;
        use mason_adapters::github::{ActionJob, ActionStep};

        const ID: &str = "covmap-0123456789ab";

        fn job(name: &str, steps: Vec<(&str, Option<&str>)>) -> ActionJob {
            ActionJob {
                name: name.into(),
                status: "completed".into(),
                steps: steps
                    .into_iter()
                    .map(|(n, c)| ActionStep {
                        name: n.into(),
                        status: "completed".into(),
                        started_at: Some("2026-12-16T15:30:00Z".into()),
                        conclusion: c.map(String::from),
                    })
                    .collect(),
                ..Default::default()
            }
        }

        #[test]
        fn a_map_run_is_not_cancelled_when_the_daemon_stops() {
            token();
            let r = repo();
            let t = tempfile::tempdir().unwrap();
            let zip = artifact(t.path(), GREEN, 0, None);
            let gh = FakeGh::new(&r, &zip, Mode::Hung);
            let s = site(&r, gh.clone(), clock(), false);
            let logs = tempfile::tempdir().unwrap();
            let out = execute(
                &s,
                &spec(ID),
                logs.path(),
                &stop_after_dispatch(&gh),
                &Grant::test(),
            )
            .unwrap();
            assert!(matches!(out, Outcome::Stopped(StopWhy::Detached)));
            assert!(gh.cancels.lock().unwrap().is_empty(), "no cancel was sent");
            assert!(!refs(&r.bare).is_empty(), "the ref stays for the run");
            let st = State::load(&record_path(logs.path(), ID)).unwrap();
            assert!(!st.collected && !st.cancel_pending && st.cancelled_by.is_empty());
            assert_eq!(live_run_ids(logs.path(), "covmap-"), vec![ID.to_string()]);
        }

        fn stop_after_dispatch(gh: &Arc<FakeGh>) -> impl Fn() -> Option<StopWhy> + '_ {
            move || {
                (!gh.dispatches.lock().unwrap().is_empty() && *gh.looks.lock().unwrap() >= 1)
                    .then_some(StopWhy::Detached)
            }
        }

        #[test]
        fn a_cancel_by_record_says_who_cancelled() {
            token();
            let r = repo();
            let t = tempfile::tempdir().unwrap();
            let zip = artifact(t.path(), GREEN, 0, None);
            let gh = FakeGh::new(&r, &zip, Mode::Normal);
            let s = site(&r, gh.clone(), clock(), false);
            let logs = tempfile::tempdir().unwrap();
            execute(
                &s,
                &spec(ID),
                logs.path(),
                &stop_after_dispatch(&gh),
                &Grant::test(),
            )
            .unwrap();
            let rec = record_path(logs.path(), ID);
            assert!(mark_cancelled(&rec, "yield to #7").is_some());
            assert_eq!(State::load(&rec).unwrap().cancelled_by, "yield to #7");
            // The cancel itself ends the record, with the same name on it.
            cancel_hold_by(&s, &logs.path().join("holds"), &rec, "yield to #8");
            assert!(State::load(&rec).is_none());
        }

        #[test]
        fn a_running_map_run_is_adopted_and_collected_after_a_start() {
            token();
            let r = repo();
            let t = tempfile::tempdir().unwrap();
            let zip = artifact(t.path(), GREEN, 0, None);
            let gh = FakeGh::new(&r, &zip, Mode::Normal);
            let s = site(&r, gh.clone(), clock(), false);
            let logs = tempfile::tempdir().unwrap();
            let out = execute(
                &s,
                &spec(ID),
                logs.path(),
                &stop_after_dispatch(&gh),
                &Grant::test(),
            )
            .unwrap();
            assert!(matches!(out, Outcome::Stopped(StopWhy::Detached)));
            let pushes = gh.dispatches.lock().unwrap().len();
            assert_eq!(live_run_ids(logs.path(), "covmap-"), vec![ID.to_string()]);
            // The next start runs the same id: it finds the record and collects the run.
            let out = execute(&s, &spec(ID), logs.path(), &|| None, &Grant::test()).unwrap();
            let Outcome::Done(f) = out else {
                panic!("not collected")
            };
            assert_eq!(f.output, GREEN);
            assert_eq!(gh.dispatches.lock().unwrap().len(), pushes, "no second run");
            assert!(gh.cancels.lock().unwrap().is_empty());
            assert!(live_run_ids(logs.path(), "covmap-").is_empty());
        }

        #[test]
        fn a_run_cancelled_inside_its_run_step_is_not_reported_as_a_setup_failure() {
            let cancelled = vec![job(
                "run (1)",
                vec![
                    ("inputs match run.json", Some("success")),
                    ("run", Some("cancelled")),
                ],
            )];
            let m = no_artifact_message(&cancelled, "shutdown", "u", "cancelled");
            assert!(
                m.contains("cancelled during the `run` step, by shutdown"),
                "{m}"
            );
            assert!(!m.contains("failed in setup"), "{m}");
            let m = no_artifact_message(&cancelled, "", "u", "cancelled");
            assert!(m.contains("not by MASON"), "{m}");
            let setup = vec![job(
                "run",
                vec![
                    ("inputs match run.json", Some("failure")),
                    ("run", Some("skipped")),
                ],
            )];
            let m = no_artifact_message(&setup, "", "u", "failure");
            assert!(m.contains("failed in setup"), "{m}");
            let failed = vec![job("run", vec![("run", Some("failure"))])];
            let m = no_artifact_message(&failed, "", "u", "failure");
            assert!(m.contains("`run` step failed"), "{m}");
            // #3847: a job cancelled while it waited has no step at all.
            let queued = vec![job("run", vec![]), job("build", vec![])];
            let m = no_artifact_message(&queued, "", "u", "cancelled");
            assert!(m.contains("never got a runner"), "{m}");
            assert!(!m.contains("failed in setup"), "{m}");
            // All of such a run was queue; one that got a runner was queued until its first step.
            let made = parse_iso("2026-12-16T15:00:00Z");
            assert_eq!(runner_queue_ms(&queued, made, 9_000_000), 9_000_000);
            assert_eq!(runner_queue_ms(&failed, made, 9_000_000), 1_800_000);
            assert_eq!(runner_queue_ms(&[], made, 9_000_000), 0);
        }

        #[test]
        fn every_cancel_records_who_cancelled_the_run() {
            token();
            for (why, by) in [(StopWhy::Skipped, "owner"), (StopWhy::Gone, "shutdown")] {
                let r = repo();
                let t = tempfile::tempdir().unwrap();
                let zip = artifact(t.path(), GREEN, 0, None);
                let gh = FakeGh::new(&r, &zip, Mode::Hung);
                // GitHub refuses the cancel, so the record stays with what was written to it.
                gh.cancel_409.lock().unwrap().push(4242);
                let s = site(&r, gh.clone(), clock(), false);
                let logs = tempfile::tempdir().unwrap();
                let stop = || {
                    (!gh.dispatches.lock().unwrap().is_empty() && *gh.looks.lock().unwrap() >= 1)
                        .then_some(why)
                };
                let out = execute(&s, &spec(ID), logs.path(), &stop, &Grant::test()).unwrap();
                assert!(matches!(out, Outcome::Stopped(_)));
                let st = State::load(&record_path(logs.path(), ID)).unwrap();
                assert_eq!(st.cancelled_by, by);
            }
        }
    }

    // ---- the reconcile against GitHub's job list ----

    use std::collections::{BTreeMap, BTreeSet};

    #[derive(Default)]
    struct FakeEnv {
        holds: Vec<HoldRef>,
        records: BTreeSet<u64>,
        cancelled: Mutex<Vec<u64>>,
    }

    impl ReconcileEnv for FakeEnv {
        fn holds(&self) -> Vec<HoldRef> {
            self.holds.clone()
        }
        fn records(&self, _full: bool) -> BTreeSet<u64> {
            self.records.clone()
        }
        fn cancel(&self, _repo: &str, run: u64) -> Option<String> {
            self.cancelled.lock().unwrap().push(run);
            Some(format!("mason/run/{run}"))
        }
    }

    fn own_run(id: u64, queued: u32, running: u32, macos: u32, done: u32) -> (u64, OwnJobs) {
        (
            id,
            OwnJobs {
                repo: "o/mason".into(),
                done,
                queued,
                running,
                macos,
                jobs_read: true,
                ghost: false,
                completed: false,
            },
        )
    }

    fn lease_hold(b: &Arc<crate::sched::Broker>, run: u64, units: &[(&str, u32)]) -> HoldRef {
        let lease = b
            .acquire(
                mason_core::TaskId(run),
                "#1 test step",
                mason_scheduler::Rank::new(false, 3, 0, run, run, false),
                mason_scheduler::Needs::of(units),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        let grant = Grant::of(lease);
        HoldRef {
            run_id: Some(run),
            label: "#1 test step".into(),
            units: grant.units(),
            target: HoldTarget::Lease(grant),
        }
    }

    fn reconcile_once(
        r: &mut Reconciler,
        b: &Arc<crate::sched::Broker>,
        own: &BTreeMap<u64, OwnJobs>,
        env: &FakeEnv,
        now: u64,
    ) -> (ReconcileView, crate::sched::OtherJobs) {
        let mut other = crate::sched::OtherJobs::default();
        let v = r.pass(b, own, &mut other, true, env, now);
        (v, other)
    }

    #[test]
    fn a_leased_split_run_gives_back_the_units_of_jobs_github_finished() {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 20, 2, 0);
        let hold = lease_hold(&b, 5, &[("gha", 8)]);
        let HoldTarget::Lease(grant) = hold.target.clone() else {
            unreachable!()
        };
        assert_eq!(b.used("gha"), 8);
        let env = FakeEnv {
            holds: vec![hold],
            ..Default::default()
        };
        let own = BTreeMap::from([own_run(5, 0, 3, 0, 5)]);
        let mut r = Reconciler::default();
        let (view, _) = reconcile_once(&mut r, &b, &own, &env, 1);
        assert_eq!(b.used("gha"), 3);
        assert_eq!(grant.units(), units_of(3));
        assert_eq!(view.held, 3);
        assert!(view.mismatches.is_empty(), "{:?}", view.mismatches);
    }

    #[test]
    fn a_hold_never_grows_from_the_job_count() {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 20, 2, 0);
        let hold = lease_hold(&b, 5, &[("gha", 3)]);
        let env = FakeEnv {
            holds: vec![hold],
            ..Default::default()
        };
        let own = BTreeMap::from([own_run(5, 2, 6, 0, 0)]);
        let mut r = Reconciler::default();
        let (view, _) = reconcile_once(&mut r, &b, &own, &env, 1);
        assert_eq!(b.used("gha"), 3);
        assert_eq!(
            view.mismatches,
            vec!["run 5 (#1 test step): held 3, jobs 8"]
        );
    }

    #[test]
    fn a_macos_hold_shrinks_with_its_macos_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 8, 4, 0);
        let hold = lease_hold(&b, 6, &[("gha", 4), ("gha-macos", 4)]);
        let env = FakeEnv {
            holds: vec![hold],
            ..Default::default()
        };
        let own = BTreeMap::from([own_run(6, 0, 2, 2, 2)]);
        let mut r = Reconciler::default();
        reconcile_once(&mut r, &b, &own, &env, 1);
        assert_eq!((b.used("gha"), b.used("gha-macos")), (2, 2));
    }

    #[test]
    fn an_own_run_no_record_names_is_counted_then_cancelled_after_the_grace() {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 20, 2, 0);
        let env = FakeEnv::default();
        let own = BTreeMap::from([own_run(77, 0, 2, 0, 0)]);
        let mut r = Reconciler {
            grace_ms: 1000,
            ..Default::default()
        };
        let (view, other) = reconcile_once(&mut r, &b, &own, &env, 10);
        assert_eq!(other.gha_running, 2);
        assert!(other.label.contains("unowned run 77"), "{}", other.label);
        assert_eq!(view.unowned, vec!["unowned run 77: 2 jobs"]);
        assert!(env.cancelled.lock().unwrap().is_empty());
        let (view, other) = reconcile_once(&mut r, &b, &own, &env, 10 + 1001);
        assert_eq!(*env.cancelled.lock().unwrap(), vec![77]);
        assert_eq!(other.gha_running, 0, "the count is dropped with the run");
        assert!(view.unowned.is_empty());
    }

    #[test]
    fn an_unowned_run_inside_the_grace_is_counted_and_not_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 20, 2, 0);
        let env = FakeEnv::default();
        let own = BTreeMap::from([own_run(78, 1, 1, 0, 0)]);
        let mut r = Reconciler {
            grace_ms: 1000,
            ..Default::default()
        };
        for now in [10, 500, 1010] {
            let (_, other) = reconcile_once(&mut r, &b, &own, &env, now);
            assert_eq!((other.gha_running, other.gha_queued), (1, 1));
        }
        assert!(env.cancelled.lock().unwrap().is_empty());
        // A record that names it makes it owned again, and the clock starts over.
        let named = FakeEnv {
            records: BTreeSet::from([78]),
            ..Default::default()
        };
        let (_, other) = reconcile_once(&mut r, &b, &own, &named, 5000);
        assert_eq!(other.gha_running, 0);
    }

    #[test]
    fn a_ghost_run_is_neither_counted_nor_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 20, 2, 0);
        let env = FakeEnv::default();
        let mut ghost = own_run(47899956152, 3, 0, 0, 0);
        ghost.1.ghost = true;
        let own = BTreeMap::from([ghost]);
        let mut r = Reconciler {
            grace_ms: 1,
            ..Default::default()
        };
        for now in [10, 100, 10_000] {
            let (view, other) = reconcile_once(&mut r, &b, &own, &env, now);
            assert_eq!((other.gha_running, other.gha_queued), (0, 0));
            assert!(view.unowned.is_empty());
        }
        assert!(env.cancelled.lock().unwrap().is_empty());
    }

    #[test]
    fn drift_alert_rises_after_five_passes_over_two_and_clears_within_two() {
        let mut w = DriftWatch::default();
        for _ in 0..4 {
            assert!(!w.pass(10, 7), "three apart, but not five passes yet");
        }
        assert!(w.pass(10, 7), "the fifth pass in a row");
        assert!(w.pass(10, 6));
        assert!(!w.pass(10, 8), "within two: cleared");
        assert!(!w.pass(10, 7), "the count starts over");
        // Two apart never rises.
        let mut w = DriftWatch::default();
        assert!((0..20).all(|_| !w.pass(9, 7)));
        // Through the reconcile: holds of 3 units against a run with 0 live jobs read.
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 20, 2, 0);
        let hold = lease_hold(&b, 5, &[("gha", 6)]);
        let env = FakeEnv {
            holds: vec![hold],
            ..Default::default()
        };
        let own = BTreeMap::new();
        let mut r = Reconciler::default();
        let mut last = ReconcileView::default();
        for i in 0..5 {
            last = reconcile_once(&mut r, &b, &own, &env, i).0;
            assert_eq!(last.drift.is_some(), i == 4, "pass {i}");
        }
        assert!(last.drift.unwrap().contains("run 5"), "names the run");
    }
}
