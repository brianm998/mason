// SPDX-License-Identifier: GPL-3.0-or-later

//! Test steps that run suites (Part 8). For each suite the change needs, in
//! order: reuse green evidence for the exact tree if there is some; bring the
//! environment up; run the command; read its output with the suite's parser;
//! judge it (green requires proof); and classify a red before blaming the task
//! (environmental, flaky, baseline, quarantined, or product). Then the optional
//! gates, and the closing verdict.
//!
//! Skipping by force works at any moment, including mid-run: the suite is
//! stopped, the lanes already green keep their results, and a debt is recorded.

use crate::daemon::{now_ms, Daemon};
use crate::definition_selection::{self, Impact};
use crate::jobs::{run_shell, tail, Ctx};
use crate::progress::FileTail;
use crate::sched::needs_of;
use crate::watch::Thresholds;
use mason_core::progress::{Change, Figure, Report, Source, SubProgress};
use mason_core::*;
use mason_definition::graph::Outcome;
use mason_definition::{Definition, RepeatMode, Step};
use mason_landing::git;
use mason_scheduler::Needs;
use mason_step_host::client::{collect_to_file_until, ClientError, HostClient};
use mason_step_host::launcher::{spawn_host, SpawnOptions};
use mason_step_host::protocol::{CURRENT, PREVIOUS};
use mason_testing::basered::{self, RedKind};
use mason_testing::env as lifecycle;
use mason_testing::gates;
use mason_testing::parse::parse;
use mason_testing::verdict::{classify, closing, judge, Inputs};
use mason_testing::LiveCount;
use mason_testing::{
    Closing, RedClass, Results, Selection, Signature, Suite, SuiteOutcome, Verdict, When,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod confirm;
mod debts;
mod evidence;
mod exit_node;
mod full;
mod green;
mod judge;
mod keeppass;
mod kept;
mod ledger_group;
mod narrow;
#[cfg(test)]
mod nextest;
mod once;
mod prebuild;
pub(crate) mod red_alone;
pub(crate) mod round_passes;
mod run;
pub mod since;
mod unrun;

pub use self::confirm::*;
pub use self::debts::*;
pub use self::evidence::*;
pub use self::full::*;
pub use self::green::*;
pub use self::judge::*;
use self::judge::{base_ask, base_red, reason_names, suite_hold};
pub use self::keeppass::sweep_kept_passes;
pub(crate) use self::keeppass::{earlier_passes, open as keep_passes, passes_in, record_passes};
pub use self::kept::*;
pub use self::ledger_group::*;
pub use self::narrow::*;
pub(crate) use self::once::run_once;
pub(crate) use self::prebuild::runs_off;
pub use self::prebuild::Prebuilt;
pub(crate) use self::prebuild::{build_first, built_tree, forget_other_builds, note_built};
use self::prebuild::{built_here, compile_slot, Unbuilt};
pub use self::run::*;
use crate::suiteproblem;

/// The project of a landing batch's own run (`task` is `None`), for the drain's door (#1601).
fn batch_project(who: &Who) -> Option<ProjectId> {
    who.task
        .is_none()
        .then(|| who.d.project_id_by_name(&who.project))
        .flatten()
}

/// The [`Who`] of a run that belongs to no task: a landing batch's.
fn batch_who(
    d: &Arc<Daemon>,
    project: &str,
    log_dir: &Path,
    id_prefix: &str,
    sink: Option<StepRunId>,
    members: &Members,
    trust_base: bool,
) -> Who {
    Who {
        d: d.clone(),
        task: None,
        step: String::new(),
        project: project.to_string(),
        log_dir: log_dir.to_path_buf(),
        id_prefix: id_prefix.to_string(),
        sink,
        env: vec![],
        trust_base,
        fresh: false,
        candidate: false,
        credit: true,
        members: members.clone(),
        reuse: None,
        stop: None,
        own_files: vec![],
        rerun_on: Default::default(),
        cut: Default::default(),
        cover: Cover::default(),
        local_passes: false,
        flake_task: None,
    }
}

/// Is every test of `suite` credited for this tree, so that its run runs nothing (decision 2893)?
fn credited_whole(who: &Who, def: &Definition, suite: &Suite, tree: &Tree) -> bool {
    let known: Vec<String> = crate::knownred::known_at(&who.d.store, &suite.name, &tree.base)
        .into_iter()
        .filter(|k| k.base_error.is_none())
        .map(|k| k.test)
        .collect();
    let skips = suite
        .skip
        .as_deref()
        .is_some_and(|t| crate::knownred::skip_command(t, &known).is_some());
    !skips
        && credit_plan(who, def, suite, &tree.tree, &known).is_some_and(|p| p.whole_run.is_some())
}

/// Who is running, for skips and cancellation.
#[derive(Clone)]
struct Who {
    d: Arc<Daemon>,
    /// `None` for a deferred run, which belongs to no task.
    task: Option<(TaskId, StepRunId)>,
    step: String,
    project: String,
    log_dir: PathBuf,
    id_prefix: String,
    /// A step run that shows this run's progress though no task owns it (a landing batch's
    /// suites report into its first member's run).
    sink: Option<StepRunId>,
    /// The environment every command gets: for a task's step, its `MASON_*` facts with
    /// `MASON_HELD` naming what is leased for the command now running.
    env: Vec<(String, String)>,
    /// A red that also fails at `Tree::base` is excused. Off when `base` is the very tree
    /// under test (the post-land tier), where every red would "also fail at the base".
    trust_base: bool,
    fresh: bool,
    candidate: bool,
    /// The run reads the per-test evidence store (decision 2893): a landing batch's suites, a
    /// debt payment and a ledger rerun leave out the tests already green on the same tree. A
    /// whole test (`full.rs`), a forced whole run (`fresh`) and a task's step never set it here;
    /// the test step has its own lookup.
    credit: bool,
    /// For a landing batch's run (`task` is `None`): the tasks it verifies, whose skips and
    /// forces stop it.
    members: Members,
    /// The reuse plan of the suite now running (s707): what it ran is recorded as green or red
    /// against its input keys.
    reuse: Option<Arc<crate::reuse::Plan>>,
    /// Raised when this run is no longer wanted: its check then says `Gone`. Set for the
    /// exit-scripts run that goes beside the cargo suite, when cargo ends red (#1582).
    stop: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// What a landing batch's lease holds of this machine for the suite now running (s911,
    /// s943); nothing for a task's or a debt's run.
    cover: Cover,
    /// The files a task's change adds or edits (empty for a landing batch, a debt or a base
    /// run): a failing test that belongs to them is the change's own and must pass repeated
    /// reruns, not one, to count as flaky (#2390).
    own_files: Vec<String>,
    /// For a landing batch: where each suite's last rerun ran, for the batch's report (#3825).
    rerun_on: RerunOn,
    /// Per suite, its last run that was stopped at its time limit (decision 3834).
    cut: CutRuns,
    /// A task's testing step: the passes of its runs on this Mac are kept for its landing
    /// ([`record_local_passes`]).
    local_passes: bool,
    /// For a landing batch's run (`task` is `None`): the task its flakes are recorded under
    /// ([`BatchCover::flake_task`]). Nothing else reads it.
    flake_task: Option<TaskId>,
}

/// A run stopped at its time limit, as the test step's rerun of what is left reads it.
#[derive(Clone)]
struct CutRun {
    log: String,
    /// The failing tests that are not the task's: excused or passed on a rerun.
    set_aside: Vec<String>,
    ran_on: Option<String>,
}

type CutRuns = Arc<Mutex<std::collections::BTreeMap<String, CutRun>>>;

/// Per suite, when its last rerun's command ended, its `ran on` text, and "same" or "other"
/// against the run that showed the red (#3876).
type RerunOn = Arc<Mutex<std::collections::BTreeMap<String, (u64, String, Option<&'static str>)>>>;

/// What the caller holds of this machine for a run, so that `run_hosted_resuming` takes only
/// what is not held already (s911, decision 0904; s943, decision 0936).
#[derive(Clone, Default)]
pub struct Cover {
    /// The caller holds this machine's slots for this run (a landing batch's lease,
    /// `Runner::hold`): a run sent back here from GitHub runs under that hold and does not ask
    /// the broker for them again.
    covered: bool,
    /// A landing batch's own run that its lease does not hold: the batch, and what the suite
    /// needs here. Such a run takes its slots, as the batch, when it comes to run here.
    batch: Option<(Arc<crate::remote::BatchOwner>, Needs)>,
    /// The slots of this machine a landing batch's lease holds while this run runs here,
    /// recorded beside its host for a daemon that starts while it still runs.
    holds: std::collections::BTreeMap<String, u32>,
    /// The lease the suite's run holds its runner units in: a run on GitHub gives back the unit
    /// of each job as it finishes, and asks again for the shards it runs again (#820).
    giver: Option<crate::sched::Giver>,
    /// The runner units the run's own flexible lease was given: it splits into that many shards
    /// (see [`crate::remote::shards_granted`]). `None`: no flexible lease, all its shards.
    runners: Option<u32>,
    /// A landing batch's runner units, which it gives back between GitHub runs.
    pool: Option<Arc<BatchPool>>,
    /// A rerun of failed tests, with the batch round it is of: a landing batch's goes to the
    /// host that showed the red (#3876).
    rerun: Option<String>,
    /// A run of the base: a batch's is placed as any other (#3876).
    base: bool,
    /// The batch's lease holds a `compile` slot, or the whole machine (#4153).
    compile_held: bool,
    /// A rerun that could not run is tried once more on this host, or not at all (#3849).
    pin: Option<crate::batch_suite::RedHost>,
}

impl Cover {
    /// Does the lease still hold the runner units for this run? `false` for a landing batch that
    /// gave them back; every other caller holds them as it was granted.
    fn units_held(&self) -> bool {
        self.pool.as_ref().is_none_or(|p| p.out())
    }
    /// A run that is not on GitHub (a node, this machine) or has come back from it: a batch's
    /// runner units go back now, not when its last suite ends.
    fn release_units(&self) {
        if let Some(p) = &self.pool {
            p.release();
        }
    }
}

/// Is `suite` placed on GitHub now? A batch holds runner units only for such a suite.
fn bound_for_github(d: &Daemon, project: &str, batch: Option<u64>, suite: &Suite) -> bool {
    if batch.is_some_and(|b| crate::place::batch_suite_on_node(d, project, b, suite, None)) {
        return false;
    }
    matches!(
        crate::remote::run_place(
            d,
            project,
            None,
            Some(suite),
            &suite.command,
            crate::remote::Kind::Suite
        ),
        crate::remote::RunPlace::GitHub { .. }
    )
}

/// The runner units of a landing batch's lease, which the batch holds only while it has runs on
/// GitHub: the lease also holds this machine's slots for the suites that run here, and those it
/// keeps for the whole batch. The units are given back when a suite is not going to GitHub and
/// after each suite that did, and a later suite on GitHub asks for its own again.
pub struct BatchPool {
    giver: crate::sched::Giver,
    /// What the lease was granted of the pool.
    units: std::collections::BTreeMap<String, u32>,
    out: std::sync::atomic::AtomicBool,
    /// The runner units a flexible lease was granted: the run splits into that many shards.
    /// `None`: not a flexible lease, so the run keeps all its shards.
    granted: Option<u32>,
}

impl BatchPool {
    pub fn new(lease: &crate::sched::Lease) -> Option<Arc<BatchPool>> {
        let units = lease.units();
        (!units.is_empty()).then(|| {
            Arc::new(BatchPool {
                giver: lease.giver(),
                units,
                out: std::sync::atomic::AtomicBool::new(true),
                granted: None,
            })
        })
    }
    /// The pool of the lease a landing batch took for one suite's runner units (see
    /// [`BatchCover::runner_lease`]). Unlike [`BatchPool::new`] there is one when the request was
    /// moved to a node's unit and holds no runner unit: it reads as given back, so a run that
    /// goes to GitHub after all asks for its units at the batch's place in line instead of
    /// claiming units the batch does not hold.
    fn of_runner_lease(lease: &crate::sched::Lease) -> Arc<BatchPool> {
        let units = lease.units();
        Arc::new(BatchPool {
            giver: lease.giver(),
            out: std::sync::atomic::AtomicBool::new(!units.is_empty()),
            units,
            granted: lease.granted_runners(),
        })
    }
    pub fn out(&self) -> bool {
        self.out.load(std::sync::atomic::Ordering::SeqCst)
    }
    /// Give back whatever of the units the lease still holds (a run on GitHub gave back the
    /// units of its jobs as they ended; the rest goes now). The next in line is granted at once.
    pub fn release(&self) {
        if self.out.swap(false, std::sync::atomic::Ordering::SeqCst) {
            self.giver.shrink(&self.units);
        }
    }
}

/// What a landing batch holds, for the suites it runs: the batch (to rank what its runs take
/// beside the lease) and the slots of the lease it took, if it took one (s943).
#[derive(Clone, Default)]
pub struct BatchCover {
    pub owner: Option<Arc<crate::remote::BatchOwner>>,
    /// What the batch's lease holds; `None` when it holds nothing.
    pub held: Option<Needs>,
    /// The lease's runner units, when it holds any.
    pub pool: Option<Arc<BatchPool>>,
    /// What was built for the runs before the lease was taken (#4153).
    pub builds: Prebuilt,
    /// The runs are the batch's before the landing: its tests are told so (#4337).
    pub landing: bool,
    /// The task a flake seen in these runs is recorded under, so that each batch counts once
    /// toward the automatic quarantine (see [`crate::autoquarantine::batch_flake_task`]).
    /// Only that: the runs still belong to no task.
    pub flake_task: Option<TaskId>,
}

impl BatchCover {
    /// Give back the batch's runner units, if it still holds any.
    pub fn release(&self) {
        if let Some(p) = &self.pool {
            p.release();
        }
    }

    /// `needs` is within what the lease holds, so a run of it needs nothing more of this
    /// machine. Never true without a lease.
    pub fn holds(&self, needs: &Needs) -> bool {
        self.held.as_ref().is_some_and(|h| {
            (!needs.exclusive || h.exclusive)
                && needs
                    .amounts
                    .iter()
                    .all(|(k, v)| h.amounts.get(k).is_some_and(|x| x >= v))
        })
    }

    /// The cover of a run of `suite` of this batch.
    fn of(&self, def: &Definition, suite: &str) -> Cover {
        let needs = crate::landing::suites_needs(def, &[suite.to_string()]);
        let covered = self.holds(&needs);
        Cover {
            covered,
            holds: match &self.held {
                Some(h) if covered => h.amounts.clone(),
                _ => needs.amounts.clone(),
            },
            batch: self.owner.clone().map(|o| (o, needs)),
            giver: self.pool.as_ref().map(|p| p.giver.clone()),
            runners: None,
            pool: self.pool.clone(),
            rerun: None,
            base: false,
            compile_held: self
                .held
                .as_ref()
                .is_some_and(|h| h.exclusive || h.amounts.contains_key(mason_scheduler::COMPILE)),
            pin: None,
        }
    }

    /// The batch's own request for the runner units of one suite that is placed on GitHub, made
    /// when that suite is about to run and ended when it has (each suite takes its own, so each
    /// can move on its own: the batch's lease holds only this machine's slots). It is ranked as
    /// the batch's first task and queued as a hopping request, so the next node poll that finds
    /// room for the suite re-opens it for a node's unit ([`crate::gha_hop`]); the lease then
    /// holds that unit and no runner unit. `None`: the suite is not placed on GitHub or the batch
    /// has no owner, so there is nothing to hold. `Some(Err)`: the wait was ended (the batch's
    /// tasks left the landing step, or the suite was skipped meanwhile).
    #[allow(clippy::too_many_arguments)]
    pub fn runner_lease(
        &self,
        d: &Arc<Daemon>,
        project: &str,
        def: &Definition,
        suite: &Suite,
        members: &Members,
        label: &str,
        rerun: bool,
    ) -> Option<Result<(crate::sched::Lease, Arc<BatchPool>), ()>> {
        let owner = self.owner.as_ref()?;
        // A suite bound for the batch's home node, or a rerun for the node that showed the red,
        // waits for no runner (#3876).
        let batch = label
            .strip_prefix("batch ")
            .and_then(crate::batch_home::batch_of);
        if batch.is_some_and(|b| {
            let red = rerun
                .then(|| crate::batch_suite::red_host(&d.store, b, &suite.name))
                .flatten();
            crate::place::batch_suite_on_node(d, project, b, suite, red.as_ref())
        }) {
            return None;
        }
        let crate::remote::RunPlace::GitHub { mut units, runs_on } = crate::remote::run_place(
            d,
            project,
            None,
            Some(suite),
            &suite.command,
            crate::remote::Kind::Suite,
        ) else {
            return None;
        };
        if units.is_empty() {
            return None;
        }
        // A bounded split asks for the runners it can start now, not for all its shards at once
        // (decision 2423): the batch never waits for the whole set while task checks starve, and
        // the shards beyond the width start as these finish and give their units back.
        let sharded = crate::remote::shard_command(suite, &suite.command).is_some();
        if suite.narrowed && sharded {
            let w = crate::shard_width::width_now(d, &runs_on, suite.shards);
            units.values_mut().for_each(|u| *u = (*u).min(w));
        }
        for name in units.keys() {
            d.broker
                .declare(name, def.resources.get(name).copied().unwrap_or(1));
        }
        let needs = Needs {
            exclusive: false,
            amounts: units,
            ..Default::default()
        };
        // A whole sharded run asks for 1 to N runner units and splits into what it is granted,
        // as a task check does, so the batch (which ranks first) never waits for all N to be
        // free at once while smaller checks take the units as they free up. A bounded split
        // (`narrowed`) keeps its width cap and all its shards.
        let needs = if sharded && !suite.narrowed && suite.shards > 1 {
            crate::remote::flexible_runners(d, project, None, needs)
        } else {
            needs
        };
        let alive = || owner.alive(d) && members.stop_running(d, &suite.name).is_none();
        let hop = crate::sched::HopTarget {
            project: project.to_string(),
            task: None,
            suite: Arc::new(suite.clone()),
        };
        Some(
            d.broker
                .acquire_hopping(
                    owner.task,
                    label,
                    owner.rank,
                    needs,
                    &alive,
                    &mut |_| {},
                    true,
                    None,
                    hop,
                )
                .map(|lease| {
                    let pool = BatchPool::of_runner_lease(&lease);
                    (lease, pool)
                })
                .map_err(|_| ()),
        )
    }
}

impl Cover {
    /// This run's runner units are the ones of `pool`, the lease its own request was granted.
    fn with_runner_pool(mut self, pool: Arc<BatchPool>) -> Cover {
        self.giver = Some(pool.giver.clone());
        self.runners = pool.granted;
        self.pool = Some(pool);
        self
    }
}

/// The tasks of a landing batch, and the name of the definition's Test step. A batch's
/// verification belongs to no task, so what the owner does to its members is read here: it
/// is stopped when every member has a skip debt for the suite (or the whole Test step), or
/// when any member is forced. A batch with some members skipped keeps running: the others
/// still need their tests.
#[derive(Clone, Default)]
pub struct Members {
    pub tasks: Vec<TaskId>,
    pub step: String,
    /// The project's name, to read its freeze.
    pub project: String,
    /// What Land now stopped in this batch (`suite:NAME`, `ci:NAME`), filled in as runs are
    /// stopped. The landing engine turns it into one deferred debt per member when it lands.
    pub stopped: Arc<Mutex<std::collections::BTreeSet<String>>>,
    /// For a batch stacked on another (task 1385): says why its result no longer counts, once
    /// it does not. Its runs are then stopped, and the batch throws them away.
    pub superseded: Option<crate::hostedcheck::StopFn>,
    /// The regression set, while the batch's `cargo-workspace` run is to run it before its
    /// other tests (s4984). Land now waits for that part.
    pub first: Option<Arc<FirstSet>>,
}

/// Tests a batch's `cargo-workspace` run on this Mac runs before all others (decision 4737):
/// the lines of `.mason/regression-tests.txt`, and the file the runner says in what became of
/// them (`scripts/test-shard.py`).
#[derive(Debug)]
pub struct FirstSet {
    pub lines: Vec<String>,
    pub report: PathBuf,
}

/// What the runner wrote of a [`FirstSet`].
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default)]
pub struct FirstReport {
    /// The set has run; `false` while it is running.
    pub done: bool,
    pub passed: Vec<String>,
    pub failed: Vec<String>,
    /// Lines, or names of lines, that no test ran for.
    pub missing: Vec<String>,
}

impl FirstSet {
    /// The runner's report; `None` when no run that takes the list has started.
    pub fn read(&self) -> Option<FirstReport> {
        serde_json::from_str(&std::fs::read_to_string(&self.report).ok()?).ok()
    }

    fn running(&self) -> bool {
        self.read().is_some_and(|r| !r.done)
    }
}

impl Members {
    pub fn new(tasks: &[TaskId], def: &Definition) -> Members {
        Members {
            tasks: tasks.to_vec(),
            step: test_step_name(def).unwrap_or_default(),
            project: String::new(),
            stopped: Default::default(),
            superseded: None,
            first: None,
        }
    }

    pub fn in_project(mut self, project: &str) -> Members {
        self.project = project.to_string();
        self
    }

    /// The members the owner pressed Land now on while their batch ran. Under a freeze only
    /// the fix counts: the rest are held back whatever the mark.
    fn land_now_marked(&self, d: &Daemon) -> Vec<TaskId> {
        let frozen = d
            .store
            .freezes()
            .ok()
            .and_then(|v| v.into_iter().find(|f| f.project == self.project));
        self.tasks
            .iter()
            .filter(|t| {
                d.store.landing_flag(t.0).ok().flatten().as_deref() == Some(LAND_NOW_RUNNING)
            })
            .filter(|t| frozen.as_ref().is_none_or(|f| f.fix_task == Some(t.0)))
            .copied()
            .collect()
    }

    /// The members Land now takes out of a batch of several: marked, while some other member is
    /// not. Each lands in a batch of its own; the rest are verified again as a smaller batch.
    /// The whole-batch form marks every member and takes none out.
    pub fn land_now_split(&self, d: &Daemon) -> Vec<TaskId> {
        if self.tasks.len() < 2 {
            return vec![];
        }
        let marked = self.land_now_marked(d);
        if marked.len() == self.tasks.len() {
            return vec![];
        }
        marked
    }

    /// Why the batch is to stop waiting on its remaining verification because the owner
    /// pressed Land now on every member while it ran (a batch of one, or the whole-batch
    /// form), if it is. Unlike force, it keeps the freeze: a frozen project's batch is stopped
    /// only when a member is the fix. Land now on one member of several does not stop the
    /// others: see [`Members::land_now_split`].
    pub fn land_now(&self, d: &Daemon) -> Option<String> {
        let marked = self.land_now_marked(d);
        let t = marked.first()?;
        if !self.land_now_split(d).is_empty() {
            return None;
        }
        Some(format!(
            "land now by the owner (task #{}): the remaining tests run after the merge",
            t.0
        ))
    }

    /// Remember that Land now stopped `scope`.
    pub fn note_stopped(&self, scope: &str) {
        self.stopped
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(scope.to_string());
    }

    /// Stop verification when the assembly is superseded or a member must land separately.
    pub fn forced(&self, d: &Daemon) -> Option<String> {
        if let Some(why) = self.superseded.as_ref().and_then(|f| f()) {
            return Some(why);
        }
        if let Some(t) = self.land_now_split(d).first() {
            return Some(format!(
                "land now by the owner (task #{}): it lands alone, the others are verified again in a smaller batch",
                t.0
            ));
        }
        self.tasks
            .iter()
            .find(|t| crate::landing::force_stop(d, **t))
            .map(|t| {
                format!(
                    "forced by the owner (task #{}): requeue to land separately",
                    t.0
                )
            })
    }

    /// Why the batch's run of `suite` (`""`: every suite, a build) is to stop, if it is.
    pub fn stop(&self, d: &Daemon, suite: &str) -> Option<String> {
        if self.tasks.is_empty() {
            return None;
        }
        if let Some(why) = self.forced(d) {
            return Some(why);
        }
        let debts: Option<Vec<u64>> = self
            .tasks
            .iter()
            .map(|t| skip_for(d, *t, suite, &self.step))
            .collect();
        debts
            .and_then(|v| v.first().copied())
            .map(|id| format!("skipped by the owner (debt #{id})"))
    }

    /// As [`Members::stop`], and Land now stops the run too. The builds of the batch's floor
    /// are not stopped by it (`stop` only): what lands must still build. Nor is the regression
    /// set, part of the minimum every batch runs (decision 3472), unless the owner passed the
    /// minimum by name.
    pub fn stop_running(&self, d: &Daemon, suite: &str) -> Option<String> {
        self.stop(d, suite).or_else(|| {
            // So is the part of the cargo run that runs the set (s4984).
            let set = suite == REGRESSION_SUITE
                || (suite == CARGO_SUITE && self.first.as_ref().is_some_and(|f| f.running()));
            if set && !self.minimum_bypassed(d) {
                return None;
            }
            self.land_now(d)
        })
    }

    /// Did the owner pass the minimum (own tests and regression set) for every member?
    pub fn minimum_bypassed(&self, d: &Daemon) -> bool {
        !self.tasks.is_empty() && self.tasks.iter().all(|t| minimum_bypassed(d, *t))
    }
}

/// The name of the definition's Test step.
pub(crate) fn test_step_name(def: &Definition) -> Option<String> {
    def.steps
        .iter()
        .find(|s| s.kind == mason_definition::StepType::Test)
        .map(|s| s.name.clone())
}

impl Who {
    /// The task id a flake of this run is recorded under: the run's own task, else its batch's
    /// ([`BatchCover::flake_task`]), else 0, one sighting shared by every run of no batch.
    fn flaky_row_task(&self) -> u64 {
        self.task
            .map(|(t, _)| t)
            .or(self.flake_task)
            .map_or(0, |t| t.0)
    }

    /// What the executor needs to decide where a run goes: a task's own suite names its task, a
    /// run no task owns (a landing tier, a bisect half) follows the global switch (#702).
    fn place<'a>(&self, suite: &'a Suite) -> Option<(Option<TaskId>, &'a Suite)> {
        Some((self.task.map(|(t, _)| t), suite))
    }

    /// The step run that shows this run's progress, if any.
    fn run(&self) -> Option<StepRunId> {
        self.task.map(|(_, r)| r).or(self.sink)
    }

    fn project_cfg(&self) -> Option<crate::config::ProjectCfg> {
        self.d
            .project_id_by_name(&self.project)
            .and_then(|i| self.d.project(i))
            .cloned()
    }

    /// The parser plugin for this suite, if it names one (`parser = "plugin:<name>"`). A
    /// plugin that is not approved gives a parser that fails, naming what to approve, so the
    /// suite is red for that reason and nothing runs.
    fn plugin_parser(&self, suite: &Suite) -> Option<Box<PluginParse>> {
        let name = suite.plugin_parser.clone()?;
        let p = self
            .d
            .project_id_by_name(&self.project)
            .and_then(|i| self.d.project(i))
            .cloned();
        Some(Box::new(move |text: &str| match &p {
            Some(p) => crate::plugins::parse_with_plugin(p, &name, text),
            None => Err(format!("no project to find the parser plugin `{name}` in")),
        }))
    }

    /// This project's stall thresholds (both off when the project sets none).
    fn thresholds(&self) -> Thresholds {
        self.d
            .project_id_by_name(&self.project)
            .and_then(|i| self.d.project(i))
            .map_or_else(Thresholds::default, |p| {
                Thresholds::new(p.cont_after, p.kill_after).with_dump(p.dump_after)
            })
    }

    fn check(&self, suite: &str) -> Check {
        let (d, task, step, suite, members) = (
            self.d.clone(),
            self.task,
            self.step.clone(),
            suite.to_string(),
            self.members.clone(),
        );
        let stop = self.stop.clone();
        Arc::new(move || {
            if stop
                .as_ref()
                .is_some_and(|s| s.load(std::sync::atomic::Ordering::SeqCst))
            {
                return Stop::Gone;
            }
            let Some((t, run)) = task else {
                // A batch's run: stopped by what the owner did to its members.
                return if members.stop_running(&d, &suite).is_some() {
                    Stop::Skipped
                } else {
                    Stop::No
                };
            };
            if d.world()
                .map(|w| w.open_run(t) != Some(run))
                .unwrap_or(false)
            {
                return Stop::Gone;
            }
            if skip_for(&d, t, &suite, &step).is_some() {
                Stop::Skipped
            } else {
                Stop::No
            }
        })
    }
}

/// The suite whose run covers the exit scripts' own cargo-test parts (#1291).
pub(crate) const CARGO_SUITE: &str = "cargo-workspace";

/// Read by the exit scripts: the cargo suite runs beside them, so they leave out their own
/// cargo-test parts, as GitHub CI's exit-script jobs do (#1291).
pub(crate) const TESTS_ALREADY_RAN_ENV: &str = "MASON_TESTS_ALREADY_RAN";

/// Set for an agent's check: scripts/run-changed-exit-scripts.sh reports a script killed at the
/// per-script limit as `NOT RUN` there, not as a failure (#1291). A test step never sets it.
pub(crate) const EXIT_IN_CHECK_ENV: &str = "MASON_EXIT_IN_CHECK";

/// The debt scope of a task made immune to testing: every suite and every step that tests
/// is skipped for it, from develop's checks to landing, and the full run is owed.
pub const ALL_TESTS: &str = "tests:all";

/// The debt scope of a task whose testing level is below `medium` (#3303): its test step and its
/// batch ran less than the whole suite, and the full test is owed. Unlike [`ALL_TESTS`] it skips
/// nothing: the level decides what runs.
pub const LEVEL_TESTS: &str = "tests:level";

/// The file in a task's directory that holds the effective testing level line of its last test step.
pub const LEVEL_FILE: &str = "testing-effective.txt";

/// The landing flag Land now sets on a task that is already in a running batch.
pub const LAND_NOW_RUNNING: &str = "now_running";

/// The suite that runs the regression set (decision 2756).
pub const REGRESSION_SUITE: &str = "regression";

/// The intervention kind that records the owner passing the landing minimum (decision 3472).
pub const MINIMUM_BYPASS: &str = "minimum_bypass";

/// Is the task's current Land now mark one that passes the minimum? The record must be as new as
/// the mark: a later Land now without the choice does not inherit it.
pub fn minimum_bypassed(d: &Daemon, task: TaskId) -> bool {
    let Ok(Some(rec)) = d.store.latest_intervention(MINIMUM_BYPASS, task.0) else {
        return false;
    };
    let flag = d.store.landing_flag(task.0).ok().flatten();
    let Some(kind @ (LAND_NOW_RUNNING | "now")) = flag.as_deref() else {
        return false;
    };
    d.store
        .landing_flag_at(task.0, kind)
        .ok()
        .flatten()
        .is_some_and(|at| rec.at >= at)
}

/// Whether `suite` of the task's definition is kept on a skip (`keep_on_skip`): only a debt that
/// names the suite itself skips it, not a step or all-tests scope.
pub fn kept_on_skip(d: &Daemon, task: TaskId, suite: &str) -> bool {
    if suite.is_empty() {
        return false;
    }
    let Ok(w) = d.world() else { return false };
    let Some(t) = w.tasks.get(&task) else {
        return false;
    };
    let def = d
        .pinned_def(&t.def)
        .filter(|_| !t.def.is_empty())
        .unwrap_or_else(|| d.current_def(t.project));
    def.testing.suite(suite).is_some_and(|s| s.keep_on_skip)
}

/// Whether `suite` of the task's definition is `compile_only`: it builds and runs no test, so a
/// `tests:all` debt (fast track, testing pause, Express) does not skip it (#2952).
pub fn suite_is_compile_only(d: &Daemon, task: TaskId, suite: &str) -> bool {
    if suite.is_empty() {
        return false;
    }
    let Ok(w) = d.world() else { return false };
    let Some(t) = w.tasks.get(&task) else {
        return false;
    };
    let def = d
        .pinned_def(&t.def)
        .filter(|_| !t.def.is_empty())
        .unwrap_or_else(|| d.current_def(t.project));
    def.testing.suite(suite).is_some_and(|s| s.compile_only)
}

/// The note of a fast-tracked batch (#2952): which compile-only checks of `suites` still ran, so
/// it is clear what was and was not checked. `None` when none was picked.
pub(crate) fn fast_track_note(def: &Definition, suites: &[String]) -> Option<String> {
    let names: Vec<&str> = suites
        .iter()
        .filter(|n| def.testing.suite(n).is_some_and(|s| s.compile_only))
        .map(String::as_str)
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "fast track: compile-only checks ran: {}; every test suite was skipped",
            names.join(", ")
        )
    })
}

/// An open debt that skips this suite or its whole step (or all of the task's testing). A
/// suite with `keep_on_skip` is skipped only by a debt that names it.
pub fn skip_for(d: &Daemon, task: TaskId, suite: &str, step: &str) -> Option<u64> {
    // The open debts are one shared copy that is read again only when a debt changes: every
    // waiting check asks this each tick, and most tasks have no open debt at all.
    let all = d.store.open_debt_snapshot().ok()?;
    let mut mine = all.scopes.iter().filter(|x| x.1 == task.0).peekable();
    mine.peek()?;
    let kept = kept_on_skip(d, task, suite);
    // A compile-only suite is kept against the all-tests debt only; a debt that names the suite
    // or its step still skips it.
    let keeps_all = suite_is_compile_only(d, task, suite);
    // A testing pause of scope `landing` skips the task's tests only while it is in landing;
    // its own test step still runs (#2811).
    let in_landing = || {
        d.world().is_ok_and(|w| {
            w.tasks
                .get(&task)
                .is_some_and(|t| t.state == State::Landing)
        })
    };
    mine.find(|x| {
        x.2 == format!("suite:{suite}")
            || (!kept
                && ((x.2 == ALL_TESTS
                    && !keeps_all
                    && (!all
                        .reasons
                        .get(&x.0)
                        .is_some_and(|reason| crate::testing_pause::landing_only_reason(reason))
                        || in_landing()))
                    || x.2 == format!("step:{step}")))
    })
    .map(|x| x.0)
}

/// The open debt that makes the task immune to testing, if it has one.
pub(crate) fn immune(d: &Daemon, task: TaskId) -> Option<u64> {
    d.store
        .open_debt_scopes()
        .ok()?
        .iter()
        .find(|x| x.1 == task.0 && x.2 == ALL_TESTS)
        .map(|x| x.0)
}

/// Starts the line of a result that names no failure of the task's: only flaky or quarantined
/// tests were set aside. A repay run reads it to keep the debt open instead of sending the task
/// to develop (#3534).
const SET_ASIDE_ONLY: &str = "Only flaky or quarantined tests were set aside: ";

/// The [`SET_ASIDE_ONLY`] line, when no test is the task's and every one excused is quarantined
/// (not merely red at the base). Only a cut-off run gets here: a finished one is classed flaky or
/// quarantined outright.
fn set_aside_note(
    tests: &[String],
    excused: &[String],
    flaky: &[String],
    quarantined: &[String],
) -> Option<String> {
    if !tests.is_empty() || excused.iter().any(|t| !quarantined.contains(t)) {
        return None;
    }
    let names: Vec<&str> = flaky.iter().chain(excused).map(String::as_str).collect();
    (!names.is_empty()).then(|| format!("{SET_ASIDE_ONLY}{}", names.join(", ")))
}

enum SuiteRun {
    Done {
        outcome: SuiteOutcome,
        results: Option<Results>,
        notes: Vec<String>,
    },
    /// Red, and the task's. `failing`: the tests that failed and are the task's (empty when
    /// the suite did not run, or no names were read). `red` is set for the reds that name no
    /// failing test (a vacuous run, a red run with no names): what the base is compared with (s246).
    Product {
        feedback: String,
        failing: Vec<String>,
        red: Option<(RedKind, String)>,
    },
    /// Red only for want of the network, after its reruns: nothing was proven about the
    /// change, and nothing is held against it (#1185). `line`: what the log said.
    Network { line: String, feedback: String },
    /// The task went away while this ran.
    Gone,
}

struct Tree {
    /// The tree hash of the change, for evidence.
    tree: String,
    /// The merge base, where baselines are taken.
    base: String,
}

/// A device leased for one attempt at a suite. Dropping it frees the device.
struct Dev {
    id: String,
    _lease: mason_devices::lease::DeviceLease,
}

/// The failures of `still` left after quarantine, when the red is only a warning: the command
/// ran to its end, nothing but named tests failed, and each of those is in `warnable`.
///
/// A command killed by a signal did not run to its end. A shell or sandbox between it and the
/// step host says so with exit status 128 + signal and no signal of its own (s4367).
#[allow(clippy::too_many_arguments)]
fn warned_reds(
    suite: &Suite,
    ran: &Ran,
    output: &str,
    signatures: &[Signature],
    (why, failures): (&str, &[String]),
    still: &[String],
    (quarantined, own_fixes): (&[String], &[String]),
    warnable: &std::collections::BTreeSet<String>,
) -> Option<Vec<String>> {
    let left: Vec<String> = still
        .iter()
        .filter(|t| !quarantined.contains(t))
        .cloned()
        .collect();
    // A fix task's own tests are not warned away: a fix that fixed nothing would land.
    let all = !left.is_empty()
        && left
            .iter()
            .all(|t| warnable.contains(t) && !own_fixes.contains(t));
    if !all
        || !run_finished(ran)
        || ran.signal != 0
        || ran.code > 128
        || why != format!("{} failing", failures.len())
        || narrow::stops_at_first_failure(suite, None)
        || !crate::warnred::only_named_failures(output)
    {
        return None;
    }
    let machine = classify(&Inputs {
        failing: &[],
        output,
        signatures,
        rerun_failing: None,
        baseline_failing: None,
        failing_errors: &[],
        quarantined: &[],
        own_selected: &[],
        finished: true,
    });
    (!matches!(machine, RedClass::Environmental { .. })).then_some(left)
}

/// A red of `warn` group tests only: it passes, with the names said. No rerun, base run, ledger
/// entry or fix task, and no green is recorded.
fn warned_run(suite: &Suite, results: &Results, names: &[String], more: Vec<String>) -> SuiteRun {
    SuiteRun::Done {
        outcome: SuiteOutcome::Warned,
        results: Some(results.clone()),
        notes: std::iter::once(format!("{}: {}", suite.name, crate::warnred::note(names)))
            .chain(more)
            .collect(),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_suite(
    who: &Who,
    c_repo: &Path,
    repo_lock: &crate::daemon::RepoLock,
    def: &Definition,
    suite: &Suite,
    cwd: &Path,
    tree: &Tree,
    on_wait: &mut dyn FnMut(Option<String>),
) -> SuiteRun {
    run_suite_observed(who, c_repo, repo_lock, def, suite, cwd, tree, on_wait, None)
}

#[allow(clippy::too_many_arguments)]
fn run_suite_observed(
    who: &Who,
    c_repo: &Path,
    repo_lock: &crate::daemon::RepoLock,
    def: &Definition,
    suite: &Suite,
    cwd: &Path,
    tree: &Tree,
    on_wait: &mut dyn FnMut(Option<String>),
    report: Option<&mut crate::batch_red_tests::Report>,
) -> SuiteRun {
    // The task's step counts this suite as working while it is in here, except while a wait
    // of its own is open (#4272).
    let _working = who
        .task
        .map(|(task, run)| crate::stepwait::Working::new(&who.d, task, run, &suite.name));
    let mut credited_note: Option<String> = None;
    let mut res = run_suite_credited(
        who,
        c_repo,
        repo_lock,
        def,
        suite,
        cwd,
        tree,
        on_wait,
        report,
        &mut credited_note,
    );
    // A suite that no runner took, or that GitHub failed, is no wait and no red (decision 4756).
    if may_leave_to_landing(who, suite) {
        if let SuiteRun::Network { line, .. } = &res {
            if !line.starts_with(BASE_UNKNOWN_MARK) {
                let why = line.strip_prefix(INFRA_MARK).unwrap_or(line);
                res = run::left_to_landing(&suite.name, why);
            }
        }
    }
    if let Some(note) = credited_note {
        match &mut res {
            SuiteRun::Done { notes, .. } => notes.insert(0, note),
            SuiteRun::Product { feedback, .. } => *feedback = format!("{note}\n{feedback}"),
            _ => {}
        }
    }
    res
}

/// The names a run leaves out, written to `file` in the form of `.mason/run.json`: `skip` for
/// those of `left` in `passed`, `leave` for the rest; and the tests it runs before all others
/// (`first_lines`, `first_report`). Read by `scripts/test-shard.py`. The file appears whole or
/// not at all.
fn write_left_list(
    file: &Path,
    passed: &[String],
    left: &[String],
    first: Option<&FirstSet>,
) -> std::io::Result<()> {
    let passed_set: std::collections::BTreeSet<&String> = passed.iter().collect();
    let leave: Vec<&String> = left.iter().filter(|n| !passed_set.contains(n)).collect();
    let mut list = serde_json::json!({"skip": passed, "leave": leave});
    if let Some(f) = first {
        list["first_lines"] = serde_json::json!(f.lines);
        list["first_report"] = serde_json::json!(f.report);
    }
    let text = list.to_string();
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = file.with_extension("json.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, file)
}

/// A task's own run of a suite that may be left to landing: rather than wait, the step goes on and
/// leaves the suite to landing (decision 4756). A landing batch's run waits as any run does.
fn may_leave_to_landing(who: &Who, suite: &Suite) -> bool {
    who.task.is_some() && suite.may_be_left_to_landing()
}

/// [`run_suite_observed`], and the note of the credit it used, if any (decision 2893).
#[allow(clippy::too_many_arguments)]
fn run_suite_credited(
    who: &Who,
    c_repo: &Path,
    repo_lock: &crate::daemon::RepoLock,
    def: &Definition,
    suite: &Suite,
    cwd: &Path,
    tree: &Tree,
    on_wait: &mut dyn FnMut(Option<String>),
    mut report: Option<&mut crate::batch_red_tests::Report>,
    credited_note: &mut Option<String>,
) -> SuiteRun {
    let d = &who.d;
    // The tree the worktree holds as the run starts, when it holds nothing but what is committed.
    let committed_at_start = who
        .local_passes
        .then(|| crate::greenreuse::committed(cwd))
        .flatten();
    // The test step writes the project's `test` command into its suites before it calls here;
    // a debt run, a ledger rerun and a landing batch did not, and ran `{project_test}` as a
    // command (s271). Writing it in again changes nothing for a suite that has it already.
    let orig_suite = suite;
    let filled;
    let suite = if uses_project_test(suite) {
        let test = d
            .project_id_by_name(&who.project)
            .and_then(|pid| crate::jobs::test_commands(d, def, pid, who.task.map(|(t, _)| t)))
            .map(|t| t.test);
        filled = match with_project_test(suite, test.as_deref()) {
            Ok(s) => s,
            Err(why) => {
                return SuiteRun::Done {
                    outcome: SuiteOutcome::Failed,
                    results: None,
                    notes: vec![format!("{}: {why}", suite.name)],
                }
            }
        };
        &filled
    } else {
        suite
    };
    // A narrowed suite whose `--workspace` would override its `-p` groups is refused, not run
    // once per group over the whole workspace (decision 2062).
    if let Some(why) = workspace_widens_groups(suite) {
        tracing::warn!(suite = %suite.name, "{why}");
        return SuiteRun::Done {
            outcome: SuiteOutcome::Failed,
            results: None,
            notes: vec![why],
        };
    }
    // What an earlier round of this task proved, when nothing since touches the suite (#677).
    let def_hash = suite_def_hash(def, orig_suite);
    let adopted = (!who.fresh)
        .then(|| adopt_earlier_green(who, c_repo, def, orig_suite, tree))
        .flatten();
    // Identical code never tests twice.
    if let Some((executed, _, task)) = (!who.fresh && !evidence::is_ledger_run(&suite.name))
        .then(|| d.store.evidence(&tree.tree, &suite.name).ok().flatten())
        .flatten()
    {
        if let Some(run) = who.run() {
            d.progress_sub(run, &suite.name, None, |s| {
                s.unit.clone_from(&suite.unit);
                s.done = Figure::counted(executed as u64);
                s.total = Figure::expected(executed as u64);
            });
        }
        return SuiteRun::Done {
            outcome: SuiteOutcome::Reused,
            results: None,
            notes: vec![adopted.unwrap_or_else(|| {
                format!(
                    "{}: green for this exact tree already ({executed} {}, from task #{task})",
                    suite.name, suite.unit
                )
            })],
        };
    }
    let signatures: &[Signature] = &def.testing.signatures;
    let known_red_now = crate::knownred::known_at(&d.store, &suite.name, &tree.base);
    // The quarantines alone: what is left out of the run and excused whatever it says. The
    // base-red entries are run, and excused by how they fail ([`ledger_red_tests`]).
    let known: Vec<crate::knownred::Known> = known_red_now
        .iter()
        .filter(|k| k.base_error.is_none())
        .cloned()
        .collect();
    // What a task under judgement was filed to fix: no quarantine or ledger entry excuses it.
    let own_fixes: Vec<String> = if who.trust_base {
        crate::autoquarantine::under_judgement(
            d,
            &who.project,
            &suite.name,
            who.task.map(|(t, _)| t.0),
            c_repo,
            cwd,
        )
    } else {
        vec![]
    };
    let quarantined: Vec<String> = known
        .iter()
        .filter(|_| !who.candidate)
        .map(|k| k.test.clone())
        .filter(|t| !own_fixes.contains(t))
        .collect();
    // With a `skip` template the known-red tests are not run at all.
    let skipped_cmd: Option<String> = suite.skip.as_deref().and_then(|t| {
        (!who.candidate)
            .then(|| crate::knownred::skip_command(t, &quarantined))
            .flatten()
    });
    // Tests already green on this very tree are left out of a landing, debt or ledger run, and a
    // suite whose every test is credited is not run at all (decision 2893).
    let credit = (skipped_cmd.is_none())
        .then(|| {
            let mut known_names: Vec<String> = known.iter().map(|k| k.test.clone()).collect();
            // A ledger rerun runs under `<suite>~ledger`: the ledger's own tests are the
            // known-red names of the suite itself, and no credit ever stands for them.
            if let Some(base) = suite.name.strip_suffix("~ledger") {
                known_names.extend(
                    crate::knownred::known_for(&d.store, base)
                        .into_iter()
                        .map(|k| k.test),
                );
            }
            credit_plan(who, def, suite, &tree.tree, &known_names)
        })
        .flatten();
    if let Some(plan) = &credit {
        *credited_note = Some(plan.note(&suite.name));
        if plan.whole_run.is_some() {
            return SuiteRun::Done {
                outcome: SuiteOutcome::Reused,
                results: None,
                notes: vec![],
            };
        }
    }
    // A landing command without the names left out: the run on this Mac reads them from a file.
    // A run without the known-red tests is the whole suite and leaves nothing else out.
    let left_passed = suite
        .left_by_file
        .as_deref()
        .filter(|_| !suite.left_out.is_empty() && skipped_cmd.is_none());
    // The regression set, for a batch's cargo run through the script that reads the file.
    let first = who.members.first.as_deref().filter(|_| {
        who.task.is_none()
            && suite.name == CARGO_SUITE
            && skipped_cmd.is_none()
            && suite.command.contains("test-shard.py")
    });
    let left_file = (left_passed.is_some() || first.is_some())
        .then(|| {
            let file = who
                .log_dir
                .join(format!("{}-{}.left.json", who.id_prefix, suite.name));
            let left: &[String] = match left_passed {
                Some(_) => &suite.left_out,
                None => &[],
            };
            write_left_list(&file, left_passed.unwrap_or_default(), left, first)
                .map_err(|e| {
                    tracing::warn!(
                        suite = %suite.name,
                        "cannot write {}: {e}; every picked test runs",
                        file.display()
                    )
                })
                .ok()
                .map(|()| file)
        })
        .flatten();
    let run_env: Vec<(String, String)> = {
        let mut e = who.env.clone();
        if let Some(v) = credit.as_ref().and_then(|p| p.skip_env()) {
            e.push((crate::remote::SKIP_TESTS_ENV.into(), v));
        }
        if !suite.left_out.is_empty() {
            e.push((
                crate::remote::LEAVE_TESTS_ENV.into(),
                suite.left_out.join("\n"),
            ));
        }
        if let Some(file) = &left_file {
            e.push((
                crate::remote::RUN_JSON_ENV.into(),
                file.display().to_string(),
            ));
        }
        e
    };
    // A Windows or Linux suite placed on this machine (no GitHub to send it to) would prove
    // nothing about that system.
    let elsewhere = suite
        .runs_on
        .as_deref()
        .is_some_and(|r| crate::remote::foreign_os(r, crate::nodes::host_os()));
    if may_leave_to_landing(who, suite) && elsewhere {
        let task = who.task.map(|(t, _)| t.0);
        if let crate::place::Place::Local { why, .. } =
            crate::place::place_of(d, &who.project, task, suite, "suite")
        {
            return infra_run(&why, why.clone());
        }
    }
    let limit = suite.timeout.unwrap_or(Duration::from_secs(1800));
    let mut attempt = 0u32;
    let mut recovered: Option<Recovered> = None;
    let mut remote_env_fails = 0u32;
    let mut network_reds = 0usize;
    let mut base_unknown_reds = 0usize;
    // Runs repeated because tests starved for a test world; once.
    let mut starved_reruns = 0usize;
    let mut waiting = false;
    let mut env_clock = EnvClock::default();
    // How this run ended, for leaving out a host whose first runs are red (#3877).
    let mut end_note = crate::placetimes::EndNote::new(
        d,
        &who.project,
        crate::nodes::refusal_key(&orig_suite.name, &orig_suite.command),
        !who.candidate && crate::placetimes::is_first_run(&who.id_prefix),
    );
    // The lease whose runner units a run gives back when GitHub fails it, and asks for again at
    // its place in line (#822). It holds what was asked again until this function returns.
    let mut own = who.clone();
    let parked = crate::remote::Grant::borrowed(
        who.cover.giver.clone(),
        who.cover
            .giver
            .as_ref()
            .map(|g| g.held())
            .unwrap_or_default(),
    );
    loop {
        let who = &own;
        who.cut
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&suite.name);
        // A skip may arrive at any time, even before the suite starts.
        let check = who.check(&suite.name);
        match check() {
            Stop::Skipped => {
                if waiting {
                    on_wait(None);
                }
                return SuiteRun::Done {
                    outcome: SuiteOutcome::Skipped,
                    results: None,
                    notes: vec![format!("{}: skipped by force", suite.name)],
                };
            }
            Stop::Gone => return SuiteRun::Gone,
            Stop::No => {}
        }
        if waiting && may_leave_to_landing(who, suite) {
            on_wait(None);
            let why = "the run failed outside the code";
            return infra_run(why, why.to_string());
        }
        // A bounded wait: the environment did not come back in `env_wait`.
        if waiting {
            env_clock.start(now_ms());
            if env_clock.over(now_ms(), d.cfg.env_wait) {
                on_wait(None);
                let why = format!(
                    "the environment did not come back in {} s",
                    d.cfg.env_wait.as_secs()
                );
                tracing::warn!(suite = %suite.name, %why, "environmental wait over: no result");
                return infra_run(&why, why.clone());
            }
        }
        let environmental = |why: String,
                             advice: String,
                             on_wait: &mut dyn FnMut(Option<String>)| {
            tracing::warn!(suite = %suite.name, %why, "environmental failure: waiting, charged to no task");
            on_wait(Some(format!(
                "environment problem, not the task's fault: {why}{}; retrying",
                if advice.is_empty() {
                    String::new()
                } else {
                    format!(" ({advice})")
                }
            )));
        };
        // A device environment leases one particular device for this attempt.
        let dev: Option<Dev> = match def.testing.environment(&suite.env).and_then(|e| {
            crate::targets::kind_of_env(e).map(|k| (k, crate::targets::filter_of_env(e)))
        }) {
            Some((kind, filter)) => {
                let label = format!("#{} {}", who.task.map_or(0, |t| t.0 .0), suite.name);
                match d.targets.lease(kind, &filter, &label) {
                    Some(l) => Some(Dev {
                        id: l.id.clone(),
                        _lease: l,
                    }),
                    None => {
                        environmental(
                            format!(
                                "no free {} ({}) is available right now",
                                kind.noun(),
                                kind.capability()
                            ),
                            String::new(),
                            on_wait,
                        );
                        waiting = true;
                        attempt += 1;
                        std::thread::sleep(d.cfg.env_retry);
                        continue;
                    }
                }
            }
            None => None,
        };
        if let Err(why) = env_up(who, def, suite, cwd, dev.as_ref()) {
            env_down(who, def, suite, cwd, dev.as_ref());
            environmental(why, String::new(), on_wait);
            waiting = true;
            attempt += 1;
            std::thread::sleep(d.cfg.env_retry);
            continue;
        }
        // The tests on the runs-alone list run one at a time after the parallel pass (decision
        // 4786). The nightly run keeps them in the parallel pass: its passes take them off.
        let nightly = who.task.is_none() && who.id_prefix.starts_with("full-");
        let alone = (!nightly)
            .then(|| crate::runs_alone::listed(&d.store, &who.project, &suite.name))
            .and_then(|tests| {
                let mut s = suite.clone();
                if let Some(c) = &skipped_cmd {
                    s.command.clone_from(c);
                }
                crate::runs_alone::alone_suite(&s, &tests)
            });
        let run_cmd = crate::jobs::pty_wrap(
            suite.pty,
            &lifecycle::with_device(
                alone
                    .as_ref()
                    .map(|s| s.command.as_str())
                    .or(skipped_cmd.as_deref())
                    .unwrap_or(&suite.command),
                dev_id(dev.as_ref()),
            ),
        );
        // What the command is made of, apart from the skip list: a restart that only moves the
        // skip list does not throw away a run of the same tree that left out no more.
        let want = Wanted::new(
            cwd,
            RunInfo {
                cmd: run_cmd.clone(),
                sel: suite_sel(suite, dev_id(dev.as_ref())),
                // The names in the file are not in the command: an earlier run that left out
                // more of them does not stand for this one.
                skips: if skipped_cmd.is_some() {
                    quarantined.clone()
                } else if left_file.is_some() && left_passed.is_some() {
                    suite.left_out.clone()
                } else {
                    vec![]
                },
            },
            true,
        );
        // The first time round after a restart: find what the earlier job started (#1074).
        let recovered = recovered
            .get_or_insert_with(|| recover_attempts(who, "u", &suite.name, &want, &|_| {}));
        let reattaching = recovered.attach.is_some();
        // Same tree, other command: the attempt is attached to under the command it ran.
        let run_cmd = recovered.old_cmd.take().unwrap_or(run_cmd);
        let id = match recovered.attach.take() {
            Some(id) => id,
            None if attempt == 0 && !recovered.had_any => {
                format!("{}-u-{}", who.id_prefix, suite.name)
            }
            None => format!("{}-u{}-{}", who.id_prefix, now_ms(), suite.name),
        };
        // A host that finished while the daemon was down keeps its results file (#2927).
        if !reattaching {
            if let Some(f) = &suite.results_file {
                remove_results(cwd, f);
            }
        }
        note_attempt(who, "u", &suite.name, &id, &want);
        // A testing step's run that does not end keeps what passed in it ([`keeppass`]).
        let known_names: Vec<String> = known.iter().map(|k| k.test.clone()).collect();
        let step_head = committed_at_start
            .as_ref()
            .filter(|start| start.1 == tree.tree);
        let mut keep = step_head.zip(who.task).and_then(|((head, t), (task, _))| {
            keep_passes(
                d,
                &who.project,
                def,
                suite,
                &who.env,
                task.0,
                t,
                Some(head),
                cwd,
                &known_names,
                &id,
                false,
            )
        });
        // A whole-suite run with no skips can go on after a lost host from what finished (#621).
        // A run with a second pass cannot go on from its finished executables: theirs may be
        // still to run.
        let resume = if skipped_cmd.is_none()
            && alone.is_none()
            && suite.results_file.is_none()
            && !suite.pty
        {
            crate::resume::template(suite)
        } else {
            None
        };
        let hosted_from = now_ms();
        // Only this run's queue time is taken from the wait.
        crate::remote::take_queued_ms();
        let ran = match run_hosted_resuming(
            d,
            &who.project,
            &id,
            &run_cmd,
            cwd,
            limit,
            &who.log_dir,
            check,
            who.run(),
            Some(alone.as_ref().unwrap_or(suite)),
            who.thresholds(),
            run_env.clone(),
            resume.as_deref(),
            who.place(suite),
            &who.cover,
            who.task.is_none().then_some(&who.id_prefix),
        ) {
            Ok(r) => r,
            Err(e) if host_error(d.is_shutting_down(), &e) == HostErr::Gone => {
                env_down(who, def, suite, cwd, dev.as_ref());
                return SuiteRun::Gone;
            }
            Err(e)
                if may_leave_to_landing(who, suite)
                    && (crate::remote::awaits_approval(&e).is_some()
                        || crate::remote::environmental(&e).is_some()) =>
            {
                env_down(who, def, suite, cwd, dev.as_ref());
                note_phase(who, &suite.name, "wait", hosted_from, now_ms(), None);
                let why = crate::remote::awaits_approval(&e)
                    .or_else(|| crate::remote::environmental(&e))
                    .unwrap_or_default();
                return infra_run(why, why.to_string());
            }
            Err(e) if crate::remote::awaits_approval(&e).is_some() => {
                // Not an outage (#4255): no limit, no round, and nothing held meanwhile.
                env_down(who, def, suite, cwd, dev.as_ref());
                drop(dev);
                if waiting {
                    on_wait(None);
                    waiting = false;
                }
                env_clock = EnvClock::default();
                remote_env_fails = 0;
                parked.give(&parked.units());
                let why = crate::remote::awaits_approval(&e).unwrap_or_default();
                let waited = await_workflow_approval(who, suite, why);
                note_phase(who, &suite.name, "wait", hosted_from, now_ms(), None);
                if !waited {
                    return SuiteRun::Gone;
                }
                // The units the approved run's place takes, at its place in line.
                let units = requeue_units(d, who, suite, &run_cmd);
                let check = who.check(&suite.name);
                let stop = || match check() {
                    Stop::No => None,
                    Stop::Skipped => Some(crate::remote::StopWhy::Skipped),
                    Stop::Gone => Some(crate::remote::StopWhy::Gone),
                };
                if parked.ask_again(units, &stop) {
                    own.cover.giver = parked.giver();
                }
                continue;
            }
            Err(e) if crate::remote::environmental(&e).is_some() => {
                note_phase(who, &suite.name, "wait", hosted_from, now_ms(), None);
                // No runner, or GitHub is down: a wait charged to no task, as a missing device is.
                env_down(who, def, suite, cwd, dev.as_ref());
                environmental(
                    crate::remote::environmental(&e)
                        .unwrap_or_default()
                        .to_string(),
                    String::new(),
                    on_wait,
                );
                waiting = true;
                attempt += 1;
                // The run keeps its place in line and holds nothing while it waits. A runner
                // that fails the same way again and again is not helped by trying at once:
                // from the second failure in a row, wait twice as long each time (#822).
                remote_env_fails += 1;
                let units = requeue_units(d, who, suite, &run_cmd);
                let check = who.check(&suite.name);
                let stop = || match check() {
                    Stop::No => None,
                    Stop::Skipped => Some(crate::remote::StopWhy::Skipped),
                    Stop::Gone => Some(crate::remote::StopWhy::Gone),
                };
                // Once it is asked for again the step only waits in line: the environment's wait
                // text ends, and the queue's own is shown as for a first request (#3847).
                let queue_on = who.task.map(|(t, _)| t).zip(who.run());
                let mut queued = queue_on.map(|(task, step)| {
                    crate::stepwait::Waiting::new(d, task, step, Some(&suite.name))
                });
                if crate::remote::wait_again_noting(
                    &crate::remote::SystemClock,
                    d.cfg.env_retry,
                    &parked,
                    units,
                    remote_env_fails,
                    &stop,
                    &mut |text| match text {
                        None => on_wait(None),
                        Some(text) => {
                            if let Some(q) = queued.as_mut().filter(|q| !q.is_open()) {
                                q.say(
                                    format!("waiting for gha: {text}"),
                                    Some(mason_scheduler::GHA.to_string()),
                                );
                            }
                        }
                    },
                ) {
                    own.cover.giver = parked.giver();
                }
                drop(queued);
                env_clock.queued(crate::remote::take_queued_ms());
                // Told to stop while it waited: the top of the loop says which.
                continue;
            }
            Err(e) => {
                // The host lost twice, no host to spawn, a lease error, an unreadable log:
                // nothing was proven about the change, so no red round (#2927).
                env_down(who, def, suite, cwd, dev.as_ref());
                if waiting {
                    on_wait(None);
                }
                return infra_run(&e, format!("`{}` could not run: {e}", suite.name));
            }
        };
        remote_env_fails = 0;
        if waiting {
            on_wait(None);
            waiting = false;
            env_clock = EnvClock::default();
        }
        {
            // The time before the command ran is waiting (for a runner, a pickup); the rest is
            // the run. The first phase of a fail-first round has its own name (#1587).
            let end = now_ms();
            let began = end
                .saturating_sub(ran.ran_ms.unwrap_or(end.saturating_sub(hosted_from)))
                .max(hosted_from);
            note_phase(who, &suite.name, "wait", hosted_from, began, None);
            if who.task.is_none() {
                let facts = ran.step.as_ref();
                crate::batch_suite::run_segments(
                    &d.store,
                    &who.id_prefix,
                    &suite.name,
                    end.saturating_sub(began),
                    facts.and_then(|s| s.run_s),
                    facts.and_then(|s| s.total_s),
                    ran.ran_on.as_deref().unwrap_or("ran on this Mac"),
                );
            }
            note_phase(
                who,
                &suite.name,
                "run",
                began,
                end,
                runner_counts(who, suite),
            );
        }
        let ran = Ran {
            narrowed: suite.narrowed || ran.resumed.is_some(),
            ..ran
        };
        record_time(who, &suite.name, "run", &ran);
        match ran.stop {
            Stop::Skipped => {
                env_down(who, def, suite, cwd, dev.as_ref());
                if waiting {
                    on_wait(None);
                }
                return SuiteRun::Done {
                    outcome: SuiteOutcome::Skipped,
                    results: None,
                    notes: vec![format!("{}: skipped by force while it ran", suite.name)],
                };
            }
            Stop::Gone => {
                env_down(who, def, suite, cwd, dev.as_ref());
                return SuiteRun::Gone;
            }
            Stop::No => {}
        }
        let j = judge_ran_with(suite, &ran, cwd, who.plugin_parser(suite).as_deref());
        if who.task.is_none() && suite.narrowed && run_finished(&ran) {
            crate::batch_suite::counted(&d.store, &who.id_prefix, &suite.name, cwd, &j.results);
        }
        if who.task.is_none() {
            let word = match &j.verdict {
                Verdict::Green => "green",
                Verdict::Red { .. } => "red",
                _ => "vacuous",
            };
            crate::batch_suite::verdict(&d.store, &who.id_prefix, &suite.name, word);
            // A rerun of what failed here goes to this host (#3876).
            if !matches!(j.verdict, Verdict::Green) {
                if let Some(b) = crate::batch_home::batch_of(&who.id_prefix) {
                    let host = run::host_of_run(d, &ran);
                    crate::batch_suite::set_red_host(&d.store, b, &suite.name, &host);
                }
            }
        }
        if let Some(report) = report.as_deref_mut() {
            report_passes(report, suite, &j.results);
        }
        // Read before this run's times are recorded: a test with no time yet is never a
        // warning.
        let warnable = match &j.verdict {
            Verdict::Red { failures, .. } => {
                crate::test_groups::warn_names(d, &who.project, &suite.name, failures)
            }
            _ => Default::default(),
        };
        record_test_times(who, &suite.name, &ran.host, &j.results);
        // How long each exit script took in a landing or post-land run, for the next fit.
        if who.task.is_none() && is_exit_runner(suite) {
            crate::exitcov::record_exit_times(&d.cfg.landing_dir(), &who.project, &j.output);
        }
        // A run of a develop commit's own tree counts for the rolling full test (#3750).
        if who.task.is_none() && !who.candidate {
            crate::rolling::record_run(
                d,
                &who.project,
                suite,
                c_repo,
                (&tree.tree, &tree.base),
                &ran.host,
                &j.results,
                &j.output,
            );
        }
        // Every test of a run the daemon ran itself from a snapshot is evidence for the tree,
        // whatever the run covered (decision 2864).
        {
            let whole_run =
                !suite.narrowed && suite.selected_tests.is_empty() && skipped_cmd.is_none();
            record_evidence(
                who,
                def,
                suite,
                tree,
                &ran,
                &j,
                &known_names,
                &id,
                whole_run,
            );
            // A run on this Mac used the worktree itself: its passes are this tree's only if it
            // held exactly the committed files when the run started and when it ended.
            if let Some(start) = committed_at_start.as_ref().filter(|start| {
                ran.ran_on.is_none()
                    && start.1 == tree.tree
                    && crate::greenreuse::committed(cwd).as_ref() == Some(start)
            }) {
                record_local_passes(
                    &who.d.store,
                    &who.project,
                    def,
                    suite,
                    &who.env,
                    who.task.map_or(0, |t| t.0 .0),
                    &start.1,
                    &ran,
                    &j,
                    &known_names,
                );
            }
        }
        if let (true, Some((task, _))) = (who.local_passes, who.task) {
            if run_finished(&ran) {
                if let Some(keep) = keep.as_mut() {
                    keep.done();
                }
                let fails = j.results.failed_names();
                keeppass::note_tree(&d.cfg.task_dir(task.0), &tree.tree, &fails);
            } else if ran.ran_on.is_some() {
                // A snapshot elsewhere: no journal here, and no worktree to check.
                if let Some(keep) = keep.as_mut() {
                    keep.done();
                }
                keeppass::record_cut_output(
                    &d.store,
                    &who.project,
                    def,
                    suite,
                    &who.env,
                    task.0,
                    &tree.tree,
                    &j.output,
                    &known_names,
                );
                keeppass::note_tree(&d.cfg.task_dir(task.0), &tree.tree, &[]);
            }
        }
        drop(keep);
        record_target_times(who, &suite.name, &j.output);
        record_target_counts(who, &suite.name, &j.output);
        let out = |extra: &str| {
            format!(
                "{extra}{}Last output of `{}`:\n{}",
                ran.stacks.as_deref().unwrap_or_default(),
                suite.name,
                tail(&j.output, 40)
            )
        };
        // Every failure is a warning: known before any rerun or base run is spent on it.
        let early = match &j.verdict {
            Verdict::Red { failures, why, .. }
                if network_failed_run(&ran, &j.output).is_none()
                    && !all_failures_missing_helper(&j.output, failures)
                    && in_place_marks(&j.output).0.is_empty() =>
            {
                warned_reds(
                    suite,
                    &ran,
                    &j.output,
                    signatures,
                    (why, failures),
                    failures,
                    (&quarantined, &own_fixes),
                    &warnable,
                )
            }
            _ => None,
        };
        // The batch's record of the run says `warn`, not `red`.
        if early.is_some() && who.task.is_none() {
            crate::batch_suite::verdict(&d.store, &who.id_prefix, &suite.name, "warn");
        }
        {
            use crate::placetimes::End;
            match &j.verdict {
                Verdict::Green if !in_place_marks(&j.output).0.is_empty() => {
                    end_note.judged(&ran.host, End::Rerun)
                }
                Verdict::Green => end_note.judged(&ran.host, End::Green),
                Verdict::Red { .. } if early.is_none() => end_note.judged(&ran.host, End::Red),
                Verdict::Red { .. } => {}
                Verdict::Vacuous { .. } => {}
            }
        }
        let result = match &j.verdict {
            Verdict::Green if skipped_cmd.is_some() => {
                // Not the whole suite's green: no proof is recorded for the tree, and no
                // `suite_green` for the base. A whole, unnarrowed run at a base is recorded
                // apart, with the tests it skipped (s476).
                if !who.candidate && !suite.narrowed {
                    let _ = d.store.put_suite_skip_green(
                        &who.project,
                        &suite.name,
                        &tree.base,
                        j.results.executed(),
                        &quarantined,
                        now_ms(),
                    );
                }
                SuiteRun::Done {
                    outcome: SuiteOutcome::Proven,
                    results: Some(j.results.clone()),
                    notes: vec![format!(
                        "{}: green, {} tests ran; skipped, known red: {}",
                        suite.name,
                        j.results.executed(),
                        quarantined.join(", ")
                    )],
                }
            }
            Verdict::Green => {
                unrun::take(who, &suite.name);
                // What a green run ran passed: the proof that these names are tests (s253).
                if !who.candidate {
                    let _ = d
                        .store
                        .note_passing(&suite.name, &j.results.names(), now_ms());
                    crate::autoquarantine::count_passes(
                        d,
                        &suite.name,
                        &j.results.names(),
                        now_ms(),
                    );
                    if nightly {
                        crate::runs_alone::count_passes(
                            &d.store,
                            &who.project,
                            &suite.name,
                            &j.results.names(),
                        );
                    }
                }
                // Each target this run built and ran is green on its input key (s707).
                if let Some(plan) = who.reuse.as_ref() {
                    plan.record_green(
                        &d.store,
                        &j.output,
                        &tree.tree,
                        who.task.map_or(0, |t| t.0 .0),
                        now_ms(),
                    );
                }
                // A run with deferred scripts is recorded only once they are settled (#1582).
                if !has_deferred(&j.results) {
                    record_proof(who, def_hash.as_str(), suite, tree, &j.results);
                }
                SuiteRun::Done {
                    outcome: SuiteOutcome::Proven,
                    results: Some(j.results.clone()),
                    notes: vec![format!(
                        "{}: green, {} tests ran",
                        suite.name,
                        j.results.executed()
                    )],
                }
            }
            Verdict::Vacuous { .. } | Verdict::Red { .. } if ran_none(&j.results, &j.output) => {
                // The runner had no script to run and said so (`NONE`): nothing was selected, so
                // nothing is proven and nothing recorded (#2374).
                SuiteRun::Done {
                    outcome: SuiteOutcome::NotSelected,
                    results: None,
                    notes: vec![format!(
                        "{}: not run, the runner had nothing to run for this change",
                        suite.name
                    )],
                }
            }
            // A landing run its test groups left nothing to execute in: not red, and nothing
            // wider is run for it. The test step says its own (`run.rs`).
            Verdict::Vacuous { .. }
                if who.task.is_none()
                    && !suite.left_out.is_empty()
                    && j.results.executed() == 0 =>
            {
                SuiteRun::Done {
                    outcome: SuiteOutcome::NotSelected,
                    results: None,
                    notes: vec![format!("{}: nothing in this step's groups ran", suite.name)],
                }
            }
            Verdict::Vacuous { .. } if only_credited(&j.results) => {
                // Every pass was answered from elsewhere: listed, not counted, and no new proof.
                SuiteRun::Done {
                    outcome: SuiteOutcome::Reused,
                    results: Some(j.results.clone()),
                    notes: vec![format!(
                        "{}: no test ran here; {} pass(es) credited from {}",
                        suite.name,
                        j.results.credited(),
                        credit_sources(&j.results)
                    )],
                }
            }
            Verdict::Vacuous { .. } if starved_reruns == 0 && !j.results.starved.is_empty() => {
                // Tests that only waited out their patience for a test world did not run: not a
                // red. Run the suite once more; the test that hung holding a world is a failed
                // case of its own, so it is not here.
                starved_reruns += 1;
                let note = j.results.starved_note().unwrap_or_default();
                tracing::warn!(suite = %suite.name, %note, "tests starved for a world: running it again");
                if let Some(run) = who.run() {
                    d.progress_report(run, |p, now| {
                        p.set_message(&format!("{}: {note}", suite.name), now)
                    });
                }
                attempt += 1;
                continue;
            }
            Verdict::Vacuous { executed, needed } => {
                // The machine's fault takes precedence even here.
                if let RedClass::Environmental { signature, advice } = classify(&Inputs {
                    failing: &[],
                    output: &j.output,
                    signatures,
                    rerun_failing: None,
                    baseline_failing: None,
                    failing_errors: &[],
                    quarantined: &[],
                    own_selected: &[],
                    finished: run_finished(&ran),
                }) {
                    env_down(who, def, suite, cwd, dev.as_ref());
                    environmental(format!("matches `{signature}`"), advice, on_wait);
                    waiting = true;
                    attempt += 1;
                    std::thread::sleep(d.cfg.env_retry);
                    continue;
                }
                SuiteRun::Product {
                    feedback: out(&match j.results.starved_note() {
                        Some(note) => format!(
                            "`{}` proved nothing: {note}, and a second run starved again. The test holding the world is the failure to fix, not the starved tests.\n",
                            suite.name
                        ),
                        None => format!(
                            "`{}` proved nothing: {executed} test(s) ran and at least {needed} must. A run that executes no tests is not a pass; make the suite run the tests (or fix what stopped it).\n",
                            suite.name
                        ),
                    }),
                    red: Some((RedKind::Vacuous, String::new())),
                    failing: vec![],
                }
            }
            // A split run cut between shards with nothing failed is no result, never the
            // task's red (#3848).
            Verdict::Red { failures, why, .. }
                if why == RAN_OUT_OF_TIME
                    && failures.is_empty()
                    && crate::node_split::only_time_ran_out(&j.output) =>
            {
                SuiteRun::Network {
                    line: format!(
                        "{INFRA_MARK}the time ran out between shards before any test failed"
                    ),
                    feedback: out(""),
                }
            }
            Verdict::Red { failures, .. } if early.is_some() => {
                let names = early.clone().unwrap_or_default();
                // The target is still not reused on these inputs (s707).
                if let Some(plan) = &who.reuse {
                    plan.record_red(
                        &d.store,
                        &j.output,
                        &tree.tree,
                        who.task.map_or(0, |t| t.0 .0),
                        now_ms(),
                    );
                }
                if let Some(report) = report.as_deref_mut() {
                    for (name, error) in failure_errors(&j.results, &j.output, failures) {
                        let mut test = reported_red(suite, &name, &id, &ran, &j.output, &error);
                        test.outcome = if names.contains(&name) {
                            "warned"
                        } else {
                            "excused"
                        }
                        .into();
                        report.reds.push(test);
                    }
                }
                let set_aside: Vec<&str> = failures
                    .iter()
                    .filter(|t| quarantined.contains(t))
                    .map(String::as_str)
                    .collect();
                let quarantine_note = (!set_aside.is_empty()).then(|| {
                    format!(
                        "{}: excused, quarantined: {}",
                        suite.name,
                        set_aside.join(", ")
                    )
                });
                warned_run(
                    suite,
                    &j.results,
                    &names,
                    quarantine_note.into_iter().collect(),
                )
            }
            Verdict::Red {
                failures,
                why,
                unexplained,
            } => {
                // A run cut off whole is handled by its own rules; this is for one that ended
                // by itself with a part of it lost (#3979).
                let unexplained: &[String] = if run_finished(&ran) { unexplained } else { &[] };
                // The network was not there: whatever "failed" says nothing about the change or
                // the base, so nothing is rerun, excused, recorded as known red or filed. This
                // holds when scripts are named failing (an exit-scripts run that could not
                // start them) and for results handed in after the outage (decision 2461).
                if let Some(line) = network_failed_run(&ran, &j.output) {
                    end_note.void();
                    env_down(who, def, suite, cwd, dev.as_ref());
                    if network_again(who, &suite.name, &mut network_reds, &line) {
                        attempt += 1;
                        continue;
                    }
                    if waiting {
                        on_wait(None);
                    }
                    return SuiteRun::Network {
                        line,
                        feedback: out(""),
                    };
                }
                // Every failure is the missing-helper panic: a helper binary was not there (in the
                // prebuilt pack, or not built here), so no test ran for real. No rerun, no base
                // check, not charged to the task (#3327).
                if all_failures_missing_helper(&j.output, failures) {
                    end_note.void();
                    env_down(who, def, suite, cwd, dev.as_ref());
                    let why = missing_helper_reason(&j.output);
                    return infra_run(
                        &why,
                        format!(
                            "`{}`: every failed test panicked because a helper binary was missing: {why}; no result.\n",
                            suite.name
                        ),
                    );
                }
                // A red target is never reused on these inputs, even if a rerun is green (s707).
                if let Some(plan) = &who.reuse {
                    plan.record_red(
                        &d.store,
                        &j.output,
                        &tree.tree,
                        who.task.map_or(0, |t| t.0 .0),
                        now_ms(),
                    );
                }
                // A landing batch's run stops at the boundary for a waiting update (s705, s739):
                // the immediate rerun is one more run, so it is left to the next batch.
                let yielding = who.task.is_none()
                    && d.project_id_by_name(&who.project)
                        .map_or_else(|| d.landing.draining(), |p| d.landing.holds_batch_work(p));
                // Cases the parser adds itself are no tests: they are judged from this run, never
                // sent to the rerun or the base.
                let selectable: Vec<String> = failures
                    .iter()
                    .filter(|f| !is_synthetic_case(f))
                    .cloned()
                    .collect();
                let mut none_selected = false;
                let mut in_place_passed: Vec<String> = vec![];
                // The hangs whose test passed the rerun (#4144).
                let mut hangs_passed: Vec<String> = vec![];
                // The rerun's host and OS against the run that showed the red (#3876).
                let mut rerun_system = None;
                // The host of the run that failed, and what the last round could not confirm.
                let first_host = run::host_of_run(d, &ran);
                let first_log = who.log_dir.join(format!("{id}.log"));
                let unconfirmed = if failures.is_empty() || yielding {
                    vec![]
                } else {
                    unrun::take(who, &suite.name)
                };
                let mut confirmed_note = String::new();
                // What the known-red ledger holds for this suite, unexpired and failing the way
                // it did at the base: red on develop already, so a landing batch is not blamed for it and need not prove it
                // again (a batch red only on these used to be split anyway). A trusted run
                // (task step or landing) neither reruns these nor runs them at the base: some
                // fail only after a 900 s timeout, and each used to cost three runs. One whose
                // first error differs from the ledger's is not matched, so it is rerun and
                // judged as before (decision 2939).
                let errors = failure_errors(&j.results, &j.output, failures);
                // A fix task's own ledger tests are never excused by the ledger: they are rerun
                // and judged as before, or a fix that fixed nothing would land.
                let ledger_skip: Vec<String> = quarantined
                    .iter()
                    .chain(own_fixes.iter())
                    .cloned()
                    .collect();
                let ledger_early: Vec<String> = if who.trust_base && !yielding {
                    let passed_in_place = in_place_marks(&j.output).0;
                    let candidates: Vec<String> = selectable
                        .iter()
                        .filter(|t| !passed_in_place.contains(t))
                        .cloned()
                        .collect();
                    ledger_red_tests(d, &suite.name, &candidates, &errors, &ledger_skip, now_ms())
                } else {
                    vec![]
                };
                let rerun_names: Vec<String> = selectable
                    .iter()
                    .filter(|t| !ledger_early.contains(t))
                    .cloned()
                    .collect();
                let rerun = if failures.is_empty() || yielding || rerun_names.is_empty() {
                    None
                } else {
                    let from = now_ms();
                    // A sharded cargo run already ran its failed tests again where it was built:
                    // only the names it did not mark go to a new job (decision 2754).
                    let mut passes = vec![];
                    let (r, passed_here) = rerun_with_marks(&j.output, &rerun_names, |names| {
                        unrun::rerun_or_back(
                            who,
                            &first_host,
                            suite,
                            cwd,
                            names,
                            attempt,
                            dev.as_ref(),
                            &mut passes,
                        )
                    });
                    passes.extend(passed_here.iter().cloned());
                    in_place_passed = passed_here;
                    rerun_system = run::rerun_system(who, &suite.name, from);
                    note_phase(who, &suite.name, "rerun", from, now_ms(), None);
                    match r {
                        Rerun::Ran(mut v) => {
                            hangs_passed = run::hangs_cleared(failures, &rerun_names, &passes, &v);
                            v.extend(failures.iter().filter(|f| is_synthetic_case(f)).cloned());
                            // The ledger's reds were not rerun: they still fail.
                            v.extend(ledger_early.iter().cloned());
                            Some(v)
                        }
                        Rerun::Unclear => None,
                        Rerun::NoneSelected => {
                            none_selected = true;
                            None
                        }
                        Rerun::Gone => {
                            env_down(who, def, suite, cwd, dev.as_ref());
                            return SuiteRun::Gone;
                        }
                        // The rerun did not run: the failures are not persistent for it, and
                        // the round is no result, not a red charged to the change (#2927),
                        // unless the last round failed the same tests: that is the
                        // confirmation the rerun would have given (#3849).
                        Rerun::Infra(why) => {
                            let names: Vec<String> = rerun_names
                                .iter()
                                .filter(|t| !in_place_passed.contains(t))
                                .cloned()
                                .collect();
                            if unrun::confirms(&unconfirmed, &names) {
                                confirmed_note = format!(
                                    " The rerun could not run ({why}), and {} failed in this round and the one before: that is taken as confirmation (first run's log: {}).",
                                    unrun::named(&names),
                                    first_log.display()
                                );
                                let mut v = names;
                                v.extend(failures.iter().filter(|f| is_synthetic_case(f)).cloned());
                                v.extend(ledger_early.iter().cloned());
                                Some(v)
                            } else {
                                env_down(who, def, suite, cwd, dev.as_ref());
                                return unrun::no_result(
                                    who,
                                    &suite.name,
                                    &names,
                                    &first_log,
                                    &j.output,
                                    &why,
                                );
                            }
                        }
                    }
                };
                // A script that had never run and failed in the rerun carries that run's line from
                // here on: it is its first failure, so the ledger, the base and the step's red
                // rounds judge it as one, not as a script still unrun (s901866).
                let first_ran: Vec<String> = match &rerun {
                    Some(again) if run::first_result_counts(suite) => failures
                        .iter()
                        .filter(|f| !crate::exhausted::ran(f))
                        .map(|f| run::real_name(f, again))
                        .filter(|f| crate::exhausted::ran(f))
                        .collect(),
                    _ => vec![],
                };
                let relabelled: Vec<String> = failures
                    .iter()
                    .map(|f| match &rerun {
                        Some(again) if run::first_result_counts(suite) => run::real_name(f, again),
                        _ => f.clone(),
                    })
                    .collect();
                let failures = &relabelled;
                let mut errors = errors;
                errors.extend(first_ran.iter().map(|f| (f.clone(), String::new())));
                // A failing test of the change's own that passed the one rerun is run again
                // `OWN_RERUNS` times: it is flaky only if it passed them all, else it is the
                // change's (#2390). A landing batch, a debt and a base run have no own files.
                let own_failing: Vec<String> = if who.own_files.is_empty() || rerun.is_none() {
                    vec![]
                } else {
                    let base_names = d
                        .store
                        .baseline(&tree.base, &suite.name)
                        .ok()
                        .flatten()
                        .map(|b| b.1);
                    if is_exit_runner(suite) {
                        gates::own_failing_scripts(failures, &who.own_files, base_names.as_deref())
                    } else {
                        gates::own_failing(failures, &who.own_files, base_names.as_deref())
                    }
                };
                let mut own_selected: Vec<String> = vec![];
                let mut own_note = confirmed_note;
                {
                    let own_passed = own_passed_rerun(&own_failing, rerun.as_deref());
                    if !own_passed.is_empty() {
                        let mut failed = vec![0usize; own_passed.len()];
                        // The reruns each was in: one that failed is settled and left out.
                        let mut asked = vec![0usize; own_passed.len()];
                        let mut done = 0usize;
                        for k in 0..gates::OWN_RERUNS {
                            let owed: Vec<String> = own_passed
                                .iter()
                                .zip(&failed)
                                .filter(|(_, f)| **f == 0)
                                .map(|(t, _)| t.clone())
                                .collect();
                            let from = now_ms();
                            let r = unrun::rerun_or_back(
                                who,
                                &first_host,
                                suite,
                                cwd,
                                &owed,
                                attempt + 1 + k as u32,
                                dev.as_ref(),
                                &mut vec![],
                            );
                            note_phase(who, &suite.name, "rerun", from, now_ms(), None);
                            let still = match r {
                                Rerun::Ran(v) => v,
                                Rerun::Unclear | Rerun::NoneSelected => break,
                                Rerun::Gone => {
                                    env_down(who, def, suite, cwd, dev.as_ref());
                                    return SuiteRun::Gone;
                                }
                                // Failed the same way last round: the change's own (#3849).
                                Rerun::Infra(_) if unrun::confirms(&unconfirmed, &own_passed) => {
                                    break
                                }
                                Rerun::Infra(why) => {
                                    env_down(who, def, suite, cwd, dev.as_ref());
                                    return unrun::no_result(
                                        who,
                                        &suite.name,
                                        &own_passed,
                                        &first_log,
                                        &j.output,
                                        &why,
                                    );
                                }
                            };
                            done += 1;
                            for (i, t) in own_passed.iter().enumerate() {
                                if !owed.contains(t) {
                                    continue;
                                }
                                asked[i] += 1;
                                // By id for a script: its line may be worded differently.
                                if still.contains(t) {
                                    failed[i] += 1;
                                }
                            }
                            if failed.iter().all(|f| *f > 0) {
                                break;
                            }
                        }
                        for (i, t) in own_passed.iter().enumerate() {
                            if failed[i] > 0 || done < gates::OWN_RERUNS {
                                own_selected.push(t.clone());
                                own_note.push_str(&format!(
                                    " `{t}` is this change's own test: it failed, passed one rerun, then failed {} of {} further reruns (it counts as flaky only if it passes {} in a row).",
                                    failed[i],
                                    asked[i],
                                    gates::OWN_RERUNS
                                ));
                            }
                        }
                    }
                }
                // A hang takes the verdict of its test: here, after the change's own tests
                // were repeated.
                let rerun =
                    rerun.map(|v| run::without_cleared_hangs(v, &hangs_passed, &own_selected));
                // Every failing name is one no runner can select: running the suite again would
                // end the same way. End it red with a note (not a base red, not flaky, not the
                // machine's), after asking develop once for a name the rerun found nothing for.
                if !failures.is_empty() && !yielding && (selectable.is_empty() || none_selected) {
                    let at_base = match (suite.rerun.as_deref(), who.trust_base, none_selected) {
                        (Some(tpl), true, true) => failing_at_base(
                            who,
                            c_repo,
                            def,
                            suite,
                            &tree.base,
                            repo_lock,
                            dev.as_ref(),
                            tpl,
                            &rerun_names,
                        ),
                        _ => AtBase::NoneSelected,
                    };
                    if matches!(at_base, AtBase::NoneSelected) {
                        env_down(who, def, suite, cwd, dev.as_ref());
                        if waiting {
                            on_wait(None);
                        }
                        let note = not_selectable_note(&suite.name, failures, &j.output);
                        return SuiteRun::Product {
                            feedback: out(&note),
                            red: None,
                            failing: failures.to_vec(),
                        };
                    }
                }
                // Baseline only when something still fails after a rerun.
                let persistent: Vec<String> = match &rerun {
                    Some(again) => failures
                        .iter()
                        .filter(|f| again.contains(f))
                        .cloned()
                        .collect(),
                    None => failures.clone(),
                };
                let ledger_red: Vec<String> = if who.trust_base {
                    ledger_red_tests(d, &suite.name, &persistent, &errors, &ledger_skip, now_ms())
                } else {
                    vec![]
                };
                let ledger_note = ledger_excused_note(d, &suite.name, &ledger_red);
                // A quarantined test that still fails after the rerun may be red at the base:
                // its fix did not hold (s3748), or it no longer just flakes (decision 4575).
                if let (true, false, true, Some(tpl)) = (
                    who.trust_base,
                    yielding,
                    rerun.is_some(),
                    suite.rerun.as_deref(),
                ) {
                    let held: Vec<String> = persistent
                        .iter()
                        .filter(|t| quarantined.contains(t))
                        .cloned()
                        .collect();
                    held_at_base(
                        who,
                        c_repo,
                        def,
                        suite,
                        &tree.base,
                        repo_lock,
                        dev.as_ref(),
                        tpl,
                        &held,
                    );
                }
                // A known-red failure needs no base run: the ledger already excuses it.
                let unexcused = persistent
                    .iter()
                    .any(|t| !quarantined.contains(t) && !ledger_red.contains(t));
                let mut reuse_note: Option<String> = None;
                let mut unknown_at_base: Vec<String> = vec![];
                // Red exit scripts the run at the base did not run (#4311).
                let mut unchecked_at_base: Vec<String> = vec![];
                // A whole-suite baseline already known for this base is used as is.
                let cached = !suite.narrowed
                    && d.store
                        .baseline(&tree.base, &suite.name)
                        .ok()
                        .flatten()
                        .is_some_and(|(failing, _)| {
                            // A whole-suite baseline may come from another host than the one
                            // this red ran on (a test red only on Apple silicon is green on
                            // a runner). A landing batch whose rerun can name tests checks the
                            // ones the baseline does not show red, by name, instead.
                            !(who.task.is_none()
                                && suite.rerun.is_some()
                                && persistent.iter().any(|t| {
                                    !quarantined.contains(t)
                                        && !ledger_red.contains(t)
                                        && !failing.contains(t)
                                }))
                        });
                let mut base_ran_on: Option<String> = None;
                let mut seen_at_base: Option<SeenAtBase> = None;
                let base = if persistent.is_empty() || !unexcused || !who.trust_base {
                    None
                } else if suite.rerun.is_none() && is_exit_runner(suite) {
                    // The red scripts by id, on the host that showed them: never the runner's
                    // selection at the base, nor a baseline of one (#4311).
                    let ask: Vec<String> = persistent
                        .iter()
                        .filter(|t| {
                            !quarantined.contains(t)
                                && !ledger_red.contains(t)
                                && !is_synthetic_case(t)
                                && crate::exhausted::ran(t)
                        })
                        .cloned()
                        .collect();
                    let at = exit_at_base(
                        who,
                        c_repo,
                        def,
                        suite,
                        &tree.base,
                        repo_lock,
                        dev.as_ref(),
                        &first_host,
                        &ask,
                    );
                    base_ran_on = at.ran_on;
                    unchecked_at_base = at.unchecked;
                    at.failing.map(|f| {
                        f.into_iter()
                            .filter(|(t, _)| !own_fixes.contains(t))
                            .collect()
                    })
                } else if let (Some(tpl), false) = (suite.rerun.as_deref(), cached) {
                    // Only the tests that failed, not the suite (#494).
                    let ask: Vec<String> = base_ask(
                        persistent
                            .iter()
                            .filter(|t| {
                                !quarantined.contains(t)
                                    && !ledger_red.contains(t)
                                    && !is_synthetic_case(t)
                            })
                            .cloned()
                            .collect(),
                    );
                    if ask.is_empty() {
                        None
                    } else {
                        // A ledger entry with no recorded error excuses by name. While the base
                        // is run anyway, run its test too, so the entry learns how it fails.
                        let unrecorded = unrecorded_red(d, &suite.name, &ledger_red, now_ms());
                        let run: Vec<String> = ask.iter().chain(&unrecorded).cloned().collect();
                        match failing_at_base(
                            who,
                            c_repo,
                            def,
                            suite,
                            &tree.base,
                            repo_lock,
                            dev.as_ref(),
                            tpl,
                            &run,
                        ) {
                            AtBase::Failing(f, on, output) => {
                                base_ran_on = on;
                                let mut reds: Vec<(String, String)> = f
                                    .into_iter()
                                    .filter(|(t, _)| !own_fixes.contains(t))
                                    .collect();
                                seen_at_base = Some(SeenAtBase {
                                    reds: reds.clone(),
                                    output,
                                    cmd: base_check_command(tpl, &run),
                                });
                                // The ledger's tests stay excused as their entries say.
                                reds.retain(|(t, _)| !unrecorded.contains(t));
                                Some(reds)
                            }
                            AtBase::Unbuilt(error, output) => {
                                let reds: Vec<(String, String)> = ask
                                    .into_iter()
                                    .filter(|t| !own_fixes.contains(t))
                                    .map(|t| (t, error.clone()))
                                    .collect();
                                seen_at_base = Some(SeenAtBase {
                                    reds: reds.clone(),
                                    output,
                                    cmd: base_check_command(tpl, &run),
                                });
                                Some(reds)
                            }
                            AtBase::Unknown => {
                                unknown_at_base = ask;
                                None
                            }
                            // develop has no test of that name: nothing to excuse them by.
                            AtBase::NoneSelected => None,
                        }
                    }
                } else {
                    baseline_noted(
                        who,
                        c_repo,
                        def,
                        suite,
                        &tree.base,
                        repo_lock,
                        dev.as_ref(),
                        &mut reuse_note,
                        &mut base_ran_on,
                    )
                    .map(|b| {
                        // The fix task's own run is not excused for its tests.
                        b.0.into_iter()
                            .filter(|t| !own_fixes.contains(t))
                            .map(|t| (t, String::new()))
                            .collect::<Vec<(String, String)>>()
                    })
                };
                let checked_base = base.is_some();
                let base = merge_ledger_red(base, &ledger_red, &errors);
                // A script the member adds does not exist at the base, so the base run cannot
                // have run it: that is "absent", not green. What it fails on that is red at the
                // base is not the member's.
                let mut absent: Vec<String> = vec![];
                let mut absent_excused: Vec<String> = vec![];
                let mut absent_note = String::new();
                let base = if who.trust_base && is_exit_runner(suite) {
                    let known = known_red_names(d, def, report.as_deref());
                    let judged = judge_absent_scripts(
                        &persistent,
                        &quarantined,
                        base.as_deref().unwrap_or(&[]),
                        &errors,
                        &j.output,
                        &|id| script_absent_at(c_repo, &tree.base, id),
                        &|n| known.iter().any(|k| k == n),
                    );
                    absent = judged.absent;
                    absent_excused = judged.excused;
                    absent_note = judged.note;
                    if judged.base_add.is_empty() {
                        base
                    } else {
                        let mut b = base.unwrap_or_default();
                        b.extend(judged.base_add);
                        Some(b)
                    }
                } else {
                    base
                };
                let class = classify(&Inputs {
                    failing: failures,
                    output: &j.output,
                    signatures,
                    rerun_failing: rerun.as_deref(),
                    baseline_failing: base.as_deref(),
                    failing_errors: &errors,
                    quarantined: &quarantined,
                    own_selected: &own_selected,
                    // A run cut off never reached most of its tests: what it named as red being
                    // base-red, quarantined or flaky does not make it pass (decision 2437).
                    // Nor does one in which an executable was killed or tests never ran (#3979).
                    finished: run_finished(&ran) && unexplained.is_empty(),
                });
                // What still fails after the rerun and the excuses may be only warnings.
                let warned = match &class {
                    RedClass::Product { tests, .. } => warned_reds(
                        suite,
                        &ran,
                        &j.output,
                        signatures,
                        (why, failures),
                        tests,
                        (&quarantined, &own_fixes),
                        &warnable,
                    ),
                    _ => None,
                };
                if warned.is_some() && who.task.is_none() {
                    crate::batch_suite::verdict(&d.store, &who.id_prefix, &suite.name, "warn");
                }
                // What failed at the base goes into the ledger, with one fix task each.
                let known_red: Vec<String> = match &class {
                    RedClass::Baseline { tests } => tests.clone(),
                    RedClass::Product { excused, .. } => excused
                        .iter()
                        .filter(|t| {
                            base.as_ref()
                                .is_some_and(|b| b.iter().any(|(n, _)| n == *t))
                        })
                        .cloned()
                        .collect(),
                    _ => vec![],
                };
                // A script that is not at the base is no base red of its own: it is not ledgered,
                // and no fix task is filed for it.
                let known_red: Vec<String> = known_red
                    .into_iter()
                    // A `warn` group test never enters the ledger: it would count toward the
                    // limit that freezes landing.
                    .filter(|t| !absent_excused.contains(t) && !warnable.contains(t))
                    .collect();
                if let Some(report) = report.as_deref_mut() {
                    for (name, error) in &errors {
                        if !crate::exhausted::ran(name) {
                            continue;
                        }
                        let mut test = reported_red(suite, name, &id, &ran, &j.output, error);
                        // One that first ran in the rerun was not rerun at all.
                        if let Some(again) = rerun.as_ref().filter(|_| !first_ran.contains(name)) {
                            test.rerun = if again.contains(name) {
                                "reproduced"
                            } else {
                                "passed"
                            }
                            .into();
                            // A name the run marked was retried where it was built.
                            let here = in_place_marks(&j.output);
                            if here.0.contains(name) || here.1.contains(name) {
                                test.rerun_system = "same".into();
                            } else if let Some(system) = rerun_system {
                                test.rerun_system = system.into();
                            }
                        }
                        let flaky = match &class {
                            RedClass::Flaky { tests } | RedClass::Product { flaky: tests, .. } => {
                                tests.contains(name)
                            }
                            _ => false,
                        };
                        if flaky {
                            test.outcome = "flaky".into();
                        } else if warned.as_ref().is_some_and(|w| w.contains(name)) {
                            test.outcome = "warned".into();
                        } else if quarantined.contains(name) {
                            // Excused whether or not the run finished (#3566).
                            test.outcome = "excused".into();
                        } else if known_red.contains(name) {
                            test.base = "red".into();
                            test.outcome = "excused".into();
                        } else if absent.contains(name) {
                            test.base = "absent".into();
                            if absent_excused.contains(name) {
                                test.outcome = "excused".into();
                            }
                        } else if checked_base
                            && !unchecked_at_base.contains(name)
                            && persistent.contains(name)
                            && !quarantined.contains(name)
                        {
                            test.base = if base
                                .as_ref()
                                .is_some_and(|b| b.iter().any(|(t, _)| t == name))
                            {
                                "red_different"
                            } else {
                                "green"
                            }
                            .into();
                        }
                        report.reds.push(test);
                    }
                }
                let fixes = record_known_red(
                    who,
                    suite,
                    &tree.base,
                    &known_red,
                    &j.output,
                    ran.ran_on.as_deref(),
                    base_ran_on.as_deref(),
                    &errors,
                    seen_at_base.as_ref(),
                );
                let fixes = format!("{fixes}{absent_note}{ledger_note}");
                // The quarantined tests that failed, and where each one's fix is tracked.
                let set_aside: Vec<&crate::knownred::Known> = known
                    .iter()
                    .filter(|k| quarantined.contains(&k.test) && failures.contains(&k.test))
                    .collect();
                let tracked: Vec<String> = set_aside
                    .iter()
                    .filter_map(|k| Some(format!("{} ({})", k.test, k.fix.as_ref()?)))
                    .collect();
                let fix_note = (!tracked.is_empty())
                    .then(|| format!("{}: known red fixes: {}", suite.name, tracked.join(" ")));
                // Said after another excuse, so a reader of the notes still sees every test set
                // aside by a quarantine.
                let quarantine_note = (!set_aside.is_empty()).then(|| {
                    format!(
                        "{}: excused, quarantined: {}",
                        suite.name,
                        set_aside
                            .iter()
                            .map(|k| k.test.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                });
                match class {
                    RedClass::Environmental { signature, advice } => {
                        end_note.void();
                        env_down(who, def, suite, cwd, dev.as_ref());
                        environmental(format!("matches `{signature}`"), advice, on_wait);
                        waiting = true;
                        attempt += 1;
                        std::thread::sleep(d.cfg.env_retry);
                        continue;
                    }
                    RedClass::Flaky { tests } => {
                        end_note.rerun_passed();
                        // A script that never started (`not run: out of time`) is not a flake:
                        // it ran once, in the rerun. Keep it out of the flake log and the
                        // auto-quarantine inputs (#1499).
                        let (not_run, tests) = split_not_run(tests);
                        // A hang that passed with its test is a flake of that test (#4144).
                        let (tests, hung) = run::flake_names(tests);
                        // A shard or binary that died and passed on rerun is one event, not N
                        // flakes: it feeds neither the flake log nor auto-quarantine (#3433).
                        let (tests, shard_flakes) = crate::massflake::split(tests);
                        if !shard_flakes.is_empty() {
                            crate::massflake::record(d, &suite.name, &shard_flakes);
                        }
                        for t in &tests {
                            let _ = d.store.record_flaky_in(
                                &suite.name,
                                t,
                                who.flaky_row_task(),
                                Some(&who.project),
                                now_ms(),
                                own_failing.contains(t),
                            );
                        }
                        // Three tasks in a week make it a quarantine and a task (s253).
                        if let Some(pid) = d.project_id_by_name(&who.project) {
                            crate::autoquarantine::consider(d, pid, &suite.name, &tests);
                        }
                        let mut notes: Vec<String> = shard_flakes
                            .iter()
                            .map(|s| format!("{}: {}", suite.name, s.note()))
                            .collect();
                        let (here, later): (Vec<&String>, Vec<&String>) =
                            tests.iter().partition(|t| in_place_passed.contains(t));
                        let join = |v: &[&String]| {
                            v.iter().map(|t| t.as_str()).collect::<Vec<_>>().join(", ")
                        };
                        if !later.is_empty() {
                            notes.push(format!(
                                "{}: flaky, passed on an immediate rerun: {}",
                                suite.name,
                                join(&later)
                            ));
                        }
                        if !here.is_empty() {
                            notes.push(format!(
                                "{}: flaky, passed on an in-place rerun: {}",
                                suite.name,
                                join(&here)
                            ));
                        }
                        if !hung.is_empty() {
                            notes.push(format!(
                                "{}: hung, then passed on the rerun: {}",
                                suite.name,
                                hung.join(", ")
                            ));
                        }
                        if !not_run.is_empty() {
                            notes.push(format!(
                                "{}: not run in the first attempt, run in the rerun: {}",
                                suite.name,
                                not_run.join(", ")
                            ));
                        }
                        notes.extend(fix_note);
                        notes.extend(quarantine_note);
                        SuiteRun::Done {
                            outcome: if tests.is_empty() && shard_flakes.is_empty() {
                                SuiteOutcome::Proven
                            } else {
                                SuiteOutcome::Flaky
                            },
                            results: None,
                            notes,
                        }
                    }
                    RedClass::Baseline { tests } => SuiteRun::Done {
                        outcome: SuiteOutcome::Excused,
                        results: excused_results(&suite.name, &j.results),
                        notes: std::iter::once(format!(
                            "{}: {BASE_EXCUSED_MARK}{}): {}{}",
                            suite.name,
                            &tree.base[..tree.base.len().min(10)],
                            tests.join(", "),
                            fixes
                        ))
                        .chain(reuse_note.clone())
                        .chain(fix_note)
                        .chain(quarantine_note)
                        .collect(),
                    },
                    RedClass::Quarantined { tests } => SuiteRun::Done {
                        outcome: SuiteOutcome::Excused,
                        results: excused_results(&suite.name, &j.results),
                        notes: fix_note
                            .into_iter()
                            .chain(std::iter::once(format!(
                                "{}: excused, quarantined: {}",
                                suite.name,
                                tests.join(", ")
                            )))
                            .collect(),
                    },
                    RedClass::Product { excused, flaky, .. } if warned.is_some() => {
                        let names = warned.clone().unwrap_or_default();
                        for t in &flaky {
                            let _ = d.store.record_flaky_in(
                                &suite.name,
                                t,
                                who.flaky_row_task(),
                                Some(&who.project),
                                now_ms(),
                                own_failing.contains(t),
                            );
                        }
                        let mut more = vec![];
                        if !excused.is_empty() {
                            more.push(format!(
                                "{}: excused, failing at the base or quarantined: {}{fixes}",
                                suite.name,
                                excused.join(", ")
                            ));
                        }
                        if !flaky.is_empty() {
                            more.push(format!(
                                "{}: flaky, passed on an immediate rerun: {}",
                                suite.name,
                                flaky.join(", ")
                            ));
                        }
                        more.extend(fix_note);
                        more.extend(quarantine_note);
                        warned_run(suite, &j.results, &names, more)
                    }
                    RedClass::Product {
                        tests,
                        excused,
                        flaky,
                        changed,
                    } => {
                        // No test failed and the log says the network was not there: nothing
                        // was proven about the change (#1185).
                        if let Some(line) = network_red(failures, &j.results, &ran, &j.output) {
                            end_note.void();
                            env_down(who, def, suite, cwd, dev.as_ref());
                            if network_again(who, &suite.name, &mut network_reds, &line) {
                                attempt += 1;
                                continue;
                            }
                            if waiting {
                                on_wait(None);
                            }
                            return SuiteRun::Network {
                                line,
                                feedback: out(""),
                            };
                        }
                        // develop's answer is unknown (the run on it did not finish twice):
                        // that is the machine's, not an answer. The whole attempt is run again a
                        // bounded number of times; then the step fails outside the code, and is
                        // retried. It is never excused (#2390).
                        if tests.iter().any(|t| unknown_at_base.contains(t)) {
                            env_down(who, def, suite, cwd, dev.as_ref());
                            let line = format!(
                                "{BASE_UNKNOWN_MARK}{} failed and the run of those tests on develop ({}) did not finish twice",
                                reason_names(&tests),
                                &tree.base[..tree.base.len().min(10)]
                            );
                            if base_unknown_reds < BASE_UNKNOWN_RERUNS {
                                base_unknown_reds += 1;
                                tracing::warn!(suite = %suite.name, %line, "base unknown: running it again");
                                if let Some(run) = who.run() {
                                    let note = format!(
                                        "{}: {line}; running it again ({base_unknown_reds} of {BASE_UNKNOWN_RERUNS})",
                                        suite.name
                                    );
                                    d.progress_report(run, |p, now| p.set_message(&note, now));
                                }
                                attempt += 1;
                                std::thread::sleep(d.cfg.env_retry);
                                continue;
                            }
                            if waiting {
                                on_wait(None);
                            }
                            return SuiteRun::Network {
                                line,
                                feedback: out(""),
                            };
                        }
                        // A timeout whose named tests are all excused is not this task's red. A
                        // task's own step reruns what did not finish instead (decision 3834).
                        if why == RAN_OUT_OF_TIME
                            && who.task.is_none()
                            && timeout_excused(&j.output, &tests, &excused)
                        {
                            let mut notes = vec![format!(
                                "{}: excused, ran out of time with only excused tests running or failing: {}",
                                suite.name,
                                excused.join(", ")
                            )];
                            notes.extend(set_aside_note(&tests, &excused, &flaky, &quarantined));
                            return SuiteRun::Done {
                                outcome: SuiteOutcome::Excused,
                                results: excused_results(&suite.name, &j.results),
                                notes,
                            };
                        }
                        let mut extra = format!("`{}` is red ({why}).", suite.name);
                        if why == RAN_OUT_OF_TIME {
                            let _ = std::fs::write(
                                cut_log_path(&who.log_dir, &who.id_prefix, &suite.name),
                                &j.output,
                            );
                            who.cut.lock().unwrap_or_else(|e| e.into_inner()).insert(
                                suite.name.clone(),
                                CutRun {
                                    log: j.output.clone(),
                                    set_aside: excused.iter().chain(&flaky).cloned().collect(),
                                    ran_on: ran.ran_on.clone(),
                                },
                            );
                        }
                        if why == RAN_OUT_OF_TIME && tests.is_empty() {
                            let still = still_running(&j.output);
                            if !still.is_empty() {
                                extra.push_str(&format!("\n{STILL_RUNNING}{}.", still.join(", ")));
                            }
                        }
                        if !tests.is_empty() {
                            extra.push_str(&format!(" Failing: {}.", tests.join(", ")));
                        }
                        let unchecked: Vec<&str> = tests
                            .iter()
                            .filter(|t| unchecked_at_base.contains(t))
                            .map(String::as_str)
                            .collect();
                        if !unchecked.is_empty() {
                            extra.push_str(&format!(
                                " Not checked at the base (the base run did not run them): {}.",
                                unchecked.join(", ")
                            ));
                        }
                        for (t, was, now) in &changed {
                            extra.push_str(&format!(
                                " `{t}` also fails at the base, but differently, so it is yours: at the base `{was}`, here `{now}`."
                            ));
                        }
                        if !excused.is_empty() {
                            extra.push_str(&format!(
                                " Not yours (failing at the base too, or quarantined): {}.{}",
                                excused.join(", "),
                                fixes
                            ));
                        }
                        // A script that had never run and passed did not flake.
                        let (first_passed, flaked) = split_not_run(flaky.clone());
                        if !flaked.is_empty() {
                            extra.push_str(&format!(
                                " Flaked and passed on rerun: {}.",
                                flaked.join(", ")
                            ));
                        }
                        if !first_passed.is_empty() {
                            extra.push_str(&format!(
                                " Not run in the first attempt, passed when run: {}.",
                                first_passed.join(", ")
                            ));
                        }
                        extra.push_str(&own_note);
                        if let Some(n) = &reuse_note {
                            extra.push_str(&format!(" {n}."));
                        }
                        if !unexplained.is_empty() {
                            extra.push('\n');
                            extra
                                .push_str(&unfinished_note(unexplained, &j.results.not_finished()));
                        }
                        extra.push('\n');
                        if let Some(n) = set_aside_note(&tests, &excused, &flaky, &quarantined) {
                            extra.push_str(&n);
                            extra.push('\n');
                        }
                        // A red that names no test is compared with the base by its first error.
                        let red = failures.is_empty().then(|| {
                            let e = basered::first_error(&j.output);
                            (
                                RedKind::Nameless,
                                if e.is_empty() { why.clone() } else { e },
                            )
                        });
                        if red.is_some() {
                            let full = ran
                                .ran_on
                                .is_some()
                                .then(|| who.log_dir.join(format!("{id}.log")));
                            extra.push_str(&compiler_errors_block(&j.output, full.as_deref()));
                        }
                        SuiteRun::Product {
                            feedback: out(&extra),
                            red,
                            failing: tests.clone(),
                        }
                    }
                }
            }
        };
        env_down(who, def, suite, cwd, dev.as_ref());
        if waiting {
            on_wait(None);
        }
        // Say what a lost host's run left reusable (#621).
        let said = [ran.resumed.clone(), ran.ran_on.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("; ");
        let said = (!said.is_empty()).then_some(said);
        // A run no task owns (a landing tier, a bisect half) says where it ran, for `mason landing`.
        if who.task.is_none() {
            crate::place::note_landing_run(
                &who.project,
                &id,
                &suite.name,
                ran.ran_on.as_deref().unwrap_or("ran on this Mac"),
            );
        }
        let result = match (result, &said) {
            (
                SuiteRun::Done {
                    outcome,
                    results,
                    mut notes,
                },
                Some(r),
            ) => {
                notes.push(format!("{}: {r}", suite.name));
                SuiteRun::Done {
                    outcome,
                    results,
                    notes,
                }
            }
            (
                SuiteRun::Product {
                    feedback,
                    failing,
                    red,
                },
                Some(r),
            ) => SuiteRun::Product {
                feedback: format!("({}: {r})\n{feedback}", suite.name),
                failing,
                red,
            },
            (other, _) => other,
        };
        return result;
    }
}

/// Wait, holding nothing, until `suite` no longer waits for the owner's approval of the task's
/// workflow edit, or is skipped or cancelled (#4255). The task shows [`APPROVAL_WAIT`] meanwhile.
/// `false`: the daemon is stopping.
fn await_workflow_approval(who: &Who, suite: &Suite, why: &str) -> bool {
    let d = &who.d;
    let Some((task, _)) = who.task else {
        return false;
    };
    tracing::info!(task = task.0, suite = %suite.name, %why, "waiting for the owner's approval");
    if let Some(run) = who.run() {
        d.progress_report(run, |p, now| p.set_message(why, now));
    }
    let approval = Activity::Waiting(WaitReason::On(APPROVAL_WAIT.into()));
    let activity = || {
        d.world()
            .ok()
            .and_then(|w| w.tasks.get(&task).map(|t| t.activity.clone()))
    };
    let check = who.check(&suite.name);
    loop {
        // Another suite of the step may have ended its own wait over this one.
        if !matches!(activity(), Some(Activity::Waiting(_))) {
            let _ = d.emit(EventKind::WaitStarted {
                task,
                on: APPROVAL_WAIT.into(),
                class: Some("approval".into()),
            });
        }
        if d.wait_for_shutdown(Duration::from_millis(250)) {
            return false;
        }
        if check() != Stop::No
            || !crate::place::place_of(d, &who.project, Some(task.0), suite, "suite")
                .waits_for_approval()
        {
            break;
        }
    }
    if activity() == Some(approval) {
        let _ = d.emit(EventKind::WaitEnded { task });
    }
    true
}

/// The runner units a run of `cmd` asks for again after GitHub failed it (#822): those of the
/// jobs it starts, and no more of any pool than the run's flexible lease was given.
fn requeue_units(
    d: &Daemon,
    who: &Who,
    suite: &Suite,
    cmd: &str,
) -> std::collections::BTreeMap<String, u32> {
    use crate::remote as rm;
    let task = who.task.map(|(t, _)| t);
    match rm::run_place(d, &who.project, task, Some(suite), cmd, rm::Kind::Suite) {
        rm::RunPlace::GitHub { mut units, runs_on } => {
            if let Some(n) = who.cover.runners {
                units.values_mut().for_each(|u| *u = (*u).min(n.max(1)));
            }
            // A landing batch's bounded split asks again for the runners it can start, as it
            // asked the first time (decision 2423).
            if task.is_none()
                && suite.narrowed
                && rm::shard_command(suite, cmd).is_some()
                && landing_batch(false, &who.id_prefix)
            {
                let w = crate::shard_width::width_now(d, &runs_on, suite.shards);
                units.values_mut().for_each(|u| *u = (*u).min(w));
            }
            units
        }
        // No runner units: a node's own unit is not given back by a run, and a run placed
        // here takes its slots when it starts.
        rm::RunPlace::Node { .. } | rm::RunPlace::Local => Default::default(),
    }
}

/// What running suites over a batch's integration branch said.
#[derive(Default)]
pub struct OverRun {
    pub green: bool,
    /// The suites that were red.
    pub failed: std::collections::BTreeSet<String>,
    /// One line per suite, and the feedback of a red.
    pub notes: Vec<String>,
    /// The failing tests of each red suite that named some (a red that read none, a build
    /// failure or a timeout has no entry): what a rerun or a bisect can run alone (#682).
    pub failing: std::collections::BTreeMap<String, Vec<String>>,
    /// For each red CI job (by its name in `failed`): the failing tests its log names. Only
    /// `blame-by-author` reads it; a CI job is no suite, so nothing can run these alone.
    pub ci_failing: std::collections::BTreeMap<String, Vec<String>>,
    /// The suites that were stopped at their time limit with no failing test named, each with
    /// the tests still running at the kill (possibly none read): a timeout is not a red to
    /// bisect (s702).
    pub unfinished: std::collections::BTreeMap<String, Vec<String>>,
    /// A suite could not reach the network, after its reruns: the run proves nothing, and the
    /// batch waits (#1185).
    pub network: Option<String>,
    /// Every suite stopped at its time limit, whether it named failing tests or not: its run
    /// did not reach the tests after the kill (#2262).
    pub timed_out: std::collections::BTreeSet<String>,
    /// For each suite stopped at its time limit: the whole log of the cut-off run, which the
    /// rerun reads to leave out what finished (decision 2463).
    pub cut_logs: std::collections::BTreeMap<String, PathBuf>,
    /// For each suite that ran green over the tree (proven or reused): the tests that passed. A
    /// forced whole batch lifts known-red entries by it once the batch has landed (#2388).
    pub passed: std::collections::BTreeMap<String, Vec<String>>,
    pub(crate) test_report: crate::batch_red_tests::Report,
}

impl OverRun {
    /// A suite that ran out of time without reporting a real failure.
    pub(crate) fn unfinished_without_failure(&self, suite: &str) -> bool {
        (self.unfinished.contains_key(suite) || self.timed_out.contains(suite))
            && self.failing.get(suite).is_none_or(Vec::is_empty)
    }

    pub(crate) fn only_unfinished(&self) -> bool {
        !self.failed.is_empty()
            && self
                .failed
                .iter()
                .all(|n| self.unfinished_without_failure(n))
    }
}

/// The change's own failing tests that passed the first rerun (in place or dispatched): each is
/// run again `OWN_RERUNS` times with fresh dispatched reruns (#2390). An exit script the runner
/// never started (`not run: out of time`) is left out: it did not fail, and that rerun was its
/// first run, so there is no flake to prove.
fn own_passed_rerun(own_failing: &[String], rerun: Option<&[String]>) -> Vec<String> {
    rerun.map_or(vec![], |again| {
        own_failing
            .iter()
            .filter(|t| crate::exhausted::ran(t) && !again.contains(t))
            .cloned()
            .collect()
    })
}

#[cfg(test)]
mod in_place_tests {
    use super::*;
    use std::cell::RefCell;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// Runs `rerun_with_marks`, returning its answer, the in-place passes and the names it
    /// dispatched (None when the fake runner was not called).
    fn run(output: &str, failing: &[&str]) -> (Rerun, Vec<String>, Option<Vec<String>>) {
        let called = RefCell::new(None);
        let (r, p) = rerun_with_marks(output, &names(failing), |n| {
            *called.borrow_mut() = Some(n.to_vec());
            Rerun::Ran(vec![])
        });
        (r, p, called.into_inner())
    }

    #[test]
    fn a_pass_in_place_is_flaky_and_dispatches_nothing() {
        let out = "test a ... FAILED\ntest-shard: rerun in place: a: ok\n";
        let (r, passed, called) = run(out, &["a"]);
        assert_eq!(r, Rerun::Ran(vec![]));
        assert_eq!(passed, names(&["a"]));
        assert_eq!(called, None, "no job is dispatched");
    }

    #[test]
    fn a_fail_in_place_is_red_and_dispatches_nothing() {
        let out = "test a ... FAILED\ntest-shard: rerun in place: a: FAILED\n";
        let (r, passed, called) = run(out, &["a"]);
        assert_eq!(r, Rerun::Ran(names(&["a"])));
        assert!(passed.is_empty());
        assert_eq!(called, None);
    }

    #[test]
    fn no_mark_dispatches_as_before() {
        let (r, passed, called) = run("test a ... FAILED\n", &["a", "b"]);
        assert_eq!(r, Rerun::Ran(vec![]));
        assert!(passed.is_empty());
        assert_eq!(called, Some(names(&["a", "b"])));
    }

    #[test]
    fn a_mix_dispatches_only_the_unmarked() {
        let out = "test-shard: rerun in place: a: ok\ntest-shard: rerun in place: b: FAILED\n";
        let (r, passed, called) = run(out, &["a", "b", "c"]);
        assert_eq!(called, Some(names(&["c"])));
        assert_eq!(passed, names(&["a"]));
        assert_eq!(r, Rerun::Ran(names(&["b"])));
    }

    #[test]
    fn a_name_marked_both_ways_is_failed() {
        let out = "test-shard: rerun in place: a: ok\ntest-shard: rerun in place: a: FAILED\n";
        let (r, passed, called) = run(out, &["a"]);
        assert_eq!(r, Rerun::Ran(names(&["a"])));
        assert!(passed.is_empty());
        assert_eq!(called, None);
    }

    #[test]
    fn an_own_test_that_passed_in_place_is_still_rerun_own_reruns_times() {
        let out =
            "test-shard: rerun in place: own: ok\ntest-shard: rerun in place: other: FAILED\n";
        let (r, _, called) = run(out, &["own", "other"]);
        assert_eq!(called, None);
        let Rerun::Ran(again) = r else { panic!("ran") };
        let own = names(&["own", "other"]);
        assert_eq!(own_passed_rerun(&own, Some(&again)), names(&["own"]));
    }

    /// A script the runner never started has its reason in its name, so the base never lists it
    /// and it counts as the change's own. The rerun is its first run: a pass there is a pass,
    /// not a flake to be run five more times (124 scripts of #3982, 30 minutes each time).
    #[test]
    fn a_script_that_never_started_is_not_repeated_after_it_passed() {
        let failing = names(&[
            "s1 (not run: out of time; run the check again to continue)",
            "s2 (not run: out of time; cut at the run's time budget after 9 s; run again)",
            "s3",
            "s4",
        ]);
        let own = gates::own_failing(&failing, &names(&["docs/x.md"]), Some(&names(&["s0"])));
        assert_eq!(own, failing, "the base lists none of them");
        // `s4` failed again; `s3` failed, then passed, and is still repeated.
        let again = names(&["s4"]);
        assert_eq!(own_passed_rerun(&own, Some(&again)), names(&["s3"]));
    }
}

#[cfg(test)]
mod first_run_tests {
    use super::*;
    use mason_testing::{Case, Status};

    const UNRUN: &str = "s5 (not run: out of time; run the check again to continue)";

    fn case(name: &str, status: Status) -> Case {
        Case {
            name: name.into(),
            status,
            ms: None,
            credited: false,
        }
    }

    #[test]
    fn a_script_that_ran_later_takes_that_line_and_one_still_unrun_keeps_its_own() {
        let later = vec!["s5 (over 900 s)".to_string()];
        assert_eq!(run::real_name(UNRUN, &later), "s5 (over 900 s)");
        assert_eq!(run::real_name(UNRUN, &[UNRUN.to_string()]), UNRUN);
        assert_eq!(run::real_name("s5 (over 412 s)", &later), "s5 (over 412 s)");
    }

    #[test]
    fn an_unrun_script_with_no_result_of_its_own_is_never_passed() {
        let asked = vec![UNRUN.to_string(), "s6".to_string()];
        let other = Results::new(vec![case("s6", Status::Pass)]);
        assert_eq!(
            run::unanswered_scripts(&asked, &other),
            vec![UNRUN.to_string()]
        );
        let passed = Results::new(vec![case("s5 (cached)", Status::Pass)]);
        assert!(run::unanswered_scripts(&asked, &passed).is_empty());
    }
}

#[cfg(test)]
mod batch_cover_tests {
    use super::*;

    fn needs(items: &[(&str, u32)]) -> Needs {
        Needs::of(items)
    }

    /// s943: a run is covered only when the batch's lease really holds its slots.
    #[test]
    fn a_batch_cover_holds_only_what_the_lease_holds() {
        let none = BatchCover::default();
        assert!(
            !none.holds(&needs(&[("test-suite", 1)])),
            "no lease, no cover"
        );
        assert!(!none.holds(&Needs::default()), "no lease: not even nothing");

        let lease = BatchCover {
            owner: None,
            held: Some(needs(&[("test-suite", 2), ("compile", 1)])),
            pool: None,
            ..Default::default()
        };
        assert!(lease.holds(&needs(&[("test-suite", 1)])));
        assert!(lease.holds(&needs(&[("test-suite", 2), ("compile", 1)])));
        assert!(!lease.holds(&needs(&[("test-suite", 3)])), "more than held");
        assert!(!lease.holds(&needs(&[("test-small", 1)])), "another slot");
        assert!(!lease.holds(&Needs {
            exclusive: true,
            ..Default::default()
        }));
    }
}

#[cfg(test)]
mod batch_pool_tests {
    use super::*;

    fn lease_of(b: &Arc<crate::sched::Broker>) -> crate::sched::Lease {
        b.acquire(
            TaskId(1),
            "batch #1",
            mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
            Needs::of(&[("compile", 1), ("gha", 2)]),
            &|| true,
            &mut |_| {},
        )
        .unwrap()
    }

    /// A batch holds runner units while its suites are on GitHub: when one is not, the units go
    /// back (and the next in line gets them) while the lease keeps its slots of this machine.
    #[test]
    fn a_batch_gives_its_runner_units_back_when_a_suite_runs_elsewhere_and_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 2, 1, 0);
        let lease = lease_of(&b);
        let pool = BatchPool::new(&lease).expect("the lease holds runner units");
        let cover = BatchCover {
            owner: None,
            held: Some(Needs::of(&[("compile", 1)])),
            pool: Some(pool),
            ..Default::default()
        };
        let run = cover.of(&Definition::empty(), "unit");
        assert!(run.units_held(), "a run just after the hold has its units");
        assert_eq!(b.used("gha"), 2);
        let waiting = crate::sched::tests::queue_gha(&b, 7);
        assert!(!crate::sched::tests::is_held(&b, waiting));
        // A node or this machine takes the suite: the units are not its.
        run.release_units();
        assert!(!run.units_held());
        assert!(crate::sched::tests::is_held(&b, waiting));
        assert_eq!(b.used("gha"), 1, "only the waiter holds one");
        assert_eq!(b.used("compile"), 1, "the batch keeps its local slot");
        // The next suite sees that its units are gone.
        assert!(!cover.of(&Definition::empty(), "next").units_held());
        // Again gives nothing back twice.
        cover.release();
        assert_eq!(b.used("gha"), 1);
        drop(lease);
        assert_eq!(b.used("compile"), 0);
    }

    /// A lease without runner units has no pool, and a cover without one holds as it was granted.
    #[test]
    fn a_batch_without_runner_units_has_nothing_to_give_back() {
        let dir = tempfile::tempdir().unwrap();
        let b = crate::sched::tests::runner_broker(dir.path(), 2, 1, 0);
        let lease = b
            .acquire(
                TaskId(1),
                "batch #1",
                mason_scheduler::Rank::new(false, 3, 0, 1, 1, false),
                Needs::of(&[("compile", 1)]),
                &|| true,
                &mut |_| {},
            )
            .unwrap();
        assert!(BatchPool::new(&lease).is_none());
        assert!(Cover::default().units_held());
        Cover::default().release_units();
    }
}

#[cfg(test)]
mod infra_no_result_tests {
    use super::*;

    #[test]
    fn detached_and_shutdown_are_gone_not_a_red() {
        assert_eq!(host_error(false, "Detached"), HostErr::Gone);
        assert_eq!(host_error(false, "the daemon is stopping"), HostErr::Gone);
        assert_eq!(host_error(true, "anything at all"), HostErr::Gone);
    }

    #[test]
    fn lost_twice_spawn_lease_and_log_errors_are_infrastructure() {
        for e in [
            "the command was lost twice in a row (its host died)",
            "cannot start `cargo test`: no such file",
            "cannot read the command's log /x/y.log: permission denied",
            "lease: no slot",
        ] {
            assert_eq!(host_error(false, e), HostErr::Infra(e.to_string()), "{e}");
        }
    }

    #[test]
    fn a_memory_stop_is_infrastructure_whatever_test_it_quotes() {
        let e = "stopped at the memory limit: java (pid 7) used 33.0 GB and one process may use \
                 32.0 GB; last test in its output: DetachedWindowTest > opens";
        assert_eq!(host_error(false, e), HostErr::Infra(e.to_string()));
        assert_eq!(host_error(true, e), HostErr::Gone);
        let reason = network_reason("unit", &format!("{INFRA_MARK}{e}"));
        assert_eq!(
            FailCause::detect(mason_core::State::Testing, &reason),
            Some(FailCause::MemoryLimit)
        );
        // The machine's own trouble is tried again, as often as any other missing result.
        let all = "stopped because the machine ran out of memory: java (pid 7) used 9.0 GB";
        assert_eq!(host_error(false, all), HostErr::Infra(all.to_string()));
        assert_eq!(
            FailCause::detect(mason_core::State::Testing, all).map(|c| c.class()),
            Some(mason_core::FailClass::Outside)
        );
    }

    #[test]
    fn a_suites_memory_limit_travels_in_the_environment_of_its_run() {
        use mason_step_host::memory::LIMIT_ENV;
        let mut s = Suite::new("unit", "x", mason_testing::ParserKind::Regex);
        let old = vec![(LIMIT_ENV.to_string(), "1".to_string())];
        assert_eq!(with_memory_limit(old.clone(), Some(&s)), old);
        s.memory_limit_mb = Some(40_000);
        let want = vec![(LIMIT_ENV.to_string(), "40000".to_string())];
        assert_eq!(with_memory_limit(old, Some(&s)), want);
    }

    #[test]
    fn an_infrastructure_run_is_no_result_and_names_itself() {
        let SuiteRun::Network { line, .. } = infra_run("host lost", "fb".into()) else {
            panic!("an infrastructure outcome is never a red");
        };
        assert!(line.starts_with(INFRA_MARK));
        assert!(network_reason("cargo", &line).contains("no result (infrastructure)"));
    }

    #[test]
    fn a_host_that_finished_while_the_daemon_was_down_keeps_its_results_file() {
        let t = std::env::temp_dir().join(format!("infra-hosts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        assert!(!results_kept(&t, "r1"));
        std::fs::create_dir_all(t.join("r1")).unwrap();
        std::fs::write(t.join("r1").join("host.kv"), "x").unwrap();
        assert!(results_kept(&t, "r1"));
        assert!(!results_kept(&t, "r2"));
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn an_environmental_wait_ends_after_the_bound_on_an_injected_clock() {
        let bound = Duration::from_secs(7200);
        assert!(!env_wait_over(None, 10_000_000, bound));
        assert!(!env_wait_over(Some(1_000), 1_000 + 7_199_999, bound));
        assert!(env_wait_over(Some(1_000), 1_000 + 7_200_000, bound));
    }

    #[test]
    fn time_in_the_runner_queue_is_not_part_of_the_environmental_wait() {
        let bound = Duration::from_secs(7200);
        let mut c = EnvClock::default();
        // Queue time before the wait starts is not held against a later one.
        c.queued(5_000_000);
        assert!(!c.over(10_000_000, bound));
        c.start(1_000);
        c.start(9_000_000);
        assert!(c.over(1_000 + 7_200_000, bound));
        c.queued(3_000_000);
        assert!(!c.over(1_000 + 10_199_999, bound));
        assert!(c.over(1_000 + 10_200_000, bound));
    }

    #[test]
    fn a_rerun_that_did_not_run_is_not_a_list_of_failures() {
        assert_ne!(Rerun::Infra("x".into()), Rerun::Ran(vec![]));
        assert_ne!(Rerun::Infra("x".into()), Rerun::Unclear);
    }
}

#[cfg(test)]
mod unfinished_base_run_tests {
    use super::*;

    fn ran(timed_out: bool, stalled: bool) -> Ran {
        Ran {
            code: 0,
            signal: 0,
            output: String::new(),
            stop: Stop::No,
            timed_out,
            stalled: stalled.then(|| "stalled".to_string()),
            stacks: None,
            ran_ms: None,
            narrowed: false,
            resumed: None,
            ran_on: None,
            host: "local".into(),
            step: None,
        }
    }

    #[test]
    fn a_stalled_or_timed_out_base_run_is_not_usable() {
        let s = Suite::new("x", "x", mason_testing::ParserKind::Regex);
        let dir = tempfile::tempdir().unwrap();
        assert!(base_run_usable(&s, &ran(false, false), dir.path()));
        assert!(!base_run_usable(&s, &ran(true, false), dir.path()));
        assert!(!base_run_usable(&s, &ran(false, true), dir.path()));
    }

    #[test]
    fn a_base_run_without_its_results_file_is_not_usable() {
        let mut s = Suite::new("x", "x", mason_testing::ParserKind::Regex);
        s.results_file = Some("results.txt".into());
        let dir = tempfile::tempdir().unwrap();
        assert!(!base_run_usable(&s, &ran(false, false), dir.path()));
        std::fs::write(dir.path().join("results.txt"), "PASS a\n").unwrap();
        assert!(base_run_usable(&s, &ran(false, false), dir.path()));
    }

    #[test]
    fn only_never_started_scripts_end_a_step_as_no_result() {
        let n = "s5 (not run: out of time; run the check again to continue)".to_string();
        assert_eq!(unrun_only(&[n.clone(), n.clone()]), 2);
        assert_eq!(unrun_only(&[n.clone(), "a::b".to_string()]), 0);
        assert_eq!(unrun_only(&[]), 0);
        assert!(unrun_reason("exit-scripts", &[n]).contains("not a red round"));
    }
}

#[cfg(test)]
mod not_selectable_tests {
    use super::*;

    fn ran(code: i32, timed_out: bool, stop: Stop) -> Ran {
        Ran {
            code,
            signal: 0,
            output: String::new(),
            stop,
            timed_out,
            stalled: None,
            stacks: None,
            ran_ms: None,
            narrowed: false,
            resumed: None,
            step: None,
            ran_on: None,
            host: "local".into(),
        }
    }

    #[test]
    fn a_timed_out_or_killed_run_is_never_a_warning() {
        let suite = Suite::new("s", "x", mason_testing::ParserKind::Tap);
        let names = vec!["slow".to_string()];
        let warnable = names.iter().cloned().collect();
        let warned = |code, timed_out| {
            warned_reds(
                &suite,
                &ran(code, timed_out, Stop::No),
                "not ok 1 - slow\n",
                &[],
                ("1 failing", &names),
                &names,
                (&[], &[]),
                &warnable,
            )
        };
        assert_eq!(warned(1, false), Some(names.clone()));
        assert_eq!(warned(1, true), None);
        // Killed by signal 9 behind a shell.
        assert_eq!(warned(137, false), None);
    }

    #[test]
    fn parser_cases_are_synthetic_and_real_tests_are_not() {
        assert!(is_synthetic_case("world_slot_hung::x"));
        assert!(is_synthetic_case("world_slot_leak::a::b"));
        assert!(!is_synthetic_case("a::world_slot_hung"));
        assert!(!is_synthetic_case("hung::holder"));
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// The class of a red of `failing`: its selectable names were rerun, `passed` passed and
    /// `still` failed, as the suite's run puts the two together.
    fn after_rerun(failing: &[&str], passed: &[&str], still: &[&str], own: &[&str]) -> RedClass {
        let (failing, own) = (names(failing), names(own));
        let asked: Vec<String> = failing
            .iter()
            .filter(|f| !is_synthetic_case(f))
            .cloned()
            .collect();
        let mut again = names(still);
        let cleared = run::hangs_cleared(&failing, &asked, &names(passed), &again);
        again.extend(failing.iter().filter(|f| is_synthetic_case(f)).cloned());
        let again = run::without_cleared_hangs(again, &cleared, &own);
        classify(&Inputs {
            failing: &failing,
            output: "",
            signatures: &[],
            rerun_failing: Some(&again),
            baseline_failing: None,
            failing_errors: &[],
            quarantined: &[],
            own_selected: &own,
            finished: true,
        })
    }

    fn red(class: RedClass) -> Vec<String> {
        match class {
            RedClass::Product { tests, .. } => tests,
            c => panic!("not a red: {c:?}"),
        }
    }

    #[test]
    fn hang_whose_test_passes_its_rerun_is_flaky() {
        let failing = ["a::b", "world_slot_hung::a::b"];
        assert_eq!(
            after_rerun(&failing, &["a::b"], &[], &[]),
            RedClass::Flaky {
                tests: names(&failing)
            }
        );
        // A leak is judged from the first run alone, as before.
        let leak = ["a::b", "world_slot_leak::a::b"];
        assert_eq!(
            red(after_rerun(&leak, &["a::b"], &[], &[])),
            ["world_slot_leak::a::b"]
        );
    }

    #[test]
    fn hang_whose_test_fails_its_rerun_is_red() {
        let failing = ["a::b", "world_slot_hung::a::b"];
        assert_eq!(red(after_rerun(&failing, &[], &["a::b"], &[])), failing);
        // It hung again in the rerun.
        assert_eq!(
            red(after_rerun(&failing, &["a::b"], &[failing[1]], &[])),
            ["world_slot_hung::a::b"]
        );
        // The change's own test, which passed once and then failed a repetition.
        assert_eq!(
            red(after_rerun(&failing, &["a::b"], &[], &["a::b"])),
            failing
        );
    }

    #[test]
    fn hang_without_rerun_is_red() {
        // Its test did not fail, so it was not rerun.
        let alone = ["world_slot_hung::a::b"];
        assert_eq!(red(after_rerun(&alone, &[], &[], &[])), alone);
        // Its test was asked for, and the rerun never got to it.
        let failing = ["a::b", "world_slot_hung::a::b"];
        assert_eq!(
            red(after_rerun(&failing, &[], &[], &[])),
            ["world_slot_hung::a::b"]
        );
    }

    #[test]
    fn hang_flake_is_recorded_under_its_test() {
        let (tests, hung) = run::flake_names(names(&[
            "a::b",
            "c::d",
            "world_slot_hung::a::b",
            "world_slot_hung::e::f",
        ]));
        assert_eq!(tests, ["a::b", "c::d", "e::f"]);
        assert_eq!(hung, ["a::b", "e::f"]);
    }

    #[test]
    fn a_run_that_ended_by_itself_selected_nothing_but_a_cut_off_one_is_unknown() {
        assert!(ran_clean(&ran(0, false, Stop::No)));
        assert!(!ran_clean(&ran(101, false, Stop::No)));
        assert!(!ran_clean(&ran(0, true, Stop::No)));
        assert!(!ran_clean(&ran(0, false, Stop::Gone)));
    }

    #[test]
    fn zero_selected_is_its_own_answer_not_unknown() {
        assert_ne!(Rerun::NoneSelected, Rerun::Unclear);
        assert!(!matches!(AtBase::NoneSelected, AtBase::Unknown));
    }

    #[test]
    fn the_note_names_the_tests_and_quotes_the_line_that_produced_them() {
        let out = "running 3 tests\nmason-world-hung hung::holder held a world\nok\n";
        let n = not_selectable_note(
            "cargo-workspace",
            &["world_slot_hung::hung::holder".into()],
            out,
        );
        assert!(n.contains("not selectable by the rerun"));
        assert!(n.contains("no test of that name ran in the rerun or on develop"));
        assert!(n.contains("world_slot_hung::hung::holder"));
        assert!(n.contains("mason-world-hung hung::holder"));
        assert!(!n.contains("running 3 tests"));
    }
}
