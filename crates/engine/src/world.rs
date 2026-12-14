// SPDX-License-Identifier: GPL-3.0-or-later

use mason_core::owner_action::{ActionItem, OWNER_ACTION_WAIT};
use mason_core::*;
use std::collections::{BTreeMap, BTreeSet};

static CLONES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many times a `World` has been deep-copied in this process. For tests that
/// prove replay and snapshots do not copy.
pub fn world_clones() -> usize {
    CLONES.load(std::sync::atomic::Ordering::Relaxed)
}

thread_local! {
    static ACTIVITY_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many tasks `World::refresh` has recomputed on this thread. For tests that
/// prove an event does not walk every task.
pub fn activity_checks() -> usize {
    ACTIVITY_CHECKS.with(|c| c.get())
}

/// Where `refresh` looks, so it need not walk every task. Both maps may hold
/// stale entries (extra candidates are harmless) but never miss a live one.
/// Never part of a world's identity: two worlds are equal whatever they index.
#[derive(Debug, Default, Clone)]
pub(crate) struct RefreshIndex {
    /// Blocker to the tasks that name it as a blocker.
    blocked_by: BTreeMap<TaskId, BTreeSet<TaskId>>,
    /// Not-before time to the tasks waiting for it.
    waking: BTreeMap<Timestamp, BTreeSet<TaskId>>,
}

impl PartialEq for RefreshIndex {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for RefreshIndex {}

type Update = (TaskId, Option<BTreeSet<TaskId>>, Activity);

impl Clone for World {
    fn clone(&self) -> Self {
        CLONES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        World {
            now: self.now,
            projects: self.projects.clone(),
            tasks: self.tasks.clone(),
            step_runs: self.step_runs.clone(),
            decisions: self.decisions.clone(),
            waits: self.waits.clone(),
            open_runs: self.open_runs.clone(),
            next_task: self.next_task,
            next_run: self.next_run,
            next_decision: self.next_decision,
            releases: self.releases.clone(),
            next_release: self.next_release,
            plans: self.plans.clone(),
            next_plan: self.next_plan,
            owner_actions: self.owner_actions.clone(),
            owner_ticks: self.owner_ticks.clone(),
            index: self.index.clone(),
        }
    }
}

/// Everything the reducer knows. Deterministic collections only.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct World {
    pub now: Timestamp,
    pub projects: BTreeMap<ProjectId, Project>,
    pub tasks: BTreeMap<TaskId, Task>,
    pub step_runs: BTreeMap<StepRunId, StepRun>,
    pub decisions: BTreeMap<DecisionId, Decision>,
    pub waits: BTreeMap<TaskId, Wait>,
    /// Task to its open step run, kept by `enter` and `leave`.
    pub(crate) open_runs: BTreeMap<TaskId, StepRunId>,
    pub(crate) next_task: u64,
    pub(crate) next_run: u64,
    pub(crate) next_decision: u64,
    /// Every build of every train, by record id.
    pub releases: BTreeMap<ReleaseId, BuildRecord>,
    pub(crate) next_release: u64,
    /// Release plans, by id (task 1700). Not projected to the store: replay rebuilds them.
    pub plans: BTreeMap<PlanId, ReleasePlan>,
    pub(crate) next_plan: u64,
    /// The checklist of each owner-action task. Such a task is never given to an agent.
    pub owner_actions: BTreeMap<TaskId, Vec<ActionItem>>,
    /// The checklist item names the owner ticked by hand, per owner-action task.
    pub owner_ticks: BTreeMap<TaskId, BTreeSet<String>>,
    pub(crate) index: RefreshIndex,
}

/// The counters a world allocates ids from, so a snapshot can carry them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorldCounters {
    pub next_task: u64,
    pub next_run: u64,
    pub next_decision: u64,
    pub next_release: u64,
    pub next_plan: u64,
}

impl World {
    pub fn new() -> Self {
        Self::default()
    }

    /// The id counters, for a snapshot.
    pub fn counters(&self) -> WorldCounters {
        WorldCounters {
            next_task: self.next_task,
            next_run: self.next_run,
            next_decision: self.next_decision,
            next_release: self.next_release,
            next_plan: self.next_plan,
        }
    }

    /// Task to its open step run, for a snapshot.
    pub fn open_runs(&self) -> &BTreeMap<TaskId, StepRunId> {
        &self.open_runs
    }

    /// Put back the state a snapshot carries and rebuild the refresh index. The
    /// open-run index must agree with the step runs; `check_invariants` says.
    pub fn restore(&mut self, counters: WorldCounters, open_runs: BTreeMap<TaskId, StepRunId>) {
        self.next_task = counters.next_task;
        self.next_run = counters.next_run;
        self.next_decision = counters.next_decision;
        self.next_release = counters.next_release;
        self.next_plan = counters.next_plan;
        self.open_runs = open_runs;
        self.reindex();
    }

    /// The one place activity is decided. Called for every task after every
    /// event, so state and activity always change together.
    fn derive_activity(&self, t: &Task) -> Activity {
        match t.state {
            State::Proposed | State::Deferred | State::Failed | State::Canceled | State::Landed => {
                Activity::Idle
            }
            _ if t.paused => Activity::Paused,
            State::Queued if !t.blockers.is_empty() => Activity::Held(t.blockers.clone()),
            State::Queued if self.owner_actions.contains_key(&t.id) => {
                Activity::Waiting(WaitReason::On(OWNER_ACTION_WAIT.into()))
            }
            State::Queued => match t.not_before {
                Some(nb) if nb > self.now => Activity::Waiting(WaitReason::NotBefore(nb)),
                _ => Activity::Waiting(WaitReason::Slot),
            },
            State::NeedsAttention => Activity::Waiting(WaitReason::Owner),
            _ => match self.waits.get(&t.id) {
                Some(w) => Activity::Waiting(WaitReason::On(w.on.clone())),
                None => Activity::Running,
            },
        }
    }

    /// Rebuild the refresh index from the tasks. A world that was not built by
    /// reducing events from empty (a loaded snapshot) must call this once.
    pub fn reindex(&mut self) {
        let mut idx = RefreshIndex::default();
        for t in self.tasks.values() {
            for b in &t.blockers {
                idx.blocked_by.entry(*b).or_default().insert(t.id);
            }
            if let Some(nb) = t.not_before {
                if nb > self.now {
                    idx.waking.entry(nb).or_default().insert(t.id);
                }
            }
        }
        self.index = idx;
    }

    /// What a refresh would change for `ids` (every task when `None`): the
    /// blockers to drop and the new activity, for each task that differs.
    fn updates(&self, ids: Option<&BTreeSet<TaskId>>) -> Vec<Update> {
        let mut updates: Vec<Update> = vec![];
        let mut one = |t: &Task| {
            let released = if t
                .blockers
                .iter()
                .any(|b| self.tasks.get(b).is_some_and(|x| x.landed.is_some()))
            {
                let mut kept = t.blockers.clone();
                kept.retain(|b| self.tasks.get(b).is_none_or(|x| x.landed.is_none()));
                Some(kept)
            } else {
                None
            };
            let act = match &released {
                Some(kept) => {
                    let mut c = t.clone();
                    c.blockers = kept.clone();
                    self.derive_activity(&c)
                }
                None => self.derive_activity(t),
            };
            if released.is_some() || act != t.activity {
                updates.push((t.id, released, act));
            }
        };
        match ids {
            None => self.tasks.values().for_each(&mut one),
            Some(ids) => {
                ACTIVITY_CHECKS.with(|c| c.set(c.get() + ids.len()));
                ids.iter()
                    .filter_map(|id| self.tasks.get(id))
                    .for_each(&mut one)
            }
        }
        updates
    }

    /// Release landed blockers and recompute the activity of the tasks an event
    /// can have changed, changing only the tasks that differ (no task is
    /// copied). On entry `changed` holds the tasks the event itself touched; the
    /// tasks that wait on one of them as a blocker, and the queued tasks whose
    /// not-before time has now passed, are recomputed too. Returns the queued
    /// tasks that just became claimable, and every task it changed. A debug
    /// build checks the result against a walk of every task.
    pub(crate) fn refresh(&mut self, changed: &mut Vec<TaskId>) -> Vec<TaskId> {
        let mut cand: BTreeSet<TaskId> = changed.iter().copied().collect();
        for id in changed.iter() {
            if let Some(t) = self.tasks.get(id) {
                for b in &t.blockers {
                    self.index.blocked_by.entry(*b).or_default().insert(*id);
                }
                if let Some(nb) = t.not_before {
                    if nb > self.now {
                        self.index.waking.entry(nb).or_default().insert(*id);
                    }
                }
            }
            if let Some(deps) = self.index.blocked_by.get(id) {
                cand.extend(deps.iter().copied());
            }
        }
        let due: Vec<Timestamp> = self
            .index
            .waking
            .range(..=self.now)
            .map(|(k, _)| *k)
            .collect();
        for k in due {
            if let Some(ids) = self.index.waking.remove(&k) {
                cand.extend(ids);
            }
        }
        let updates = self.updates(Some(&cand));
        debug_assert_eq!(
            updates,
            self.updates(None),
            "narrowed refresh differs from the full walk"
        );
        let mut woken = vec![];
        for (id, released, act) in updates {
            let t = self.tasks.get_mut(&id).expect("id from tasks");
            if let Some(kept) = released {
                for b in t.blockers.iter().filter(|b| !kept.contains(b)) {
                    if let Some(set) = self.index.blocked_by.get_mut(b) {
                        set.remove(&id);
                        if set.is_empty() {
                            self.index.blocked_by.remove(b);
                        }
                    }
                }
                t.blockers = kept;
            }
            if t.state == State::Queued
                && act == Activity::Waiting(WaitReason::Slot)
                && t.activity != act
            {
                woken.push(id);
            }
            t.activity = act;
            changed.push(id);
        }
        woken
    }

    /// The id the next created build record gets (ids start at 1).
    pub fn next_plan_id(&self) -> PlanId {
        PlanId(self.next_plan + 1)
    }

    pub(crate) fn next_release_id(&self) -> ReleaseId {
        ReleaseId(self.next_release + 1)
    }

    /// The record of build `build` of `project`'s `train`, if there is one.
    pub fn release_of(&self, project: ProjectId, train: &str, build: u64) -> Option<&BuildRecord> {
        self.releases
            .values()
            .find(|r| r.project == project && r.train == train && r.build == build)
    }

    /// The highest build number recorded for the train, if any.
    pub fn highest_build(&self, project: ProjectId, train: &str) -> Option<u64> {
        self.releases
            .values()
            .filter(|r| r.project == project && r.train == train)
            .map(|r| r.build)
            .max()
    }

    /// The build number a new build of the train takes: the highest so far plus one.
    pub fn next_build_number(&self, project: ProjectId, train: &str) -> u64 {
        self.highest_build(project, train).map_or(1, |b| b + 1)
    }

    pub fn open_run(&self, task: TaskId) -> Option<StepRunId> {
        self.open_runs.get(&task).copied()
    }

    /// The task whose step run `run` is the open one.
    pub fn task_of_open_run(&self, run: StepRunId) -> Option<TaskId> {
        self.open_runs
            .iter()
            .find(|(_, r)| **r == run)
            .map(|(t, _)| *t)
    }

    pub(crate) fn leave(&mut self, task: TaskId, outcome: StepOutcome) -> bool {
        match self.open_runs.remove(&task) {
            Some(id) => {
                self.step_runs.get_mut(&id).expect("open run").outcome = Some(outcome);
                true
            }
            None => false,
        }
    }

    /// Move into a step state, opening a new step run.
    pub(crate) fn enter(&mut self, task: TaskId, step: State, name: &str, fx: &mut Vec<Effect>) {
        let now = self.now;
        self.waits.remove(&task);
        let run = StepRunId(self.next_run);
        self.next_run += 1;
        let t = self.tasks.get_mut(&task).expect("task exists");
        let by_state = t.attempts.entry(step).or_insert(0);
        *by_state += 1;
        let mut attempt = *by_state;
        if !name.is_empty() {
            // With named steps an attempt counts that step's runs, so a second
            // step in the same category starts again at 1.
            let by_name = t.step_attempts.entry(name.to_string()).or_insert(0);
            *by_name += 1;
            attempt = *by_name;
        }
        t.state = step;
        t.step = name.to_string();
        self.open_runs.insert(task, run);
        self.step_runs.insert(
            run,
            StepRun {
                id: run,
                task,
                step,
                name: name.to_string(),
                attempt,
                started_at: now,
                outcome: None,
            },
        );
        fx.push(Effect::StartStep {
            task,
            step,
            run,
            attempt,
        });
    }

    /// Clean-up common to every move into a terminal or idle state.
    pub(crate) fn settle(&mut self, task: TaskId) {
        self.waits.remove(&task);
        if let Some(t) = self.tasks.get_mut(&task) {
            t.paused = false;
        }
    }

    /// Structural invariants that must hold after every event.
    pub fn check_invariants(&self) -> Result<(), String> {
        let mut scanned: BTreeMap<TaskId, StepRunId> = BTreeMap::new();
        for r in self.step_runs.values().filter(|r| r.outcome.is_none()) {
            scanned.entry(r.task).or_insert(r.id);
        }
        if scanned != self.open_runs {
            return Err(format!(
                "open-run index {:?} differs from the step runs {:?}",
                self.open_runs, scanned
            ));
        }
        for t in self.tasks.values() {
            let id = t.id;
            if t.activity != self.derive_activity(t) {
                return Err(format!(
                    "{id}: activity {:?} out of step with state",
                    t.activity
                ));
            }
            if t.landed.is_some() != (t.state == State::Landed) {
                return Err(format!("{id}: landed outcome mismatch"));
            }
            if matches!(t.activity, Activity::Held(_)) && t.state != State::Queued {
                return Err(format!("{id}: held outside queued"));
            }
            if t.decision.is_some() != (t.state == State::NeedsAttention) {
                return Err(format!("{id}: decision/needs-attention mismatch"));
            }
            let open = self
                .step_runs
                .values()
                .filter(|r| r.task == id && r.outcome.is_none());
            let open = open.count();
            if open != usize::from(t.state.is_step()) {
                return Err(format!("{id}: {open} open step runs in {:?}", t.state));
            }
            if t.state.is_terminal() && self.waits.contains_key(&id) {
                return Err(format!("{id}: wait on terminal task"));
            }
            for b in &t.blockers {
                if !self.tasks.contains_key(b) {
                    return Err(format!("{id}: unknown blocker {b}"));
                }
            }
        }
        Ok(())
    }
}
