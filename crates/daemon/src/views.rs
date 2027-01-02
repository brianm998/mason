// SPDX-License-Identifier: GPL-3.0-or-later

//! Server-computed views (Part 16). The daemon publishes ready-made
//! projections so two clients stay affordable: they draw what they are given
//! and send commands, and never re-derive pipeline rules. Every task carries
//! its `allowed_actions`, its "why waiting" text and its progress.

use crate::daemon::{now_ms, Daemon};
use crate::rowreads::RowReads;
use mason_adapter_api::card;
use mason_core::landing_step::{self, place, steps_view, StepId};
use mason_core::owner_action::OWNER_ACTION_WAIT;
use mason_core::*;
use mason_engine::World;
use mason_protocol::*;
use mason_store::state_name;
use std::borrow::Cow;

/// The sections of the sidebar, in order. Needs-you comes first and is not a
/// state of its own: it is `needs_attention`.
pub(crate) const ORDER: [State; 11] = [
    State::NeedsAttention,
    State::Queued,
    State::Exploring,
    State::Developing,
    State::Testing,
    State::Review,
    State::Landing,
    State::Proposed,
    State::Deferred,
    State::Failed,
    State::Landed,
];

/// Failed, landed and canceled start collapsed. (Queued is in queue order;
/// every other section has the task that entered it last on top.)
fn is_history(s: State) -> bool {
    matches!(s, State::Failed | State::Landed | State::Canceled)
}

fn title_of(s: State) -> &'static str {
    match s {
        State::NeedsAttention => "Needs you",
        State::Queued => "Queued",
        State::Exploring => "Exploring",
        State::Developing => "Developing",
        State::Testing => "Testing",
        State::Review => "Review",
        State::Landing => "Landing",
        State::Proposed => "Proposed",
        State::Deferred => "Deferred",
        State::Failed => "Failed",
        State::Canceled => "Canceled",
        State::Landed => "Landed",
    }
}

/// The text on a count tile: the state name with spaces, except that
/// needs_attention reads "stuck". The sidebar title is separate (`title_of`).
pub(crate) fn tile_label_of(s: State) -> String {
    match s {
        State::NeedsAttention => "stuck".into(),
        _ => state_name(s).replace('_', " "),
    }
}

pub(crate) fn tooltip_of(s: State) -> &'static str {
    match s {
        State::NeedsAttention => {
            "A task has asked you a question, waits for your approval of a change, or waits for steps only you can do."
        }
        State::Queued => {
            "Waiting for a free session or for its turn, or answered by you and waiting for another task."
        }
        State::Exploring => "An agent is reading the repository to plan the work.",
        State::Developing => "An agent is making the change.",
        State::Testing => "Suites are proving the change.",
        State::Review => "A reviewer is looking at the change.",
        State::Landing => "The change is being merged.",
        State::Proposed => "Filed by an agent or a tracker, waiting for your approval.",
        State::Deferred => "Put aside by you. It comes back only when you approve, reject or move it back to Proposed.",
        State::Failed => "Stopped, and needs a decision: retry or cancel.",
        State::Landed => "Merged.",
        State::Canceled => "Stopped on purpose.",
    }
}

pub(crate) fn wants_you(s: State) -> bool {
    matches!(s, State::NeedsAttention | State::Failed | State::Proposed)
}

pub struct Ctx<'a> {
    pub d: &'a Daemon,
    pub w: &'a World,
    pub now: u64,
    /// Task to the tracker issue it was imported from.
    issues: std::collections::HashMap<u64, u64>,
    /// The open owner sessions: by task for the rows, and all of them for the header (s364).
    owner_sessions: Vec<mason_store::owner_sessions::OwnerSessionRow>,
    /// Built once: every step run by task, and the typical span per step.
    runs: RunIndex,
    /// Task to the tasks it blocks, in id order.
    blocks: std::collections::HashMap<TaskId, Vec<u64>>,
    /// The answered cards whose wait is on (task 4302), read once per build.
    answered: crate::deferred::Waits,
    /// The broker's wait reasons, taken once per build.
    waits: std::sync::Arc<std::collections::BTreeMap<TaskId, String>>,
    /// Whether history rows keep their body (default); the sidebar search asks for them.
    pub row_bodies: bool,
    /// The release build for the Release view (0: none).
    pub release: u64,
    /// The diagnosis for the Diagnosis view (empty: none).
    pub diagnosis: String,
    /// The bucket width for the Downloads view (empty: day) and whether it lists other releases.
    pub downloads_by: String,
    pub downloads_other: bool,
    /// The span of the Timeline view in ms (0: 24 hours).
    pub timeline_span_ms: u64,
    /// The task graph's layout choice: empty or `auto`, `timeline`, `board`.
    pub graph_layout: String,
    /// The folds of the task graph the owner opened (#2759).
    pub graph_expanded: Vec<u64>,
    /// The monitor's selected projects for the landing cards (empty: all).
    pub projects: Vec<String>,
    /// Whether the viewer is the owner: the landing card offers a testing pause only to them.
    pub viewer_owner: bool,
    /// The same waits as data, with the queue-held summary (s527).
    wait_view: std::sync::Arc<crate::waitview::WaitsView>,
    /// Tasks the owner made immune to testing (an open `tests:all` debt), read once per build.
    immune: std::collections::HashSet<u64>,
    /// Tasks with their own placement mode (`run_on`), read once per build (#834).
    run_on: std::collections::HashMap<u64, String>,
    /// Developing tasks whose last check failed only tests that are red on develop (#1023).
    red_held: std::collections::BTreeMap<u64, crate::redwatch::Held>,
    /// Per-build bulk reads that stand in for one store query per row. Each is read once, on the
    /// first row that needs it; `per_row` turns them off and every row asks the store itself.
    bulk: Bulk,
}

/// What a build of many rows reads once instead of once per row. Every value is the same
/// answer the per-row query gives, read at one moment of the build.
#[derive(Default)]
struct Bulk {
    /// Rows read for each row separately, as before (tests compare the two).
    off: bool,
    /// Every diagnosis, in id order.
    diagnoses: std::sync::OnceLock<Vec<mason_store::DiagnosisRow>>,
    /// The pending cause rows among them.
    causes: std::sync::OnceLock<Vec<(mason_store::DiagnosisRow, serde_json::Value)>>,
    /// Every proposal by task.
    proposals: std::sync::OnceLock<std::collections::HashMap<u64, mason_store::ProposalRow>>,
    /// Every self-hold by task.
    holds: std::sync::OnceLock<std::collections::HashMap<u64, mason_store::HoldRow>>,
    /// The pauses in force.
    pauses: std::sync::OnceLock<Vec<mason_store::PauseRow>>,
    /// The known-red ledger.
    ledger: std::sync::OnceLock<Vec<mason_store::LedgerRow>>,
    /// Every project's freeze.
    freezes: std::sync::OnceLock<Vec<mason_store::FreezeRow>>,
    /// The newest 200 batches of all projects.
    batches: std::sync::OnceLock<Vec<mason_store::BatchRow>>,
    /// The limits of the classes a row can ask for, taken under one broker lock.
    limits: std::sync::OnceLock<std::collections::BTreeMap<String, u32>>,
    /// The newest launch of the current run of each task in a step, by run.
    launches: std::sync::OnceLock<std::collections::HashMap<u64, mason_store::LaunchRow>>,
    /// The overrides of each task in a step.
    task_overrides: std::sync::OnceLock<std::collections::HashMap<u64, Vec<(String, String)>>>,
    /// The newest step run of each task.
    latest_run: std::sync::OnceLock<std::collections::HashMap<TaskId, u64>>,
    /// Each project's tracker rows and deps, by project id.
    tracker: std::sync::Mutex<
        std::collections::HashMap<String, std::sync::Arc<crate::blockers::TrackerRead>>,
    >,
}

type LogCache = std::collections::HashMap<u64, (Vec<crate::http::LogStamp>, String)>;

/// The state and label of a task's current step, for the view and the live push alike.
pub(crate) fn step_cell(
    activity: &Activity,
    own_command: Option<String>,
    why: impl FnOnce() -> String,
) -> (CellState, String) {
    match activity {
        Activity::Waiting(_) | Activity::Held(_) => (CellState::Hatched, why()),
        _ => match own_command {
            Some(sentence) => (CellState::Hatched, sentence),
            None => (CellState::Part, "running".to_string()),
        },
    }
}

/// The words of what a task waits on that are read from the daemon, not from the task itself,
/// with what kind of wait it is (see `Ctx::why_waiting_kind`).
fn step_wait_words(
    d: &Daemon,
    task: TaskId,
    wait_view: &crate::waitview::WaitsView,
    waits: &std::collections::BTreeMap<TaskId, String>,
    red: impl FnOnce() -> Option<String>,
    now: u64,
) -> Option<(String, &'static str)> {
    // A session waiting at a provider limit says so, with when it should pass (task 1645).
    if let Some(l) = crate::moves::line(d, task.0) {
        return Some((l, "resource"));
    }
    if let Some((_, sentence)) = d.own_command_wait(task) {
        return Some((sentence, "other"));
    }
    // The sentence comes with the structured wait, from the same plan.
    if let Some(i) = wait_view.tasks.get(&task.0) {
        let line = crate::nodewait::line_for(d, i, now).unwrap_or_else(|| i.sentence.clone());
        return Some((line, "resource"));
    }
    if let Some(w) = waits.get(&task) {
        return Some((w.clone(), "resource"));
    }
    red().map(|s| (s, "other"))
}

/// [`step_cell`] for a live push of `step`, without building a view. `None` when `step` is
/// not the task's current one.
pub(crate) fn pushed_step(d: &Daemon, task: TaskId, step: &str) -> Option<(CellState, String)> {
    let w = d.world().ok()?;
    let t = w.tasks.get(&task)?;
    if !t.state.is_step() || t.step != step {
        return None;
    }
    let own = d.own_command_wait(task).map(|x| x.1);
    Some(step_cell(&t.activity, own, || {
        let now = now_ms();
        let red = || {
            let held = crate::redwatch::held(d, &w, now);
            held.get(&task.0).map(crate::redwatch::held_sentence)
        };
        let (view, waits) = (d.broker.wait_view(), d.broker.waits_snapshot());
        match step_wait_words(d, task, &view, &waits, red, now) {
            Some((line, _)) => line,
            None => match &t.activity {
                Activity::Waiting(WaitReason::On(on)) => on.clone(),
                _ => String::new(),
            },
        }
    }))
}

/// Most rows a history section (landed, canceled, failed...) sends. `count`
/// stays the true total; a task past the cap still opens by id.
pub const HISTORY_ROW_CAP: usize = 500;

/// Step runs indexed once per view, so a row costs a lookup and not a scan.
#[derive(Default)]
pub struct RunIndex {
    /// A task's runs, sorted by run id.
    by_task: std::collections::HashMap<TaskId, Vec<StepRun>>,
    /// The latest start among a task's runs.
    last_start: std::collections::HashMap<TaskId, u64>,
    /// Typical (low, high) per project and step name; absent with too few samples.
    typical: std::collections::HashMap<(ProjectId, String), (u64, u64)>,
    /// Runs looked at while building: one visit per run, twice at most.
    pub visits: usize,
}

impl RunIndex {
    /// The index over a world's step runs.
    pub fn of_world(w: &World) -> RunIndex {
        RunIndex::build(w.step_runs.values(), |id| {
            w.tasks.get(&id).map(|t| {
                let over = matches!(t.state, State::Landed | State::Failed);
                (t.project, over.then_some(t.state_entered_at.0))
            })
        })
    }

    /// `task_of` gives a run's project and, for a task that landed or failed, when it did.
    /// A run of an unknown task counts toward no typical time.
    pub fn build<'r>(
        runs: impl Iterator<Item = &'r StepRun>,
        task_of: impl Fn(TaskId) -> Option<(ProjectId, Option<u64>)>,
    ) -> RunIndex {
        let mut ix = RunIndex::default();
        for r in runs {
            ix.visits += 1;
            ix.by_task.entry(r.task).or_default().push(r.clone());
        }
        let mut spans: std::collections::HashMap<(ProjectId, &str), Vec<u64>> = Default::default();
        for (task, rs) in ix.by_task.iter_mut() {
            rs.sort_by_key(|r| r.id);
            ix.visits += rs.len();
            ix.last_start
                .insert(*task, rs.iter().map(|r| r.started_at.0).max().unwrap_or(0));
            let info = task_of(*task);
            // A run ends when the task's next one starts: the earliest start
            // among the runs after it, taken as a suffix minimum. The last run
            // (a successful landing) ends when the task landed or failed.
            let mut next: Option<u64> = None;
            for r in rs.iter().rev() {
                if r.outcome == Some(StepOutcome::Succeeded) && !r.name.is_empty() {
                    if let Some((project, over)) = info {
                        let end = next.or_else(|| over.filter(|at| *at >= r.started_at.0));
                        if let Some(end) = end {
                            spans
                                .entry((project, r.name.as_str()))
                                .or_default()
                                .push(end.saturating_sub(r.started_at.0));
                        }
                    }
                }
                next = Some(next.map_or(r.started_at.0, |n| n.min(r.started_at.0)));
            }
        }
        for ((project, name), v) in spans {
            if let Some(t) = mason_core::progress::middle_half(&v) {
                ix.typical.insert((project, name.to_string()), t);
            }
        }
        ix
    }

    /// The typical (low, high) time of a project's step, when there are enough runs.
    pub fn typical(&self, project: ProjectId, step: &str) -> Option<(u64, u64)> {
        self.typical.get(&(project, step.to_string())).copied()
    }

    /// The upper end of [`RunIndex::typical`].
    pub fn typical_hi(&self, project: ProjectId, step: &str) -> Option<u64> {
        self.typical(project, step).map(|(_, hi)| hi)
    }

    /// When the task's latest step run started (0: none).
    pub fn last_start_of(&self, t: TaskId) -> u64 {
        self.last_start.get(&t).copied().unwrap_or(0)
    }

    fn of_task(&self, t: TaskId) -> &[StepRun] {
        self.by_task.get(&t).map_or(&[], |v| v.as_slice())
    }
}

/// The public page of an issue, when the tracker is GitHub's own.
fn issue_page(d: &Daemon, pid: ProjectId, n: u64) -> String {
    d.project(pid)
        .and_then(|p| p.services.tracker.as_ref())
        .filter(|t| t.api.trim_end_matches('/') == "https://api.github.com")
        .map_or_else(String::new, |t| {
            format!("https://github.com/{}/issues/{n}", t.repo)
        })
}

/// `(done, total, rows)` of an owner-action task's checklist.
pub(crate) type OwnerActionOpen = (u32, u32, Vec<crate::owneraction::Row>);

/// The open items of an owner-action task that waits on the owner now. None for any other task,
/// a paused one (the owner paused it on purpose) and one whose every item is done (it closes
/// after the grace). Reads the presence cache, never a request.
pub(crate) fn owner_action_open(d: &Daemon, w: &World, t: &Task) -> Option<OwnerActionOpen> {
    if t.state != State::Queued
        || t.activity != Activity::Waiting(WaitReason::On(OWNER_ACTION_WAIT.into()))
    {
        return None;
    }
    let items = w.owner_actions.get(&t.id)?;
    let rows = crate::owneraction::rows(d, w, t.id, items);
    let done = rows
        .iter()
        .filter(|r| matches!(r.status, "present" | "ticked"))
        .count() as u32;
    let total = rows.len() as u32;
    (done < total).then_some((done, total, rows))
}

impl RowReads for Ctx<'_> {
    fn limit(&self, class: &str) -> Option<u32> {
        if self.bulk.off {
            return self.d.broker.limit(class);
        }
        self.bulk
            .limits
            .get_or_init(|| {
                // What a row asks for: the check queue's class and the classes waited for.
                let mut names: std::collections::BTreeSet<String> =
                    self.w.waits.values().map(|x| x.class_name()).collect();
                names.insert("test-suite".into());
                self.d.broker.limits(names.iter().map(String::as_str))
            })
            .get(class)
            .copied()
    }

    fn freeze_fix(&self, w: &World, t: &Task) -> bool {
        crate::attention::is_freeze_fix_in(self.d, w, t, now_ms(), &self.ledger(), &self.freezes())
    }

    fn paused(&self, project: &str, what: crate::attention::What) -> Option<mason_store::PauseRow> {
        crate::attention::paused_in(&self.pauses(), project, what).cloned()
    }

    fn last_launch(&self, run: u64) -> Option<mason_store::LaunchRow> {
        if self.bulk.off {
            return self.d.last_launch(run);
        }
        self.bulk
            .launches
            .get_or_init(|| {
                let runs: Vec<u64> = self
                    .step_tasks()
                    .filter_map(|t| crate::launchview::step_run(self.w, t))
                    .collect();
                // In run then launch order, so the last write of a run is its newest launch.
                self.d
                    .store
                    .launches_of_runs(&runs)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|l| (l.run, l))
                    .collect()
            })
            .get(&run)
            .cloned()
    }

    fn answered(&self, task: u64) -> Option<crate::deferred::Wait> {
        self.answered.get(&task).cloned()
    }

    fn task_overrides(&self, task: u64) -> Vec<(String, String)> {
        if self.bulk.off {
            return RowReads::task_overrides(self.d, task);
        }
        self.bulk
            .task_overrides
            .get_or_init(|| {
                let tasks: Vec<u64> = self.step_tasks().map(|t| t.id.0).collect();
                self.d.store.task_overrides_of(&tasks).unwrap_or_default()
            })
            .get(&task)
            .cloned()
            .unwrap_or_default()
    }
}

impl<'a> Ctx<'a> {
    /// The same views as of `now` (a test drives the clock through this).
    pub fn at(mut self, now: u64) -> Ctx<'a> {
        self.now = now;
        self
    }

    pub fn new(d: &'a Daemon, w: &'a World) -> Ctx<'a> {
        let mut issues = std::collections::HashMap::new();
        for p in d.projects().values() {
            for r in d.store.tracker_items(&p.id).unwrap_or_default() {
                issues.insert(r.task, r.number);
            }
        }
        let mut blocks: std::collections::HashMap<TaskId, Vec<u64>> = Default::default();
        for o in w.tasks.values() {
            for b in &o.blockers {
                blocks.entry(*b).or_default().push(o.id.0);
            }
        }
        let now = now_ms();
        Ctx {
            d,
            w,
            now,
            red_held: crate::redwatch::held(d, w, now),
            bulk: Bulk::default(),
            issues,
            owner_sessions: d.store.open_owner_sessions().unwrap_or_default(),
            runs: RunIndex::of_world(w),
            blocks,
            answered: crate::deferred::waits(d, w),
            waits: d.broker.waits_snapshot(),
            row_bodies: true,
            release: 0,
            diagnosis: String::new(),
            downloads_by: String::new(),
            downloads_other: false,
            timeline_span_ms: 0,
            graph_layout: String::new(),
            graph_expanded: vec![],
            projects: vec![],
            viewer_owner: false,
            wait_view: d.broker.wait_view(),
            run_on: d
                .store
                .task_overrides_for_key(mason_definition::layers::RUN_ON)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(t, v)| {
                    crate::place::Mode::parse(&v).map(|m| (t, m.name().to_string()))
                })
                .collect(),
            immune: d
                .store
                .debts(None, true)
                .unwrap_or_default()
                .into_iter()
                .filter(|x| x.scope == crate::suites::ALL_TESTS)
                .map(|x| x.task)
                .collect(),
        }
    }

    /// Read for each row separately, as before the bulk reads (for tests that compare the two).
    pub fn per_row(mut self) -> Self {
        self.bulk.off = true;
        self
    }

    /// The pauses in force, `store.pauses`.
    fn pauses(&self) -> Cow<'_, [mason_store::PauseRow]> {
        self.once(&self.bulk.pauses, || {
            self.d.store.pauses(now_ms()).unwrap_or_default()
        })
    }

    /// `store.ledger()`.
    fn ledger(&self) -> Cow<'_, [mason_store::LedgerRow]> {
        self.once(&self.bulk.ledger, || {
            self.d.store.ledger().unwrap_or_default()
        })
    }

    /// `store.freezes()`.
    fn freezes(&self) -> Cow<'_, [mason_store::FreezeRow]> {
        self.once(&self.bulk.freezes, || {
            self.d.store.freezes().unwrap_or_default()
        })
    }

    /// The newest 200 batches, newest first.
    fn batches(&self) -> Cow<'_, [mason_store::BatchRow]> {
        self.once(&self.bulk.batches, || {
            self.d.store.batches(None, 200).unwrap_or_default()
        })
    }

    /// The rows `read` gives, kept in `cell` for the rest of the build; read every time when
    /// the bulk reads are off.
    fn once<'s, T: Clone>(
        &'s self,
        cell: &'s std::sync::OnceLock<Vec<T>>,
        read: impl FnOnce() -> Vec<T>,
    ) -> Cow<'s, [T]> {
        if self.bulk.off {
            Cow::Owned(read())
        } else {
            Cow::Borrowed(cell.get_or_init(read))
        }
    }

    /// The tasks in a step: the ones whose rows show a launch.
    fn step_tasks(&self) -> impl Iterator<Item = &Task> {
        self.w.tasks.values().filter(|t| t.state.is_step())
    }

    /// `store.diagnoses(Some(task))`.
    fn diagnoses_of(&self, task: u64) -> Vec<mason_store::DiagnosisRow> {
        if self.bulk.off {
            return self.d.store.diagnoses(Some(task)).unwrap_or_default();
        }
        self.bulk
            .diagnoses
            .get_or_init(|| self.d.store.diagnoses(None).unwrap_or_default())
            .iter()
            .filter(|r| r.task == task)
            .cloned()
            .collect()
    }

    /// [`crate::diagcause::open_card_of`].
    fn open_card(&self, t: &Task) -> Option<mason_store::DiagnosisRow> {
        if self.bulk.off {
            return crate::diagcause::open_card_of(self.d, t);
        }
        if !crate::diagcause::serves(t) {
            return None;
        }
        let causes = self.bulk.causes.get_or_init(|| {
            let all = self
                .bulk
                .diagnoses
                .get_or_init(|| self.d.store.diagnoses(None).unwrap_or_default());
            crate::diagcause::causes_in(all.clone())
        });
        crate::diagcause::open_card_in(causes, t)
    }

    /// [`crate::diagnose::pending_for`].
    fn pending_card_row(&self, t: &Task) -> Option<mason_store::DiagnosisRow> {
        if self.bulk.off {
            return crate::diagnose::pending_for(self.d, t);
        }
        let rows = self.diagnoses_of(t.id.0);
        crate::diagnose::pending_in(&rows, t)
            .cloned()
            .or_else(|| self.open_card(t))
    }

    /// `store.proposal(task)`.
    fn proposal_of(&self, task: u64) -> Option<mason_store::ProposalRow> {
        if self.bulk.off {
            return self.d.store.proposal(task).ok().flatten();
        }
        self.bulk
            .proposals
            .get_or_init(|| {
                let mut m = std::collections::HashMap::new();
                for r in self.d.store.proposals().unwrap_or_default() {
                    // The per-row query takes the first row of the task.
                    m.entry(r.task).or_insert(r);
                }
                m
            })
            .get(&task)
            .cloned()
    }

    /// `store.hold(task)`.
    fn hold_of(&self, task: u64) -> Option<mason_store::HoldRow> {
        if self.bulk.off {
            return self.d.store.hold(task).ok().flatten();
        }
        self.bulk
            .holds
            .get_or_init(|| {
                self.d
                    .store
                    .holds()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|h| (h.task, h))
                    .collect()
            })
            .get(&task)
            .cloned()
    }

    /// [`crate::http::latest_run`].
    fn latest_run(&self, id: TaskId) -> u64 {
        if self.bulk.off {
            return crate::http::latest_run(self.w, id);
        }
        self.bulk
            .latest_run
            .get_or_init(|| {
                // Run ids ascend, so the last write for a task is its newest run.
                let mut m = std::collections::HashMap::new();
                for (rid, r) in self.w.step_runs.iter() {
                    m.insert(r.task, rid.0);
                }
                m
            })
            .get(&id)
            .copied()
            .unwrap_or(0)
    }

    /// [`crate::blockers::links`].
    fn blocker_links(&self, t: &Task) -> Vec<crate::blockers::Link> {
        if self.bulk.off {
            return crate::blockers::links(self.d, self.w, t);
        }
        let read = |project: &str| {
            let mut m = self.bulk.tracker.lock().unwrap_or_else(|e| e.into_inner());
            m.entry(project.to_string())
                .or_insert_with(|| {
                    std::sync::Arc::new((
                        self.d.store.tracker_items(project).unwrap_or_default(),
                        self.d.store.tracker_deps(project).unwrap_or_default(),
                    ))
                })
                .clone()
        };
        crate::blockers::links_in(self.d, self.w, t, Some(&read))
    }

    /// A proposed task imported from the tracker: it has its own section.
    fn is_import(&self, t: &Task) -> bool {
        t.state == State::Proposed && self.issues.contains_key(&t.id.0)
    }

    fn project_name(&self, t: &Task) -> String {
        self.w
            .projects
            .get(&t.project)
            .map_or_else(|| "?".into(), |p| p.name.clone())
    }

    fn def_of(&self, t: &Task) -> std::sync::Arc<mason_definition::Definition> {
        self.d
            .pinned_def(&t.def)
            .filter(|_| !t.def.is_empty())
            .unwrap_or_else(|| self.d.current_def(t.project))
    }

    /// What can be done to a task right now. The one list: commands outside
    /// it are refused, and every client draws exactly these buttons.
    pub fn allowed_actions(&self, t: &Task) -> Vec<String> {
        let mut a: Vec<&str> = match t.state {
            State::Proposed => vec!["approve", "defer", "reject", "edit"],
            State::Deferred => vec!["approve", "reject", "undefer"],
            State::Queued => vec!["cancel"],
            State::Exploring | State::Developing | State::Review => {
                vec!["cancel", "retry", "open_session"]
            }
            State::Testing => vec![
                "cancel",
                "retry",
                "skip_test",
                "land_now",
                "force",
                "open_session",
            ],
            State::Landing => {
                let mut a = vec!["cancel", "skip_test", "land_now", "force"];
                // A cause's card for a batch that is stuck (s1176).
                if self.open_card(t).is_some() {
                    a.insert(0, "answer");
                }
                a
            }
            State::NeedsAttention => vec!["answer", "cancel", "retry", "open_session"],
            State::Failed => self.failed_actions(t),
            State::Canceled if t.cancel_keeps_branch => vec!["revive"],
            State::Canceled | State::Landed => vec![],
        };
        if matches!(t.state, State::Proposed | State::Queued) {
            a.push("block");
            if !t.blockers.is_empty() {
                a.push("unblock");
            }
        }
        let waiting_approval =
            t.activity == Activity::Waiting(WaitReason::On(APPROVAL_WAIT.into()));
        if (waiting_approval || self.pending_hold(t).is_some()) && !a.contains(&"approve") {
            a.push("approve");
            // A workflow edit is not rejected here: the task is cancelled or retried (#4255).
            if !crate::selfguard::waits_on_workflows(self.d, t) {
                a.push("reject");
            }
        }
        if t.state.is_step() && t.route.is_some_and(Route::skipped_exploring) {
            a.push("explore_anyway");
        }
        // Immunity to testing (a fast track: tests skipped from develop's checks to landing)
        // can be set once, at any point from approval until the task lands.
        let open = !matches!(
            t.state,
            State::Proposed | State::Deferred | State::Canceled | State::Landed
        );
        if open && !self.immune.contains(&t.id.0) {
            a.push("skip_all_tests");
        }
        a.into_iter().map(String::from).collect()
    }

    /// A failed task's actions: `answer` first when it holds a diagnosis card, and `diagnose`
    /// when one may be asked for (none pending or running, and the budget allows).
    fn failed_actions(&self, t: &Task) -> Vec<&'static str> {
        let rows = self.diagnoses_of(t.id.0);
        let pending = self.pending_card_row(t);
        let mut a = vec![];
        if pending
            .as_ref()
            .and_then(crate::diagnose::row_card)
            .is_some()
        {
            a.push("answer");
        }
        a.extend(["retry", "cancel", "open_session"]);
        if pending.is_none()
            && crate::diagnose::running(self.d, t.id.0).is_none()
            && crate::diagnose::budget(&rows, t.state_entered_at.0).is_ok()
        {
            a.push("diagnose");
        }
        a
    }

    /// What a failed task's row says about its diagnosis: "running", "ready" (it holds a card) or
    /// "" (none, or not a failed task).
    fn diagnosis_state(&self, t: &Task) -> String {
        if t.state != State::Failed {
            return String::new();
        }
        if crate::diagnose::running(self.d, t.id.0).is_some() {
            return "running".into();
        }
        let rows = self.diagnoses_of(t.id.0);
        match crate::diagnose::pending_in(&rows, t).and_then(crate::diagnose::row_card) {
            Some(_) => "ready".into(),
            None => String::new(),
        }
    }

    /// A self-hosting hold nobody has approved yet, for a task still going.
    fn pending_hold(&self, t: &Task) -> Option<mason_store::HoldRow> {
        if !t.state.is_step() {
            return None;
        }
        self.hold_of(t.id.0).filter(|h| h.approved_by.is_none())
    }

    /// Does the task wait for the owner's decision on something other than a question?
    fn needs_approval(&self, t: &Task) -> bool {
        t.state == State::Proposed
            || t.activity == Activity::Waiting(WaitReason::On(APPROVAL_WAIT.into()))
            || self.pending_hold(t).is_some()
    }

    /// See [`owner_action_open`].
    pub(crate) fn owner_action_open(&self, t: &Task) -> Option<OwnerActionOpen> {
        owner_action_open(self.d, self.w, t)
    }

    /// Does the task wait only for steps the owner must do by hand?
    pub(crate) fn waits_on_owner_action(&self, t: &Task) -> bool {
        self.owner_action_open(t).is_some()
    }

    /// Everything that wants the owner and is not a failed or proposed task: the one rule
    /// behind the section, the stuck tile, the header count, Home's list and the task graph.
    pub(crate) fn wants_owner(&self, t: &Task) -> bool {
        self.asks_owner(t) || self.needs_approval(t) || self.waits_on_owner_action(t)
    }

    /// The wait of the task's answered card, if it has one.
    pub(crate) fn answered(&self, t: &Task) -> Option<&crate::deferred::Wait> {
        self.answered.get(&t.id.0)
    }

    /// Has the task a question the owner has not answered?
    fn asks_owner(&self, t: &Task) -> bool {
        t.state == State::NeedsAttention && self.answered(t).is_none()
    }

    /// Is the task in the "Needs you" section: it asked a question, or it waits for the
    /// owner's approval of a held change, or for steps only the owner can do. (Proposed and failed tasks have their own
    /// sections, which are marked as wanting you.) A held task is in a step state, so
    /// without this it counted in the header but never showed in the section or the tile.
    pub(crate) fn needs_you(&self, t: &Task) -> bool {
        self.asks_owner(t)
            || (t.state != State::Proposed && self.needs_approval(t))
            || self.waits_on_owner_action(t)
            || self.circling(t)
    }

    /// Is the develop step going round in circles on the same failing tests (s511)?
    fn circling(&self, t: &Task) -> bool {
        t.state == State::Developing && crate::circling::of_task(self.d, t.id).is_some()
    }

    /// Does the task belong in sidebar section `s`? Each task is in exactly one.
    pub(crate) fn in_section(&self, t: &Task, s: State) -> bool {
        if s == State::NeedsAttention {
            self.needs_you(t)
        } else {
            // An answered question that waits for other tasks is listed with the tasks that
            // wait their turn, so it never drops out of every section.
            let at = if t.state == State::NeedsAttention && self.answered(t).is_some() {
                State::Queued
            } else {
                t.state
            };
            at == s && !self.needs_you(t)
        }
    }

    /// What an owner-action task waits for: its summary, the count and the first open item.
    fn owner_action_need(&self, t: &Task) -> Option<OwnerActionNeed> {
        let (done, total, rows) = self.owner_action_open(t)?;
        let next = rows
            .iter()
            .find(|r| !matches!(r.status, "present" | "ticked"));
        Some(OwnerActionNeed {
            summary: crate::owneraction::summary_of(&t.body),
            done,
            total,
            name: next.map_or_else(String::new, |r| r.item.name.clone()),
            kind: next.map_or_else(String::new, |r| match &r.item.scope {
                mason_core::owner_action::ActionScope::Env(_) => "env".to_string(),
                sc => sc.text(),
            }),
            how: next.map_or_else(String::new, |r| {
                r.item.how.lines().next().unwrap_or("").trim().to_string()
            }),
        })
    }

    /// The trust reviewer's verdict on the change `h` holds (#2941). Only a review of this very
    /// diff counts. `None` for a change nobody reviewed.
    fn review_view(&self, t: &Task, h: &mason_store::HoldRow) -> Option<ReviewView> {
        let r = crate::trustreview::recorded(self.d, t.id.0)?;
        let same = r.hash == h.diff_hash;
        same.then_some(ReviewView {
            verdict: r.verdict,
            model: r.model,
            summary: r.summary,
            concerns: r.concerns,
            recommendation: r.recommendation,
            at: r.at,
        })
    }

    /// The review shown on the task's page: the pending card's, or an approval by the reviewer
    /// (the quiet line). A change the owner approved after an objection shows no review.
    fn review_for_page(&self, t: &Task) -> Option<ReviewView> {
        let h = self.hold_of(t.id.0)?;
        let r = self.review_view(t, &h)?;
        let by_reviewer = h
            .approved_by
            .as_deref()
            .is_some_and(|b| b.starts_with(crate::submit::REVIEWER_PREFIX));
        (h.approved_by.is_none() || (by_reviewer && r.verdict == "approve")).then_some(r)
    }

    /// What the task is waiting on for approval, in full.
    fn approval(&self, t: &Task) -> Option<Approval> {
        let p = self.d.project(t.project);
        let branch = p.map_or_else(String::new, |p| p.branch(t.id.0));
        let diff_command = p.map_or_else(String::new, |p| {
            format!(
                "git -C {} diff {}...{branch}",
                p.path.display(),
                p.base_ref()
            )
        });
        if let Some(h) = self.pending_hold(t) {
            let review = self.review_view(t, &h);
            let (kind, ask) = match review.as_ref().map(|r| r.verdict.as_str()) {
                Some("object") => (
                    "review-objection",
                    "The reviewer objects to a change to MASON's own rules",
                ),
                Some("failed") => (
                    "review-failed",
                    "The reviewer could not judge a change to MASON's own rules",
                ),
                Some(_) => (
                    "review-unsure",
                    "The reviewer wants you to decide a change to MASON's own rules",
                ),
                None => ("hold", "Your approval of a change to MASON's own rules"),
            };
            let waiting_for = if review.is_some() {
                if h.head.is_empty() {
                    ask.to_string()
                } else {
                    format!("{ask}, at {}", mason_core::full_test::short(&h.head))
                }
            } else {
                String::new()
            };
            return Some(Approval {
                review,
                kind: kind.into(),
                waiting_for: if !waiting_for.is_empty() {
                    waiting_for
                } else if h.head.is_empty() {
                    "Your approval of a change to MASON's own rules".into()
                } else {
                    format!(
                        "Your approval of a change to MASON's own rules, at {}",
                        mason_core::full_test::short(&h.head)
                    )
                },
                lines: h
                    .reasons
                    .split("; ")
                    .filter(|l| !l.is_empty())
                    .map(String::from)
                    .collect(),
                diff_hash: h.diff_hash,
                branch,
                diff_command,
            });
        }
        if crate::selfguard::waits_on_workflows(self.d, t) {
            return Some(Approval {
                kind: "approval".into(),
                review: None,
                waiting_for: format!(
                    "Your approval of the workflow edit of task #{}, at the {} step",
                    t.id.0, t.step
                ),
                lines: crate::selfguard::workflow_wait_lines(self.d, t),
                diff_hash: String::new(),
                branch,
                diff_command,
            });
        }
        if t.activity == Activity::Waiting(WaitReason::On(APPROVAL_WAIT.into())) {
            return Some(Approval {
                kind: "approval".into(),
                review: None,
                waiting_for: format!("Your approval at the {} step", t.step),
                lines: vec![],
                diff_hash: String::new(),
                branch,
                diff_command,
            });
        }
        if t.state == State::Proposed {
            return Some(Approval {
                kind: "proposed".into(),
                review: None,
                waiting_for: "Your approval to start this proposed task".into(),
                lines: vec![],
                diff_hash: String::new(),
                branch: String::new(),
                diff_command: String::new(),
            });
        }
        None
    }

    /// A developing task whose last check failed only tests that are red on develop waits in
    /// the class `base-red`, as a task does at the test step: not "developing" (#1023).
    fn red_wait(&self, t: &Task) -> Option<mason_protocol::WaitInfo> {
        let h = self.red_held.get(&t.id.0)?;
        Some(mason_protocol::WaitInfo {
            cause: "base-red".into(),
            resource: "base-red".into(),
            sentence: crate::redwatch::held_sentence(h),
            ..Default::default()
        })
    }

    /// The wait of an agent on a command of its own, which holds no session (1485).
    fn own_command(&self, t: &Task) -> Option<mason_protocol::WaitInfo> {
        let (resource, sentence) = self.d.own_command_wait(t.id)?;
        Some(mason_protocol::WaitInfo {
            cause: "own-command".into(),
            resource,
            sentence,
            ..Default::default()
        })
    }

    pub(crate) fn why_waiting(&self, t: &Task) -> String {
        self.why_waiting_held(t).0
    }

    /// [`Self::why_waiting`], with the task a file hold holds it for when the sentence is the
    /// file hold's (#2253), from one call of `file_hold`.
    pub(crate) fn why_waiting_held(&self, t: &Task) -> (String, Option<TaskId>) {
        let (s, h, _) = self.why_waiting_kind(t);
        (s, h)
    }

    /// What the task waits on, as `TaskRow.waiting_on` says it (#3057): `landing`, `resource`,
    /// `other` or "".
    pub(crate) fn waiting_on(&self, t: &Task) -> String {
        self.why_waiting_kind(t).2.to_string()
    }

    /// [`Self::why_waiting_held`], with what the wait is on: `landing` (a file hold),
    /// `resource` (a slot, CPU, disk, memory, an LLM session the broker holds it for, a provider limit), `other` (a
    /// start time, a red base, the daemon's own command) or "" (not waiting, waiting for the
    /// owner, or held only by `--after` blockers): one call, so the words and the kind agree.
    pub(crate) fn why_waiting_kind(&self, t: &Task) -> (String, Option<TaskId>, &'static str) {
        let plain = |s: String, k: &'static str| (s, None, k);
        if let Some(a) = self.answered(t) {
            return plain(a.text(), "other");
        }
        // An explorer's close says when its window ends, in the task and in every list.
        if t.state == State::NeedsAttention {
            if let Ok(Some(c)) = self.d.store.explore_close(t.id.0) {
                let at = crate::ci_schedule::when_text(c.deadline_ms, self.now);
                return plain(format!("Closes by itself at {at} unless reopened"), "");
            }
        }
        let red = || self.red_wait(t).map(|i| i.sentence);
        let (view, waits) = (&self.wait_view, &self.waits);
        if let Some((line, kind)) = step_wait_words(self.d, t.id, view, waits, red, self.now) {
            return plain(line, kind);
        }
        if t.state == State::Proposed && !t.blockers.is_empty() {
            return plain(
                format!(
                    "Proposed, held behind {}",
                    t.blockers
                        .iter()
                        .map(|b| format!("#{}", b.0))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                "",
            );
        }
        if matches!(t.activity, Activity::Waiting(WaitReason::Slot)) {
            return match self.d.queued_wait_with(self.w, t, self) {
                Some((s, Some(other))) => (s, Some(other), "landing"),
                // Admitted past the freeze is not a wait (#2978).
                Some((s, None)) if s == crate::inflight::FREEZE_ADMIT => (s, None, ""),
                Some((s, None)) => (s, None, "other"),
                // Ready: the next free LLM session claims it. A session it already waits for
                // comes with the broker's wait above.
                None => plain("Waiting for an LLM session to be free".into(), ""),
            };
        }
        match &t.activity {
            Activity::Waiting(WaitReason::On(w)) => {
                let own = w == APPROVAL_WAIT || w == OWNER_ACTION_WAIT;
                plain(w.clone(), if own { "" } else { "other" })
            }
            Activity::Waiting(WaitReason::NotBefore(_)) => {
                plain("Waiting for its start time".into(), "other")
            }
            Activity::Waiting(WaitReason::Owner) => plain("Waiting for your answer".into(), ""),
            Activity::Held(_)
                if crate::blockers::held_line(self.w, t, &self.answered).is_some() =>
            {
                plain(
                    crate::blockers::held_line(self.w, t, &self.answered).unwrap_or_default(),
                    "",
                )
            }
            Activity::Held(by) => plain(
                format!(
                    "Held, blocked by {}",
                    by.iter()
                        .map(|b| format!("#{}", b.0))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                "",
            ),
            Activity::Paused => plain("Paused".into(), ""),
            _ => plain(String::new(), ""),
        }
    }

    /// When the task entered its present state.
    fn state_since(&self, t: &Task) -> u64 {
        self.runs
            .last_start
            .get(&t.id)
            .map_or(t.enqueued_at.0, |s| (*s).max(t.enqueued_at.0))
    }

    /// Typical time in a step, from this project's own history: only with
    /// enough samples to say (five), as `(low, high)` ms (the middle half).
    fn typical(&self, t: &Task) -> Option<(u64, u64)> {
        self.runs.typical(t.project, &t.step)
    }

    fn progress(&self, t: &Task) -> Vec<ProgressCell> {
        let def = self.def_of(t);
        let live = self.d.progress_of_task(t.id);
        let runs = self.runs.of_task(t.id);
        def.steps
            .iter()
            .map(|s| {
                let done = runs
                    .iter()
                    .any(|r| r.name == s.name && r.outcome == Some(StepOutcome::Succeeded));
                let current = t.state.is_step() && t.step == s.name;
                let (state, label) = if current {
                    let own = self.own_command(t).map(|i| i.sentence);
                    step_cell(&t.activity, own, || self.why_waiting(t))
                } else if done {
                    (CellState::Filled, String::new())
                } else {
                    (CellState::Empty, String::new())
                };
                // The current step carries its live record, running or waiting: what it has
                // counted, the output so far and when it last moved.
                if current {
                    if let Some(p) = live.iter().rev().find(|p| p.step == s.name) {
                        return crate::progress::cell_of(p, state, &label);
                    }
                }
                ProgressCell {
                    step: s.name.clone(),
                    state: state as i32,
                    label,
                    ..Default::default()
                }
            })
            .collect()
    }

    /// `row()` for a graph node or a landing item: the same row the sidebar sends, without the
    /// body (the sidebar sends it for search; these views do not need it).
    pub fn card_row(&self, t: &Task) -> TaskRow {
        let mut r = self.row(t);
        r.body.clear();
        r
    }

    pub fn row(&self, t: &Task) -> TaskRow {
        let since = self.state_since(t);
        let in_state = self.now.saturating_sub(since);
        let typical = self.typical(t);
        // Past the typical time, unless the owner holds it from landing (task 4179).
        let slow = typical.is_some_and(|(_, hi)| t.state.is_step() && in_state > hi)
            && self
                .w
                .waits
                .get(&t.id)
                .is_none_or(|x| x.class_name() != crate::landing_hold::CLASS);
        let model = if t.state.is_step() {
            let def = self.def_of(t);
            def.step(&t.step)
                .filter(|s| s.kind == mason_definition::StepType::Agent)
                .map(|s| {
                    s.model
                        .clone()
                        .or_else(|| s.agent.clone())
                        .unwrap_or_else(|| {
                            mason_definition::builtin::default_profile(s.category).to_string()
                        })
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        // What the step really launched (or, before it starts, what it is expected
        // to use). The old `model` above stays as it was for older clients.
        let model_use = crate::launchview::task_use_with(self.d, self.w, t, self);
        let live = self.develop_record(t);
        let active_github = self.active_github(t);
        let mut activity = self
            .d
            .queued_wait_with(self.w, t, self)
            .map(|(text, _)| text)
            .unwrap_or_else(|| crate::http::activity_text(&t.activity));
        if t.state == State::Landing {
            if let Some((mark, state, left)) = crate::landing::force_status(self.d, t.id, self.now)
            {
                let head = mark.head.as_deref().unwrap_or("unbound");
                let time = left.map_or(String::new(), |ms| {
                    format!(", {} min left", ms.div_ceil(60_000))
                });
                activity = format!("Force {state} {head}{time} · {activity}");
            }
        }
        // What "Move to another provider" would do for a session waiting at a limit, decided
        // here by the same code the move command uses.
        let move_offer = crate::moves::offer_in(self.d, self.w, t.id.0);
        TaskRow {
            id: t.id.0,
            key: format!("#{}", t.id.0),
            title: t.title.clone(),
            project: self.project_name(t),
            state: state_name(t.state).to_string(),
            activity,
            why_waiting: self.why_waiting(t),
            waiting_on: self.waiting_on(t),
            wait: self
                .wait_view
                .tasks
                .get(&t.id.0)
                .cloned()
                .map(|mut i| {
                    // A wait for a node's unit says why, who holds it and the estimate (#1260).
                    if let Some(l) = crate::nodewait::line_for(self.d, &i, self.now) {
                        i.sentence = l;
                    }
                    i
                })
                .or_else(|| self.own_command(t))
                .or_else(|| self.red_wait(t)),
            enqueued_ms: t.enqueued_at.0,
            // Whole minutes, so a sidebar that changed in nothing else hashes the same.
            in_state_ms: in_state / 60_000 * 60_000,
            state_since_ms: since,
            account: self.d.account_of_task(t),
            run_on_override: self.run_on.get(&t.id.0).cloned().unwrap_or_default(),
            diagnosis: self.diagnosis_state(t),
            refine: self.issues.get(&t.id.0).and_then(|n| {
                let p = self.d.project(t.project)?;
                crate::refine::row(self.d, t, &p.id, *n)
            }),
            model,
            display: model_use
                .as_ref()
                .map_or_else(String::new, |m| m.display.clone()),
            model_use,
            progress: self.progress(t),
            allowed_actions: self.allowed_actions(t),
            test_immune: self.immune.contains(&t.id.0),
            blockers: t.blockers.iter().map(|b| b.0).collect(),
            last_run: self.latest_run(t.id),
            check: live
                .as_ref()
                .map_or_else(String::new, |p| p.check_short(self.now)),
            doing: live
                .as_ref()
                .map_or_else(String::new, |p| p.doing_text(self.now)),
            owner_session: self
                .owner_sessions
                .iter()
                .find(|s| s.task == Some(t.id.0))
                .map(|s| OwnerSessionInfo {
                    id: s.id,
                    opened_ms: s.opened_ms,
                    last_activity_ms: s.last_ms,
                    turns: s.turns,
                    working: s.state == "working",
                    kind: s.kind.clone(),
                    handoff_app: s.handoff().map_or("", |h| h.0).to_string(),
                    handoff_ms: s.handoff().map_or(0, |h| h.1),
                }),
            blocker_links: self
                .blocker_links(t)
                .into_iter()
                .map(|l| BlockerLink {
                    task: l.task.0,
                    state: state_name(l.state).to_string(),
                    origin: l.origin.to_string(),
                    actions: l.actions.iter().map(|s| s.to_string()).collect(),
                })
                .collect(),
            blocks: self.blocks.get(&t.id).cloned().unwrap_or_default(),
            typical: typical.map_or_else(String::new, |(lo, hi)| {
                format!("usually {} to {} min", lo / 60_000, hi.div_ceil(60_000))
            }),
            badge: crate::task_badge::of(
                self,
                self.d,
                self.w,
                t,
                self.now,
                since,
                slow,
                &typical.map_or_else(String::new, |(lo, hi)| {
                    format!("usually {} to {} min", lo / 60_000, hi.div_ceil(60_000))
                }),
            ),
            // Past the typical time is amber, never red: slow is not broken.
            slow,
            step: t.step.clone(),
            body: t.body.chars().take(2000).collect(),
            proposal: self
                .proposal_of(t.id.0)
                .map_or_else(String::new, |r| crate::proposals::tag(&r)),
            issue: self.issues.get(&t.id.0).copied().unwrap_or(0),
            issue_url: self
                .issues
                .get(&t.id.0)
                .map_or_else(String::new, |n| issue_page(self.d, t.project, *n)),
            active_github,
            move_offered: move_offer.offered,
            move_refusal: move_offer.refusal,
            priority: t.priority.graph_name().to_string(),
        }
    }

    /// The live GitHub runs of a task's current step and of its landing batch (#2663).
    fn active_github(&self, t: &Task) -> Vec<CiLink> {
        let base = crate::github_links::base_for(self.d, &self.project_name(t));
        let mut links = crate::github_links::task_links(self.d, &base, t.id.0);
        let mut on_github = crate::github_links::task_on_github(self.d, t.id.0);
        if t.state == State::Landing {
            let ids =
                |s: &str| -> Vec<u64> { s.split(',').filter_map(|x| x.parse().ok()).collect() };
            let batches = self.batches();
            for b in batches.iter().filter(|b| {
                b.finished_at.is_none()
                    && ids(&b.tasks).contains(&t.id.0)
                    && !ids(&b.landed).contains(&t.id.0)
                    && !ids(&b.parked).contains(&t.id.0)
            }) {
                let members: Vec<u64> = ids(&b.tasks)
                    .into_iter()
                    .filter(|m| !ids(&b.landed).contains(m) && !ids(&b.parked).contains(m))
                    .collect();
                let ci = self
                    .d
                    .landing
                    .ci
                    .get(b.id)
                    .map(|c| crate::batch_ci::to_proto_with(&c, &base));
                let pr = crate::github_links::pr_of(self.d, &members);
                for l in crate::github_links::batch_links(
                    self.d,
                    &base,
                    b.id,
                    &members,
                    &[],
                    ci.as_ref(),
                    &pr,
                ) {
                    if !links.iter().any(|o| o.url == l.url) {
                        links.push(l);
                    }
                }
                on_github |= ci
                    .as_ref()
                    .is_some_and(|c| matches!(c.state.as_str(), "queued" | "running"));
            }
        }
        crate::github_links::check_task(&base, t.id.0, &links, on_github);
        links
    }

    /// The proposal behind a task, if it is one, and where its improvement branch is.
    fn proposal_info(&self, t: &Task) -> Option<ProposalInfo> {
        let r = self.proposal_of(t.id.0)?;
        let channel = crate::improve::switched(self.d)
            .filter(|s| s["task"].as_u64() == Some(r.task))
            .and_then(|s| s["branch"].as_str().map(|b| format!("branch:{b}")))
            .unwrap_or_default();
        Some(ProposalInfo {
            source: r.source,
            severity: r.severity,
            route: r.route,
            evidence: r.evidence,
            text: r.body,
            filed_by: r.filed_by.unwrap_or(0),
            status: r.status,
            reject_reason: r.reject_reason,
            publish_state: r.publish_state,
            access: r.access,
            branch: r.branch,
            pr: r.pr.unwrap_or(0),
            pr_state: r.pr_state,
            channel,
        })
    }

    pub(crate) fn matches(&self, t: &Task, project: &str) -> bool {
        project.is_empty() || self.project_name(t) == project
    }

    /// One banner for each open alert that shows nowhere else (#1259): the alert table's live
    /// rows whose place is `Header`. The text is the alert's own, in full (`one_line` keeps the
    /// rest in `detail`); it is gone with the alert, acknowledged or not.
    fn alert_banners(&self, project: &str) -> Vec<Banner> {
        use mason_core::notify::{place_of, Place};
        let rows = crate::notify::live_alerts(self.d, true).unwrap_or_default();
        let mut out = vec![];
        for a in rows {
            if place_of(&a.key, &a.kind) != Place::Header {
                continue;
            }
            // A project's own alert (`landing:<project id>:<what>`) belongs to that project.
            let pid = a
                .key
                .strip_prefix("landing:")
                .and_then(|r| r.split(':').next())
                .and_then(|n| n.parse::<u64>().ok())
                .map(mason_core::ProjectId);
            let pname = pid.and_then(|p| self.d.project(p)).map(|p| p.id.clone());
            // A hand-off of the recovery agent (`recovery-handoff:<task>:<when>`) is about one
            // task, and its page is where the owner takes it over.
            let task = a
                .key
                .strip_prefix("recovery-handoff:")
                .and_then(|r| r.split(':').next())
                .and_then(|n| n.parse::<u64>().ok());
            if task
                .and_then(|t| self.w.tasks.get(&TaskId(t)))
                .is_some_and(|t| !self.matches(t, project))
            {
                continue;
            }
            // `agent-bin:<project name>`: the owner edits that project's registration.
            let agent_bin = a.key.strip_prefix("agent-bin:");
            if let Some(n) = pname.as_deref().or(agent_bin) {
                if !project.is_empty() && n != project {
                    continue;
                }
            }
            // `notice:<project>/<name>`: an extension's notice, with its button (s1752).
            let notice = a
                .key
                .strip_prefix("notice:")
                .and_then(|r| r.split_once('/'));
            if let Some((np, _)) = notice {
                if !project.is_empty() && np != project {
                    continue;
                }
            }
            let notice_project = a
                .key
                .strip_prefix("notice-failed:")
                .or_else(|| a.key.strip_prefix("notice-approval:"))
                .and_then(|r| r.split_once('/'))
                .map(|(p, _)| p);
            if let Some(np) = notice_project {
                if !project.is_empty() && np != project {
                    continue;
                }
            }
            let mut b = Banner {
                kind: a.kind.clone(),
                text: a.text.clone(),
                command: a.command.clone(),
                target: match task {
                    Some(t) => format!("mason://task/{t}"),
                    None if pid.is_some() => "mason://landing".into(),
                    None => "mason://health".into(),
                },
                ..Default::default()
            };
            if agent_bin.is_some() {
                b.level = "action".into();
            }
            if a.kind == crate::releases::alerts::KIND {
                // The banner opens the build; its line is the text and the rest the detail.
                if let Some(t) = crate::releases::alerts::target_of_key(&a.key) {
                    b.target = t;
                }
                if let Some((line, rest)) = a.text.split_once('\n') {
                    b.text = line.into();
                    b.detail = format!("{line}. {rest}");
                }
            }
            if let Some((np, nn)) = notice {
                let ans = crate::notices::answer(self.d, np, nn).unwrap_or_default();
                b.level = "action".into();
                b.target = String::new();
                b.detail = ans.detail;
                b.action = a.key.clone();
                b.action_label = if ans.action_label.is_empty() {
                    "Open".into()
                } else {
                    ans.action_label
                };
            }
            if notice_project.is_some() && a.kind == "needs_you" {
                b.level = "action".into();
            }
            if a.kind == "tracker" && a.text.contains(crate::tracker::STOPPED) {
                // Stopped for good until the registration changes: the owner edits the file.
                let name = pname.unwrap_or_default();
                let file = self
                    .d
                    .cfg
                    .config_dir
                    .join("projects")
                    .join(format!("{name}.toml"));
                b.level = "action".into();
                b.detail = format!(
                    "{}. Edit {} and run `mason project reload --project {name}`; \
                     the poll tries again at once.",
                    a.text.trim_end_matches('.'),
                    file.display()
                );
            }
            out.push(b);
        }
        out
    }

    // ---- the views ----

    pub fn header(&self, project: &str) -> HeaderView {
        let tasks: Vec<&Task> = self
            .w
            .tasks
            .values()
            .filter(|t| self.matches(t, project))
            .collect();
        let count = |s: State| tasks.iter().filter(|t| self.in_section(t, s)).count() as u32;
        let attention = tasks
            .iter()
            .filter(|t| {
                (wants_you(t.state) && self.answered(t).is_none())
                    || self.needs_approval(t)
                    || self.waits_on_owner_action(t)
                    || self.circling(t)
            })
            .count() as u32;
        let mut banners = vec![];
        for p in self.d.store.pauses(self.now).unwrap_or_default() {
            // A hold for a refused push has its own banner, with the action that fixes it.
            if p.owner == crate::ssh_keys::PAUSE_OWNER {
                continue;
            }
            banners.push(Banner {
                kind: "paused".into(),
                text: format!(
                    "Paused ({}) for {} by {}",
                    p.mode,
                    if p.project.is_empty() {
                        "everything"
                    } else {
                        &p.project
                    },
                    p.owner
                ),
                project: p.project.clone(),
                mode: p.mode.clone(),
                ..Default::default()
            });
        }
        // A pause that has just gone says who lifted it, for ten minutes.
        if let Some(l) = crate::http::last_lift(self.d, self.now) {
            let text = format!(
                "Pause lifted {} by {} via {}",
                crate::update::clock_at(l.at),
                l.who,
                l.via
            );
            banners.push(Banner {
                kind: "pause_lifted".into(),
                detail: format!("{text}: {}", l.what),
                text,
                ..Default::default()
            });
        }
        // A phone asked to pair and the owner has not answered yet. The id rides in `target`.
        for r in self.d.lan.requests.pending() {
            banners.push(Banner {
                kind: "pair_request".into(),
                text: crate::pair_request::banner_text(&r.name, &r.source),
                detail: format!(
                    "'{}' asked from {}. Allow it only if that is your device.",
                    r.name, r.source
                ),
                target: format!("mason://pair-request/{}", r.id),
                ..Default::default()
            });
        }
        // Wrong pairing codes in a flood voided the waiting codes.
        let floods = [
            ("phone pairing", self.d.lan.pair_flood()),
            ("node pairing", self.d.node.pair_flood()),
        ];
        for (what, flood) in floods {
            let Some(f) = flood else { continue };
            let from: Vec<String> = f.iter().map(|(s, n)| format!("{s} ({n})")).collect();
            banners.push(Banner {
                kind: "pair_flood".into(),
                text: format!("{what}: a flood of wrong codes voided the waiting code"),
                detail: format!("Busiest sources: {}. Make a new code.", from.join(", ")),
                ..Default::default()
            });
        }
        for (key, category, text) in crate::ssh_keys::alerts(self.d) {
            let kind = crate::ssh_keys::banner_kind(&key, &category);
            let mut b = Banner {
                kind: kind.into(),
                text,
                ..Default::default()
            };
            // A GitHub https remote can be switched to SSH from the monitor.
            if let Some(project) = key
                .strip_prefix("git-credentials:")
                .or_else(|| key.strip_prefix("push-auth:"))
                .filter(|_| kind == "git_credentials")
            {
                if self.d.projects().values().any(|p| {
                    p.id == project
                        && p.remote
                            .as_deref()
                            .filter(|r| !r.contains([':', '/']))
                            .and_then(|r| crate::ssh_keys::repo_remote_url(&p.path, r))
                            .is_some_and(|u| crate::ssh_keys::ssh_remote_url(&u).is_some())
                }) {
                    b.action_label = "Use SSH instead…".into();
                }
            }
            banners.push(b);
        }
        for (pid, p) in &self.d.projects() {
            if self.d.definition_error(*pid).is_some() {
                banners.push(Banner {
                    kind: "definition".into(),
                    text: format!(
                        "{}: the definition is refused; the last good one is running",
                        p.id
                    ),
                    ..Default::default()
                });
            }
        }
        // The base-branch CI watch: what is red and waiting for agreement, or why it cannot look.
        for (pid, p) in &self.d.projects() {
            if !(project.is_empty() || p.id == project) {
                continue;
            }
            let v = crate::ci_watch::view(self.d, *pid);
            if v["enabled"] != true {
                continue;
            }
            banners.extend(ci_watch_banners(&p.id, &v));
        }
        for f in self.d.store.freezes().unwrap_or_default() {
            if project.is_empty() || f.project == project {
                banners.push(Banner {
                    kind: "landing_frozen".into(),
                    text: format!("Landing is frozen for {}", f.project),
                    detail: freeze_text(&f.project, &f.source, &f.reason),
                    ..Default::default()
                });
            }
        }
        // Known-red debt: the count, and a banner when it is over the ceiling (#2387).
        let (known_red, known_red_max) = {
            let counts = crate::attention::known_red_tally(self.d, self.w, now_ms());
            let mut n = 0u32;
            let mut max = 0u32;
            for p in self.d.projects().values() {
                if !(project.is_empty() || p.id == project) {
                    continue;
                }
                let (c, tests) = counts.get(&p.id).copied().unwrap_or((0, 0));
                let m = crate::attention::known_red_max_of(self.d, &p.id);
                n += c as u32;
                max += m as u32;
                if c > m {
                    banners.push(Banner {
                        kind: "known_red_ceiling".into(),
                        text: format!(
                            "{c} known-red causes ({tests} tests) in {} (ceiling {m})",
                            p.id
                        ),
                        detail: "Landing is frozen until the count is back at the ceiling: fix the tests, or quarantine them as the owner.".into(),
                        ..Default::default()
                    });
                }
            }
            (n, max)
        };
        for (kind, text) in crate::holds::banners(self.d) {
            banners.push(Banner {
                kind,
                text,
                ..Default::default()
            });
        }
        banners.extend(self.alert_banners(project));
        if let Some((session, text)) = crate::health::banner(self.d, &self.owner_sessions) {
            banners.push(Banner {
                kind: "health".into(),
                text,
                session,
                ..Default::default()
            });
        }
        for b in &mut banners {
            if b.level.is_empty() {
                b.level = banner_level(&b.kind).into();
            }
            one_line(b);
        }
        sink_routine(&mut banners);
        HeaderView {
            project: project.to_string(),
            known_red,
            known_red_max,
            project_placements: self
                .d
                .projects()
                .values()
                .map(|p| ProjectPlacement {
                    project: p.id.clone(),
                    placement: Some(crate::place::project_placement(self.d, &p.id)),
                })
                .collect(),
            attention,
            counts: ORDER
                .iter()
                .copied()
                .chain([State::Canceled])
                .map(|s| StateCount {
                    state: state_name(s).into(),
                    count: count(s),
                    wants_you: wants_you(s) && count(s) > 0,
                    tooltip: tooltip_of(s).into(),
                    label: tile_label_of(s),
                })
                .collect(),
            banners,
            update: crate::update::info(self.d),
            open_owner_sessions: self.owner_sessions.len() as u32,
            active_sessions: self
                .owner_sessions
                .iter()
                .map(|s| ActiveSession {
                    id: s.id,
                    task: s.task.unwrap_or(0),
                    kind: s.kind.clone(),
                    label: match s.task {
                        Some(t) if s.kind == crate::owneraction_help::KIND => {
                            self.w.tasks.get(&TaskId(t)).map_or_else(
                                || format!("Help: #{t}"),
                                |x| format!("Help: {}", x.title),
                            )
                        }
                        Some(t) => self
                            .w
                            .tasks
                            .get(&TaskId(t))
                            .map_or_else(|| format!("#{t}"), |x| format!("#{t} {}", x.title)),
                        None if s.kind == "review" => "Pipeline review".to_string(),
                        None if crate::setup_session::of(&s.kind).is_some() => format!(
                            "{}: {}",
                            crate::setup_session::of(&s.kind).map_or("Setup", |k| k.title),
                            s.project
                                .and_then(|p| self.w.projects.get(&ProjectId(p)))
                                .map_or("?", |p| p.name.as_str())
                        ),
                        None if s.kind == crate::newproject_plan::KIND => format!(
                            "Planning: {}",
                            s.project
                                .and_then(|p| self.w.projects.get(&ProjectId(p)))
                                .map_or("?", |p| p.name.as_str())
                        ),
                        None => "Pipeline health".to_string(),
                    },
                    working: s.state == "working",
                    waiting: s.state == "open" && (s.turns > 0 || s.kind == "health"),
                    handoff_app: s.handoff().map_or("", |h| h.0).to_string(),
                    handoff_ms: s.handoff().map_or(0, |h| h.1),
                })
                .collect(),
            projects: self.w.projects.values().map(|p| p.name.clone()).collect(),
            pending_issues: self
                .d
                .projects()
                .iter()
                .filter(|(_, p)| project.is_empty() || p.id == project)
                .flat_map(|(pid, p)| {
                    self.d
                        .tracker
                        .pending(*pid)
                        .into_iter()
                        .map(move |w| PendingIssue {
                            project: p.id.clone(),
                            number: w.number,
                            title: w.title,
                            reason: w.reason,
                            url: issue_page(self.d, *pid, w.number),
                        })
                })
                .collect(),
            candidates: self
                .d
                .projects()
                .iter()
                .filter(|(_, p)| project.is_empty() || p.id == project)
                .flat_map(|(pid, p)| {
                    self.d
                        .tracker
                        .candidates(*pid)
                        .into_iter()
                        .map(move |c| IntakeCandidate {
                            project: p.id.clone(),
                            number: c.number,
                            title: c.title,
                            author: c.author,
                            labels: c.labels,
                            created_ms: c.created_ms,
                            updated_ms: c.updated_ms,
                            url: c.url,
                            reason: c.reason,
                            outsider: c.outsider,
                        })
                })
                .collect(),
            status: if attention == 0 {
                "All quiet".into()
            } else {
                format!(
                    "{attention} need{} you",
                    if attention == 1 { "s" } else { "" }
                )
            },
            self_project: crate::proposals::self_project(self.d)
                .map_or_else(String::new, |(_, p)| p.id.clone()),
        }
    }

    fn section(&self, s: State, project: &str) -> SidebarSection {
        let tasks: Vec<&Task> = self
            .w
            .tasks
            .values()
            .filter(|t| self.in_section(t, s) && self.matches(t, project))
            .filter(|t| !(s == State::Proposed && self.is_import(t)))
            .collect();
        self.section_of(s, tasks)
    }

    /// Proposed tasks the tracker imported: they wait for approval like any
    /// proposal, but come from an outside signal, so they are listed apart.
    fn imports_section(&self, project: &str) -> SidebarSection {
        let tasks: Vec<&Task> = self
            .w
            .tasks
            .values()
            .filter(|t| self.in_section(t, State::Proposed) && self.matches(t, project))
            .filter(|t| self.is_import(t))
            .collect();
        let mut sec = self.section_of(State::Proposed, tasks);
        sec.state = "proposed_imports".into();
        sec.title = "Proposed from the tracker".into();
        sec
    }

    fn section_of(&self, s: State, mut tasks: Vec<&Task>) -> SidebarSection {
        // Queued is the real queue: what the daemon would admit first is on
        // top (tasks that can go, then held/paused/not_before ones, each by
        // `blockers::AdmissionKey`). Every other section has the task that entered it
        // most recently on top, tasks that are not waiting above those that are.
        if s == State::Queued {
            let order = crate::blockers::QueueOrder::of(self.w);
            sort_queued(&mut tasks, |t| order.key(t));
        } else {
            sort_unqueued(&mut tasks);
        }
        SidebarSection {
            state: state_name(s).into(),
            title: title_of(s).into(),
            count: tasks.len() as u32,
            collapsed: is_history(s) || s == State::Deferred,
            rows: tasks
                .iter()
                .take(if is_history(s) {
                    HISTORY_ROW_CAP
                } else {
                    usize::MAX
                })
                .map(|t| {
                    let mut r = self.row(t);
                    if !self.row_bodies && (is_history(s) || s == State::Deferred) {
                        r.body.clear();
                    }
                    r
                })
                .collect(),
        }
    }

    pub fn sidebar(&self, project: &str) -> SidebarView {
        let mut sections: Vec<SidebarSection> = vec![];
        for s in ORDER {
            sections.push(self.section(s, project));
            // Only while there are some, so a project with no tracker sees no new section.
            if s == State::Proposed {
                let imports = self.imports_section(project);
                if imports.count > 0 {
                    sections.push(imports);
                }
            }
        }
        sections.push(self.section(State::Canceled, project));
        SidebarView {
            project: project.to_string(),
            sections,
            pages: ["landing", "usage", "pipeline", "health", "releases"]
                .map(String::from)
                .to_vec(),
        }
    }

    fn card(&self, t: &Task) -> Option<DecisionCard> {
        let (c, hash) = crate::attention::card_of(self.d, t)?;
        Some(DecisionCard {
            ask: c.ask.clone(),
            why: c.why.clone(),
            options: c
                .options
                .iter()
                .enumerate()
                .map(|(i, o)| {
                    let cur = crate::ownersteps::current(self.d, t.id, &hash, &c, i + 1);
                    CardOption {
                        label: o.label.clone(),
                        recommended: o.recommended,
                        who: o.who.name().into(),
                        steps: cur
                            .as_ref()
                            .map(|c| c.steps.iter().map(crate::ownersteps::proto_step).collect())
                            .unwrap_or_default(),
                        steps_version: cur.map_or(0, |c| c.version),
                    }
                })
                .collect(),
            evidence: c.evidence.clone(),
            hash: hash.clone(),
            origin: c.origin.name().into(),
            multi_select: c.multi_select,
            last_refusal: crate::diagnose::pending_for(self.d, t)
                .and_then(|r| crate::diagnose::last_refusal(&r))
                .unwrap_or_default(),
            waiting: self.answered(t).map(|a| CardWait {
                option: a.option as u32 + 1,
                tasks: a.tasks.clone(),
                text: a.chosen_text(),
            }),
        })
    }

    /// The CPU shares, with each task's title filled in.
    pub fn cpu_usage(&self) -> CpuUsage {
        let mut u = self.d.cpu_reading().usage.clone();
        for s in u.shares.iter_mut().filter(|s| s.kind == "task") {
            if let Some(t) = self.w.tasks.get(&TaskId(s.task)) {
                s.title = t.title.clone();
                s.project = self.project_name(t);
            }
        }
        u
    }

    /// The broker's compilation with each holder's project and full title filled
    /// in from the store, looked up by task id (not from home's filtered list).
    fn compilation_named(&self) -> mason_protocol::Compilation {
        let mut c = self.d.broker.compilation();
        for h in c.running.iter_mut().filter(|h| h.task > 0) {
            if let Some(t) = self.w.tasks.get(&TaskId(h.task)) {
                h.project = self.project_name(t);
                h.title = t.title.clone();
            }
        }
        // The shared build directories' `deps` sizes (one stat each), so a bloated one shows.
        for p in self.d.projects().values() {
            if let Some(parent) = crate::taskcache::shared_parent(p) {
                for (name, bytes) in crate::taskcache::shared_deps_sizes(&parent) {
                    c.notes.push(crate::taskcache::deps_note(
                        &format!("{}/{name}", p.id),
                        bytes,
                    ));
                }
            }
        }
        c
    }

    /// The live record of a developing task's current step.
    fn develop_record(&self, t: &Task) -> Option<mason_core::progress::Progress> {
        if t.state != State::Developing {
            return None;
        }
        self.d
            .progress_of_task(t.id)
            .into_iter()
            .rev()
            .find(|p| p.step == t.step)
    }

    /// What most of the waiting work is held by: the scheduler's (an exclusive request, a gate),
    /// or a test that is red on the base for many tasks, whichever holds more of them.
    fn queue_hold(&self, project: &str) -> Option<mason_protocol::QueueHold> {
        let red = self.red_hold(project);
        match (self.wait_view.hold.clone(), red) {
            (Some(h), Some(r)) => Some(if r.waiting > h.waiting { r } else { h }),
            (h, r) => h.or(r),
        }
    }

    /// Tasks waiting because the base is red the same way: one line for all of them.
    fn red_hold(&self, project: &str) -> Option<mason_protocol::QueueHold> {
        let reds = self.d.store.base_reds().ok()?;
        let mut groups: std::collections::BTreeMap<(String, String), Vec<u64>> = Default::default();
        for r in reds {
            let Some(t) = self.w.tasks.get(&TaskId(r.task)) else {
                continue;
            };
            if t.state.is_terminal() || !self.matches(t, project) {
                continue;
            }
            groups
                .entry((r.suite, r.first_error))
                .or_default()
                .push(r.task);
        }
        let ((suite, error), tasks) = groups.into_iter().max_by_key(|(_, t)| t.len())?;
        if tasks.len() < 2 {
            return None;
        }
        let error: String = error.split_whitespace().collect::<Vec<_>>().join(" ");
        let error: String = error.chars().take(120).collect();
        let n = tasks.len();
        Some(mason_protocol::QueueHold {
            kind: "red".into(),
            cause: "red".into(),
            summary: format!(
                "Queue held: `{suite}` is red on develop ({error}); {n} tasks fail the same way."
            ),
            waiting: n as u32,
            tasks: tasks.into_iter().take(20).collect(),
            ..Default::default()
        })
    }

    /// What an agent is doing, for the home page: `working` (it holds its `llm` slot),
    /// `waiting_check` (its `run_check` is queued or out, on GitHub, a node or here) or
    /// `waiting_slot` (its step waits for an `llm` slot), with what it waits for (#1524, see
    /// [`crate::agentwait`]). `None` for a task that is no agent now.
    fn agent_state(
        &self,
        t: &Task,
        llm_holders: &std::collections::HashSet<TaskId>,
        holds: &[crate::remote::RemoteHold],
        runs: &[crate::running::Run],
    ) -> Option<crate::agentwait::Wait> {
        use crate::agentwait::{Check, Inputs, Where};
        use mason_core::checks::CheckPhase;
        if llm_holders.contains(&t.id) {
            return Some(crate::agentwait::Wait {
                state: "working",
                ..Default::default()
            });
        }
        if !t.state.is_step() {
            return None;
        }
        // An agent that gave its session back for a command of its own (1485).
        if let Some((resource, _)) = self.d.own_command_wait(t.id) {
            return Some(crate::agentwait::Wait {
                state: "waiting_slot",
                resource,
                ..Default::default()
            });
        }
        let rec = self.develop_record(t);
        let winfo = self.wait_view.tasks.get(&t.id.0);
        let queue_of = |i: &mason_protocol::WaitInfo, since: u64| crate::agentwait::Queue {
            resource: i.resource.clone(),
            place: i.position,
            holders: {
                let mut v: Vec<String> = vec![];
                for h in &i.holders {
                    let l = if h.task > 0 {
                        format!("#{}", h.task)
                    } else {
                        h.label.clone()
                    };
                    if !v.contains(&l) {
                        v.push(l);
                    }
                }
                v
            },
            use_text: match self.d.broker.limit(&i.resource) {
                Some(l) if !i.resource.starts_with("llm") => {
                    format!("{} of {l}", self.d.broker.used(&i.resource))
                }
                _ => String::new(),
            },
            since_ms: since,
        };
        let wait_since = self.w.waits.get(&t.id).map_or(0, |w| w.since.0);
        let open = rec.as_ref().and_then(|r| r.check_open());
        let last = rec.as_ref().and_then(|r| r.checks.last());
        let check = last.map(|c| Check {
            n: c.n,
            scope: c.scope.clone(),
            phase: c.phase.name().to_string(),
            result: c.result.clone(),
            waited_ms: c.waited_ms,
            ran_ms: c.ran_ms
                + if matches!(c.phase, CheckPhase::Building | CheckPhase::Running) {
                    self.now.saturating_sub(c.phase_ms)
                } else {
                    0
                },
            usual_ms: c.usual_ms,
        });
        let mut i = Inputs {
            now_ms: self.now,
            check,
            ..Default::default()
        };
        let hold = holds.iter().find(|h| h.task == t.id.0 && h.kind == "check");
        let node = runs.iter().find(|r| {
            r.task == Some(t.id.0)
                && r.kind == crate::running::Kind::Check
                && matches!(r.host, crate::running::Host::Node(_))
        });
        let mine: Vec<_> = crate::remote_runs::of_task(&self.d.cfg.hosts_dir(), t.id.0)
            .into_iter()
            .filter(|r| r.kind == "agent check")
            .collect();
        // A step that has not started its agent is queued, not an active model. One that has
        // (it has a live record) and waits for its session comes before the check: the check
        // may be over while the agent still waits to take its slot back. A run that is out on
        // GitHub or a node is a check being waited for.
        if hold.is_none() && node.is_none() {
            rec.as_ref()?;
            if let Some(w) = winfo.filter(|w| w.resource.starts_with("llm")) {
                i.llm = Some(queue_of(w, wait_since));
                return crate::agentwait::assemble(&i, &|n| self.node_name(n));
            }
        }
        if hold.is_none() && node.is_none() && open.is_none() && mine.is_empty() {
            return None;
        }
        // The suites: those out on GitHub, those with a count, and the node's run.
        let subs: Vec<&mason_core::progress::SubProgress> = rec
            .iter()
            .flat_map(|r| r.subs.iter())
            .filter(|s| s.name.starts_with("check "))
            .collect();
        let mut suites: Vec<mason_protocol::AgentSuite> = vec![];
        let mut push = |name: String, state: &str, place: &str| {
            if suites.iter().any(|s| s.name == name) {
                return;
            }
            let wanted = format!("check {name}");
            let (done, total) = subs.iter().find(|s| s.name == wanted).map_or((0, 0), |s| {
                (
                    s.done.value,
                    if s.total.is_real() { s.total.value } else { 0 },
                )
            });
            suites.push(mason_protocol::AgentSuite {
                name,
                state: state.into(),
                done,
                total,
                place: place.into(),
            });
        };
        for r in &mine {
            let name = if r.suite.is_empty() {
                crate::batch_progress::suite_of(&r.id)
            } else {
                r.suite.clone()
            };
            push(name, if r.waiting { "queued" } else { "running" }, "GitHub");
        }
        if let Some(r) = node {
            push(r.name.clone(), "running", &r.host.key());
        }
        for s in &subs {
            let name = s.name.trim_start_matches("check ").to_string();
            let state = if s.total.is_real() && s.total.value > 0 && s.done.value >= s.total.value {
                "passed"
            } else {
                "running"
            };
            i.suite_units.insert(name.clone(), s.unit.clone());
            push(name, state, "");
        }
        i.suites = suites;
        i.waits_for_runner = mine.iter().any(|r| r.waiting);
        i.last_output_ms = rec
            .iter()
            .map(|r| r.alive_ms().max(r.output.last_output_ms))
            .chain(mine.iter().filter_map(|r| r.polled_ms))
            .max()
            .unwrap_or(0);
        if let Some(h) = hold {
            let (mut url, runs_on) = crate::remote::record_view(&h.record);
            if url.is_empty() {
                // GitHub has not made the run yet: the Actions list of its branch.
                let base = crate::github_links::base_for(self.d, &self.project_name(t));
                let ref_name =
                    crate::remote::record_url_ref(&h.record).map_or_else(String::new, |r| r.1);
                url = crate::github_links::actions_url(&base, &ref_name);
            }
            i.running = Some(Where::Github { url, runs_on });
            i.activity = mine
                .iter()
                .find(|r| !r.waiting)
                .map(|r| crate::batch_progress::github_activity(&r.jobs, false))
                .unwrap_or_default();
        } else if let Some(r) = node {
            if let crate::running::Host::Node(n) = &r.host {
                i.running = Some(Where::Node(n.clone()));
            }
        } else if matches!(open, Some(CheckPhase::Building | CheckPhase::Running))
            && !i.waits_for_runner
        {
            i.running = Some(Where::Here);
        } else {
            let since = last
                .filter(|c| c.phase == CheckPhase::Waiting)
                .map_or(wait_since, |c| c.phase_ms);
            if let Some(w) = winfo {
                i.queue = Some(queue_of(w, since));
            } else if open == Some(CheckPhase::Waiting) && !i.waits_for_runner {
                // Waiting with no request anywhere: nothing runs this step (#3297).
                i.nothing_running = Some(since);
            }
        }
        crate::agentwait::assemble(&i, &|n| self.node_name(n))
    }

    /// What one task's agent waits for, for the task page (`mason task show`): the same facts
    /// the home page's agent list shows ([`Self::agent_state`]). `None` unless it waits.
    pub fn agent_wait_of(&self, t: &Task) -> Option<crate::agentwait::Wait> {
        self.agent_wait_with(t, &crate::running::runs(self.d, self.w))
    }

    /// [`Self::agent_wait_of`] given the in-flight runs ([`crate::running::runs`]), for a
    /// caller that has them already.
    pub fn agent_wait_with(
        &self,
        t: &Task,
        runs: &[crate::running::Run],
    ) -> Option<crate::agentwait::Wait> {
        let holders = self.d.broker.llm_holders();
        let holds =
            crate::remote::running_holds(&crate::remote::holds_dir(&self.d.cfg.hosts_dir()));
        self.agent_state(t, &holders, &holds, runs)
            .filter(|w| w.state != "working")
    }

    /// A node's name for its id, the id itself when it is not paired.
    fn node_name(&self, nid: &str) -> String {
        self.d
            .nodes
            .snapshot()
            .0
            .into_iter()
            .find(|r| r.nid == nid)
            .map_or_else(|| nid.to_string(), |r| r.name)
    }

    pub fn home(&self, project: &str) -> HomeView {
        let tasks: Vec<&Task> = self
            .w
            .tasks
            .values()
            .filter(|t| self.matches(t, project))
            .collect();
        let mut attention: Vec<&&Task> = tasks.iter().filter(|t| self.wants_owner(t)).collect();
        attention.sort_by_key(|t| (t.enqueued_at, t.id));
        let mut failed: Vec<&&Task> = tasks.iter().filter(|t| t.state == State::Failed).collect();
        failed.sort_by_key(|t| (std::cmp::Reverse(t.state_entered_at), t.id));
        let (sessions_used, sessions_limit) = self.d.accounts.iter().fold((0, 0), |(u, l), a| {
            let r = crate::sched::llm_resource(&a.name);
            (
                u + self.d.broker.used(&r),
                l + self.d.broker.limit(&r).unwrap_or(0),
            )
        });
        let llm_holders = self.d.broker.llm_holders();
        let holds =
            crate::remote::running_holds(&crate::remote::holds_dir(&self.d.cfg.hosts_dir()));
        let runs = crate::running::runs(self.d, self.w);
        HomeView {
            hosts: self.hosts(project, &runs),
            project: project.to_string(),
            placement: Some(crate::place::global_placement(self.d)),
            project_placement: (!project.is_empty())
                .then(|| crate::place::project_placement(self.d, project)),
            status: self.header(project).status,
            attention: attention
                .iter()
                .map(|t| AttentionItem {
                    task: Some(self.row(t)),
                    card: self.card(t),
                    approval: self.approval(t),
                    owner_action: self.owner_action_need(t),
                    ..Default::default()
                })
                .collect(),
            failed: failed
                .iter()
                .map(|t| {
                    let diagnosing = crate::diagnose::running(self.d, t.id.0).is_some();
                    AttentionItem {
                        task: Some(self.row(t)),
                        card: self.card(t),
                        failure: t.failure.clone().unwrap_or_default(),
                        diagnosing,
                        ..Default::default()
                    }
                })
                .collect(),
            active: tasks
                .iter()
                .filter_map(|t| {
                    let w = self.agent_state(t, &llm_holders, &holds, &runs)?;
                    let r = self.row(t);
                    // A held session is never hidden: with no model on the
                    // row, fall back to its display name, then the step.
                    let model = if !r.model.is_empty() {
                        r.model.clone()
                    } else if !r.display.is_empty() {
                        r.display.clone()
                    } else {
                        t.step.clone()
                    };
                    Some(ActiveModel {
                        model,
                        display: r.display,
                        model_use: r.model_use,
                        project: r.project,
                        task: t.id.0,
                        step: t.step.clone(),
                        state: w.state.into(),
                        place: w.place,
                        runs_on: w.runs_on,
                        run_url: w.run_url,
                        resource: w.resource,
                        check: w.check,
                        scope: w.scope,
                        suites: w.suites,
                        queue: w.queue,
                        queue_place: w.queue_place,
                        queue_holders: w.queue_holders,
                        waited_s: w.waited_s,
                        quiet_s: w.quiet_s,
                        quiet_long: w.quiet_long,
                        summary: w.summary,
                        detail: w.detail,
                    })
                })
                .collect(),
            remote: remote_summary(self.d, &holds),
            runner_pools: runner_pools(self.d),
            developing: {
                let kinds: Vec<mason_core::checks::PhaseKind> = tasks
                    .iter()
                    .filter(|t| t.state == State::Developing)
                    .map(|t| {
                        self.develop_record(t)
                            .map_or(mason_core::checks::PhaseKind::Editing, |p| {
                                p.phase_kind(self.now)
                            })
                    })
                    .collect();
                mason_core::checks::phase_summary(&kinds)
            },
            sessions_used,
            sessions_limit,
            compilation: Some(self.compilation_named()),
            queue_hold: self.queue_hold(project),
            cpu: Some(self.cpu_usage()),
            github: Some(crate::remote_runs::view(
                self.d,
                &|id| {
                    if id == 0 {
                        return None;
                    }
                    let t = self.w.tasks.get(&TaskId(id))?;
                    if !self.matches(t, project) {
                        return None;
                    }
                    let r = self.row(t);
                    Some((r.title, r.state, r.activity, r.project))
                },
                project,
            )),
            stages: [
                State::Exploring,
                State::Developing,
                State::Testing,
                State::Review,
                State::Landing,
            ]
            .iter()
            .map(|s| self.section(*s, project))
            .filter(|s| s.count > 0)
            .collect(),
        }
    }

    /// Every configured host with the runs of `project` (empty: all) on it (#1155).
    fn hosts(&self, project: &str, runs: &[crate::running::Run]) -> Vec<HostView> {
        crate::running::arrange(crate::running::lines(self.d), runs, project)
            .into_iter()
            .map(|(line, runs)| HostView {
                kind: line.kind.into(),
                name: line.name,
                status: line.status,
                runs: runs.iter().map(|r| self.host_run(r)).collect(),
            })
            .collect()
    }

    fn host_run(&self, r: &crate::running::Run) -> HostRun {
        HostRun {
            task: r
                .task
                .and_then(|t| self.w.tasks.get(&TaskId(t)))
                .map(|t| self.row(t)),
            kind: r.kind.label().into(),
            name: r.name.clone(),
            host: r.host.key(),
            since_ms: r.since_ms,
            url: r.url.clone(),
        }
    }

    /// The runs of task `id` that are in flight, wherever they are (#1155).
    pub fn running_on(&self, id: u64) -> Vec<HostRun> {
        self.running_on_in(id, &crate::running::runs(self.d, self.w))
    }

    /// [`Self::running_on`] given the in-flight runs ([`crate::running::runs`]).
    pub fn running_on_in(&self, id: u64, runs: &[crate::running::Run]) -> Vec<HostRun> {
        runs.iter()
            .filter(|r| r.task == Some(id))
            .map(|r| self.host_run(r))
            .collect()
    }

    pub fn task_detail(&self, id: u64) -> Option<TaskDetailView> {
        let t = self.w.tasks.get(&TaskId(id))?;
        let p = self.d.project(t.project);
        let context = crate::context::of_task(self.d, id);
        let mut steps: Vec<StepLine> = self
            .runs
            .of_task(t.id)
            .iter()
            .map(|r| StepLine {
                run: r.id.0,
                name: r.name.clone(),
                category: state_name(r.step).into(),
                attempt: r.attempt,
                outcome: r.outcome.map_or_else(
                    || "running".to_string(),
                    |o| format!("{o:?}").to_lowercase(),
                ),
                started_ms: r.started_at.0,
                launches: crate::launchview::history(self.d, r.id.0),
                context: context.get(&r.id.0).map_or_else(String::new, |f| f.line()),
            })
            .collect();
        steps.sort_by_key(|s| s.run);
        let tail = log_tail(self.d, id);
        let plan =
            std::fs::read_to_string(self.d.cfg.task_dir(id).join("plan.json")).unwrap_or_default();
        let mut plan_view = (!plan.is_empty()).then(|| crate::plan_view::parse_plan(&plan));
        // Develop's status for each criterion, once it has reported (task 1136).
        if let (Some(v), Ok(p), Some(ch)) = (
            plan_view.as_mut(),
            serde_json::from_str::<serde_json::Value>(&plan),
            std::fs::read_to_string(self.d.cfg.task_dir(id).join("change.json"))
                .ok()
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok()),
        ) {
            if crate::criteria::is_graded(&p) {
                v.criteria = crate::criteria::lines(&p, Some(&ch));
            }
        }
        let removes = crate::landing::removals_view(&self.d.cfg.task_dir(id));
        // What the network allowlist refused (s1413), shown with the task's start.
        let blocked: String = crate::jobs::blocked_connections(&self.d.cfg.task_dir(id))
            .iter()
            .map(|l| format!("\n{l}"))
            .collect();
        // Why the branch does not start at the base tip (#4346).
        let started_at_green = std::fs::read_to_string(
            self.d
                .cfg
                .task_dir(id)
                .join(crate::base_verdict::STARTED_AT_FILE),
        )
        .map(|l| format!("\n{l}"))
        .unwrap_or_default();
        Some(TaskDetailView {
            running_on: self.running_on(id),
            diagnosis_running: (t.state == State::Failed)
                .then(|| crate::diagnose::running(self.d, id))
                .flatten()
                .map(|(at, on)| DiagnosisRunning {
                    started_ms: at,
                    ran_on: on,
                }),
            placement: Some(crate::place::task_placement(
                self.d,
                &self.project_name(t),
                id,
            )),
            step_tokens: crate::usage::step_tokens(self.d, id, self.now / 1000),
            ci_links: crate::landing::ci_links_of(&self.d.cfg.task_dir(id))
                .into_iter()
                .map(|l| CiLink {
                    label: l.label,
                    url: l.url,
                    kind: l.kind.into(),
                })
                .collect(),
            cpu_permille: self
                .d
                .cpu_reading()
                .by_task
                .get(&id)
                .map_or(-1, |p| *p as i32),
            row: Some(self.row(t)),
            steps,
            plan,
            plan_view,
            card: self.card(t),
            review_findings: crate::reviewfindings::lines(&self.d.cfg.task_dir(id)),
            protected_approval: self.d.store.protected_approval(id).ok().flatten().is_some(),
            holds: self
                .d
                .project(t.project)
                .and_then(|p| p.self_cfg.as_ref().map(|c| c.holds))
                .map_or("", |h| {
                    if h == crate::config::Holds::Owner {
                        "owner"
                    } else {
                        "review"
                    }
                })
                .to_string(),
            step_phases: self
                .d
                .store
                .step_phases(id)
                .unwrap_or_default()
                .into_iter()
                .map(|p| StepPhase {
                    run: p.run,
                    suite: p.suite,
                    phase: p.phase,
                    start_ms: p.start_ms,
                    end_ms: p.end_ms,
                    granted: p.granted.unwrap_or(0),
                    wanted: p.wanted.unwrap_or(0),
                })
                .collect(),
            closing: self
                .d
                .store
                .closing(id)
                .ok()
                .flatten()
                .map_or_else(String::new, |(_, note)| note),
            debts: self
                .d
                .store
                .debts(Some(id), false)
                .unwrap_or_default()
                .iter()
                .map(|x| self.debt_line(x))
                .collect(),
            log_tail: tail,
            branch: p.map_or_else(String::new, |p| p.branch(id)),
            worktree: p.map_or_else(String::new, |p| {
                p.worktree(&self.d.cfg, id).display().to_string()
            }),
            definition: t.def.clone(),
            failure: t.failure.clone().unwrap_or_default(),
            body: t.body.clone(),
            can_set_priority: t.state.priority_changeable(),
            owner_action: crate::owneraction::items_proto(self.d, self.w, t.id),
            owner_action_closes_at_ms: crate::owneraction::closes_at_ms(self.d, self.w, t.id),
            owner_action_summary: if self.w.owner_actions.contains_key(&t.id) {
                crate::owneraction::summary_of(&t.body)
            } else {
                String::new()
            },
            route: match t.route {
                None => String::new(),
                Some(Route::Explore) => "explored first".into(),
                Some(Route::Flag) => "skipped exploring: filed as already explored".into(),
                Some(Route::Clarity) => "skipped exploring: the clarity check passed".into(),
                Some(Route::Classifier) => {
                    "skipped exploring: the project's classifier said it was clear".into()
                }
                Some(Route::ExploreAnyway) => "explored, at the owner's request".into(),
            } + &removes
                + &blocked
                + &started_at_green,
            started_at: self
                .runs
                .of_task(t.id)
                .first()
                .map(|r| r.name.clone())
                .unwrap_or_default(),
            explore_returns: t.explore_returns,
            approval: self.approval(t),
            review: self.review_for_page(t),
            proposal: self.proposal_info(t),
            numbers: self
                .d
                .number_lines(t)
                .into_iter()
                .map(|n| NumberLine {
                    kind: n.kind,
                    number: n.number,
                    released: n.released,
                    path: n.path,
                    source: n.source,
                })
                .collect(),
        })
    }

    /// The one project a view is about: the subscription's `project`, else the only selected one.
    fn single_project(&self, project: &str) -> String {
        if !project.is_empty() {
            project.to_string()
        } else if self.projects.len() == 1 {
            self.projects[0].clone()
        } else {
            String::new()
        }
    }

    pub fn landing(&self, project: &str) -> LandingView {
        self.landing_scoped(project, &self.projects)
    }

    /// The landing view for `project` among the selected `projects` (empty: all of them).
    pub(crate) fn landing_scoped(&self, project: &str, projects: &[String]) -> LandingView {
        let in_scope = |p: &str| {
            (project.is_empty() || p == project)
                && (projects.is_empty() || projects.iter().any(|x| x == p))
        };
        let freezes: Vec<FreezeLine> = self
            .freezes()
            .iter()
            .filter(|f| in_scope(&f.project))
            .map(|f| self.freeze_line(f))
            .collect();
        let mut modes = vec![];
        let mut cards: Vec<ProjectLanding> = vec![];
        let mut trackers = vec![];
        let mut idle = 0;
        let mut running_total = 0;
        for (pid, p) in &self.d.projects() {
            if !in_scope(&p.id) {
                continue;
            }
            let tracker = crate::tracker::state_line(self.d, *pid);
            trackers.push(tracker.clone());
            let project_idle = self.d.landing().idle_ms(*pid);
            idle += project_idle;
            running_total += self.d.landing().running_batches(*pid);
            let cfg = crate::landing::load_config(self.d, *pid);
            let known = crate::known_red_view::develop_known(self.d, self.w, *pid);
            cards.push(ProjectLanding {
                project: p.id.clone(),
                tracker,
                queue_idle_ms: project_idle,
                max_size: cfg.as_ref().map_or(0, |c| c.max_size as u32),
                window_s: cfg.as_ref().map_or(0, |c| c.window.as_secs()),
                parallel: cfg.as_ref().map_or(0, |c| c.parallel as u32),
                develop_red: known.red.map(|r| r.line()).unwrap_or_default(),
                develop_flaky: known.flaky,
                develop_confirming: known.confirming.map(|c| c.line()).unwrap_or_default(),
                ..Default::default()
            });
            modes.push(match cfg {
                Ok(ref c) => {
                    let mut s = format!("{}: {}", p.id, c.mode.name());
                    if !c.window.is_zero() {
                        s.push_str(&format!(", window {}s", c.window.as_secs()));
                    }
                    if c.max_size > 0 {
                        s.push_str(&format!(", up to {} per batch", c.max_size));
                    }
                    if c.parallel > 1 {
                        s.push_str(&format!(", {} batches at once", c.parallel));
                    }
                    if c.speculate > 1 {
                        s.push_str(&format!(", up to {} stacked", c.speculate));
                    }
                    if let Some(n) = crate::landing::speculation_note(self.d, *pid, c) {
                        s.push_str(&format!(", {n}"));
                    }
                    if let Some(n) = crate::landing::batch_size_note(self.d, *pid, c) {
                        s.push_str(&format!(", {n}"));
                    }
                    if let Some(n) = crate::landing::unproven_note(self.d, *pid, c) {
                        s.push_str(&format!(", {n}"));
                    }
                    if let Some(n) = crate::landing::combine_note(self.d, *pid) {
                        s.push_str(&format!(", {n}"));
                    }
                    s
                }
                Err(ref e) => e.clone(),
            });
            if let (Some(c), Some(m)) = (cards.last_mut(), modes.last()) {
                c.mode = m.clone();
                c.mode_error = mode_error(&cfg);
            }
        }
        // A batch in its post-land tier has a finished row but still holds its slot: live.
        let open_step: Vec<u64> = self.d.store.batches_with_open_step().unwrap_or_default();
        let live: std::collections::BTreeSet<u64> = self
            .batches()
            .iter()
            .filter(|b| b.finished_at.is_none() || open_step.contains(&b.id))
            .map(|b| b.id)
            .collect();
        let mut histories = std::collections::HashMap::new();
        let in_flight = crate::running::runs(self.d, self.w);
        let mut view = LandingView {
            project: project.to_string(),
            debts: self
                .d
                .store
                .debts(None, true)
                .unwrap_or_default()
                .iter()
                .filter(|x| in_scope(&x.project))
                .map(|x| self.debt_line(x))
                .collect(),
            frozen: !freezes.is_empty(),
            note: if !freezes.is_empty() {
                let scope: Vec<String> = self
                    .d
                    .projects()
                    .iter()
                    .filter(|(_, p)| in_scope(&p.id))
                    .map(|(_, p)| p.id.clone())
                    .collect();
                freeze_note(&freezes, &scope)
            } else if running_total > 0 {
                format!("{running_total} batch(es) landing now.")
            } else {
                String::new()
            },
            queue: self
                .w
                .tasks
                .values()
                .filter(|t| t.state == State::Landing && self.matches(t, project))
                .map(|t| self.row(t))
                .collect(),
            items: self.landing_items(project),
            modes,
            trackers,
            batches: self
                .batches()
                .iter()
                .take(40)
                .filter(|b| in_scope(&b.project))
                .take(12)
                .map(|b| self.batch_line(b, &live, &mut histories, &in_flight))
                .collect(),
            freezes,
            queue_idle_ms: idle,
            cards: vec![],
            drain: String::new(),
            drain_since_ms: 0,
        };
        if let Some((line, since)) = crate::update::drain_page_line(self.d) {
            view.drain = line;
            view.drain_since_ms = since;
        }
        view.cards = self.cards(cards, &view, &live, &mut histories, &in_flight);
        view
    }

    /// What the current step of a batch waits on: the freeze, or CI that is queued or running.
    fn step_waiting(&self, b: &mason_store::BatchRow) -> String {
        if self.freezes().iter().any(|f| f.project == b.project) {
            "the freeze on landing".to_string()
        } else {
            self.d
                .landing
                .ci
                .get(b.id)
                .map(|c| crate::batch_ci::to_proto(&c))
                .filter(|c| matches!(c.state.as_str(), "queued" | "running"))
                .map(|c| format!("CI {}", c.state))
                .unwrap_or_default()
        }
    }

    /// "behind batch #N, step suites 3 of 5, 12 min" for a queued task behind batch `b`.
    fn ahead_why(&self, b: &mason_store::BatchRow) -> Option<String> {
        let entries =
            crate::landing::step_entries(&self.d.store.batch_steps(b.id).unwrap_or_default());
        let views = steps_view(&entries);
        let mut cur = current_step(&entries, &views, String::new())?;
        note_step(&mut cur, b.id, &[]);
        Some(crate::landing_stuck::behind_text(
            b.id,
            &cur.id,
            cur.progress.as_ref().map(|p| (p.done, p.total)),
            self.now.saturating_sub(cur.entered_ms),
        ))
    }

    /// Judge an open batch's current step ([`crate::landing_stuck`]): put its usual time on the
    /// step and, when the step is stuck or warns, its reason on the batch's state.
    fn judge_step(
        &self,
        b: &mason_store::BatchRow,
        info: &mut BatchInfo,
        cur: &mut BatchCurrentStep,
        stuck_step: &mut String,
    ) -> Option<crate::landing_stuck::Verdict> {
        let runs: Vec<String> = info
            .suites
            .iter()
            .map(crate::batch_progress::line)
            .collect();
        let a = crate::landing_stuck::assess(self.d, b, cur, &runs, info.limit_ms, self.now);
        cur.typical_ms = a.typical_ms.unwrap_or(0);
        let v = a.verdict?;
        info.state.severity = if v.severity == "stuck" {
            "stuck"
        } else {
            "warn"
        };
        info.state.reason = if info.state.reason.is_empty() {
            v.reason.clone()
        } else {
            format!("{}; {}", v.reason, info.state.reason)
        };
        stuck_step.clone_from(&v.stuck_step);
        Some(v)
    }

    /// Judge every open batch, oldest first so a stacked one sees the batch ahead, and raise,
    /// log and clear the `landing-stuck` alerts (#2659).
    pub fn sweep_stuck(&self) {
        let mut open: Vec<_> = self
            .batches()
            .iter()
            .filter(|b| b.finished_at.is_none())
            .cloned()
            .collect();
        open.sort_by_key(|b| b.id);
        let mut histories = std::collections::HashMap::new();
        let in_flight = crate::running::runs(self.d, self.w);
        let mut judged = vec![];
        for b in &open {
            let mut info = self.batch_info(b, &mut histories, &in_flight);
            let entries =
                crate::landing::step_entries(&self.d.store.batch_steps(b.id).unwrap_or_default());
            let views = steps_view(&entries);
            let Some(mut cur) = current_step(&entries, &views, self.step_waiting(b)) else {
                continue;
            };
            note_step(&mut cur, b.id, &info.suites);
            let mut stuck_step = String::new();
            let v = self.judge_step(b, &mut info, &mut cur, &mut stuck_step);
            judged.push((b.project.clone(), b.id, v));
        }
        crate::landing_stuck::sweep(self.d, &judged);
    }

    /// One batch as the client draws it.
    fn batch_line(
        &self,
        b: &mason_store::BatchRow,
        live: &std::collections::BTreeSet<u64>,
        histories: &mut std::collections::HashMap<String, PhaseHistory>,
        in_flight: &[crate::running::Run],
    ) -> BatchLine {
        let ids = |s: &str| -> Vec<u64> { s.split(',').filter_map(|x| x.parse().ok()).collect() };
        let info = self.batch_info(b, histories, in_flight);
        let base = crate::github_links::base_for(self.d, &b.project);
        let ci = self
            .d
            .landing
            .ci
            .get(b.id)
            .map(|c| crate::batch_ci::to_proto_with(&c, &base));
        let (landed, parked) = (ids(&b.landed), ids(&b.parked));
        let members: Vec<u64> = ids(&b.tasks)
            .into_iter()
            .filter(|t| !landed.contains(t) && !parked.contains(t))
            .collect();
        let open = b.finished_at.is_none();
        let pr_url = if open {
            crate::github_links::pr_of(self.d, &members)
        } else {
            String::new()
        };
        let github_links = if open {
            crate::github_links::batch_links(
                self.d,
                &base,
                b.id,
                &members,
                &info.suites,
                ci.as_ref(),
                &pr_url,
            )
        } else {
            vec![]
        };
        let entries =
            crate::landing::step_entries(&self.d.store.batch_steps(b.id).unwrap_or_default());
        let views = steps_view(&entries);
        let waiting = self.step_waiting(b);
        let mut current_step = current_step(&entries, &views, waiting);
        if let Some(cur) = current_step.as_mut().filter(|_| open) {
            note_step(cur, b.id, &info.suites);
            // A step that plans no suites still says what its waiting run waits for (#2770).
            if cur.waiting.is_empty() {
                if let Some(w) = info.suites.iter().find(|s| !s.waiting.is_empty()) {
                    cur.waiting = w.waiting.clone();
                }
            }
        }
        // Stuck is judged per step (#2659); the verdict replaces the phase's only when it
        // has one. Display only.
        let mut info = info;
        let mut stuck_step = String::new();
        if let Some(cur) = current_step.as_mut().filter(|_| open) {
            self.judge_step(b, &mut info, cur, &mut stuck_step);
        }
        // The round limit is landing's, known while the batch runs.
        let round_limit = if open {
            crate::batch_progress::round_limit(b.id)
        } else {
            0
        };
        let split_started = crate::batch_progress::split_started(b.id)
            || !self
                .d
                .store
                .batch_splits(b.id)
                .unwrap_or_default()
                .is_empty();
        let estimate = if open {
            crate::landing_eta::for_batch(
                self.d,
                b,
                &entries,
                &info.suites,
                crate::daemon::now_ms(),
            )
        } else {
            None
        };
        let line = BatchLine {
            id: b.id,
            project: b.project.clone(),
            phase: b.phase.clone(),
            tasks: ids(&b.tasks),
            landed: ids(&b.landed),
            parked: ids(&b.parked),
            note: b.note.clone(),
            running: live.contains(&b.id),
            allowed_actions: batch_actions(&b.phase, live.contains(&b.id)),
            ci,
            state_text: info.state.text,
            severity: info.state.severity.into(),
            severity_reason: info.state.reason,
            phase_ms: info.phase_ms,
            typical_ms: info.typical_ms.unwrap_or(0),
            // 0 until a split search has started: the verification round is `verify_round`.
            split_round: if split_started { b.round as u32 } else { 0 },
            verify_round: b.round as u32,
            round_limit,
            stuck_step,
            remaining: info.state.remaining as u32,
            members: info.members,
            held_back: info.held_back,
            phase_words: info.state.phase_words,
            suites: info.suites,
            last_progress_ms: info.last_progress_ms,
            github_links,
            pr_url,
            current_step,
            steps: step_lines(&views, &entries),
            eta_text: estimate
                .as_ref()
                .map(|e| e.text.clone())
                .unwrap_or_default(),
            eta_green_ms: estimate.as_ref().and_then(|e| e.green_ms).unwrap_or(0),
            eta_red_round_ms: estimate.as_ref().and_then(|e| e.red_round_ms).unwrap_or(0),
            fix_line: String::new(),
            rung_line: String::new(),
            ..Default::default()
        };
        let line = {
            let mut line = line;
            if open {
                (line.plan_note, line.held_out) = self
                    .d
                    .landing()
                    .plan_of(&ids(&b.tasks))
                    .unwrap_or_else(|| self.plan_note_of(&b.project, &members));
                self.badge_batch(b, &mut line);
            }
            let (_, fixes, live, rungs) = self.fix_view(b);
            line.fix_line = crate::fixvisible::fix_line(live.as_ref(), &fixes);
            line.rung_line = crate::fixvisible::rung_line(&rungs, &fixes);
            line.card_text = card_text(&line, open, &self.base_branch(&b.project));
            line.card_progress = card_progress(line.current_step.as_ref());
            line
        };
        if open {
            crate::github_links::check_batch(&base, &line);
        }
        line
    }

    /// The name of the project's base branch.
    fn base_branch(&self, project: &str) -> String {
        self.d
            .projects()
            .values()
            .find(|p| p.id == project)
            .map(|p| p.base.clone())
            .unwrap_or_default()
    }

    /// How an open batch was chosen, and how many waiting tasks it holds out (#2826), from the
    /// project's conflict graph as it is now: for a batch whose note was not kept (formed before
    /// a restart).
    fn plan_note_of(&self, project: &str, members: &[u64]) -> (String, u32) {
        let Some(pid) = self.d.project_id_by_name(project) else {
            return Default::default();
        };
        let cfg = crate::landing::load_config(self.d, pid).ok();
        let graph = crate::landing::conflict_graph(self.d, pid, cfg.as_ref(), false);
        let waiting: Vec<u64> = self.d.landing().queued(pid).iter().map(|t| t.0).collect();
        graph.plan_note(members, &waiting)
    }

    /// A running batch's lane, priority, place among the running ones and the queued tasks it
    /// keeps out (#2958).
    fn badge_batch(&self, b: &mason_store::BatchRow, line: &mut BatchLine) {
        let Some(pid) = self
            .d
            .projects()
            .iter()
            .find(|(_, p)| p.id == b.project)
            .map(|(i, _)| *i)
        else {
            return;
        };
        let running = crate::landing::running_footprints(self.d, pid);
        if let Some((_, fp)) = running.iter().find(|(id, _)| *id == b.id) {
            line.lane = fp.lane.name().into();
            line.lane_text = fp.lane.badge().into();
        }
        let mut ids: Vec<u64> = running.iter().map(|(id, _)| *id).collect();
        ids.sort_unstable();
        let best = line
            .tasks
            .iter()
            .filter_map(|t| self.w.tasks.get(&TaskId(*t)))
            .map(|t| t.priority)
            .min();
        let prio = match best {
            Some(Priority::Urgent) => "urgent",
            Some(Priority::High) => "high",
            Some(Priority::Normal) => "normal",
            Some(Priority::Low) => "low",
            None => "",
        };
        line.priority = prio.into();
        if let Some(p) = ids.iter().position(|id| *id == b.id) {
            let mut t = format!("running {} of {}", ordinal_word(p + 1), ids.len());
            if !prio.is_empty() {
                t.push_str(&format!(" · {prio} priority"));
            }
            line.rank_text = t;
        }
        let extras = crate::landing::plan_extras(self.d, pid, &[]);
        line.kept_apart = keeps_out(&extras.from_running, b.id);
    }

    /// The batch as one thing (s788): its state in words, severity, time in the phase and the
    /// phase's usual time, what its runs are doing (s1444) and each member's standing.
    /// `histories` caches a project's recorded phase entries across the batches of one view;
    /// `in_flight` is [`crate::running::runs`].
    fn batch_info(
        &self,
        b: &mason_store::BatchRow,
        histories: &mut std::collections::HashMap<String, PhaseHistory>,
        in_flight: &[crate::running::Run],
    ) -> BatchInfo {
        let h = histories.entry(b.project.clone()).or_insert_with(|| {
            let rows = self
                .d
                .store
                .batch_phases(&b.project, 30)
                .unwrap_or_default();
            let finished = self
                .d
                .store
                .batches(Some(&b.project), 30)
                .unwrap_or_default()
                .iter()
                .filter_map(|x| x.finished_at.map(|f| (x.id, f)))
                .collect();
            PhaseHistory { rows, finished }
        });
        let frozen = self.freezes().iter().any(|f| f.project == b.project);
        let held = self.d.store.batch_held_back(b.id).unwrap_or_default();
        let live = (b.finished_at.is_none() && has_run_to_watch(&b.phase)).then(|| {
            let ids =
                |s: &str| -> Vec<u64> { s.split(',').filter_map(|x| x.parse().ok()).collect() };
            let out: Vec<u64> = ids(&b.landed).into_iter().chain(ids(&b.parked)).collect();
            let members: Vec<u64> = ids(&b.tasks)
                .into_iter()
                .filter(|t| !out.contains(t) && !held.iter().any(|r| r.task == *t))
                .collect();
            crate::batch_progress::collect(
                self.d,
                &b.project,
                b.id,
                &members,
                entered_phase(b, h),
                in_flight,
            )
        });
        let forming = (b.phase == "forming" && b.finished_at.is_none())
            .then(|| self.d.landing().forming_of(b.id))
            .flatten();
        // A batch waiting for the one ahead has no time of its own to judge (#3231).
        let waiting_ahead = b.finished_at.is_none()
            && self
                .d
                .store
                .batch_steps(b.id)
                .ok()
                .map(|rows| crate::landing::step_entries(&rows))
                .and_then(|e| {
                    mason_core::landing_step::current(&e)
                        .map(|c| c.step == mason_core::landing_step::StepId::WaitingAhead)
                })
                .unwrap_or(false);
        describe_batch_with(
            b,
            h,
            live.as_ref(),
            frozen,
            &held,
            self.now,
            forming,
            waiting_ahead,
        )
    }

    /// Each landing task's status: in a running batch (phase, CI, time) or queued (position and
    /// why). Read through existing accessors; nothing is changed.
    pub(crate) fn landing_items(&self, project: &str) -> Vec<TaskLanding> {
        let batches = self.batches();
        let freezes = self.freezes();
        let ids = |s: &str| -> Vec<u64> { s.split(',').filter_map(|x| x.parse().ok()).collect() };
        let mut out = vec![];
        for (pid, p) in &self.d.projects() {
            if !project.is_empty() && p.id != project {
                continue;
            }
            let live: Vec<_> = batches
                .iter()
                .filter(|b| b.project == p.id && b.finished_at.is_none())
                .collect();
            let frozen = freezes
                .iter()
                .find(|f| f.project == p.id)
                .map(|f| f.fix_task);
            let cfg = crate::landing::load_config(self.d, *pid).ok();
            let mut seen = std::collections::BTreeSet::new();
            for b in &live {
                let (index, phase) = batch_phase(&b.phase);
                let entries = crate::landing::step_entries(
                    &self.d.store.batch_steps(b.id).unwrap_or_default(),
                );
                let step = landing_step::current(&entries).map_or(StepId::Forming, |e| e.step);
                let ci = self
                    .d
                    .landing
                    .ci
                    .get(b.id)
                    .map(|c| crate::batch_ci::to_proto(&c).state)
                    .unwrap_or_default();
                let done: Vec<u64> = ids(&b.landed).into_iter().chain(ids(&b.parked)).collect();
                for id in ids(&b.tasks).into_iter().filter(|i| !done.contains(i)) {
                    let Some(t) = self.w.tasks.get(&TaskId(id)) else {
                        continue;
                    };
                    seen.insert(id);
                    out.push(TaskLanding {
                        task: id,
                        key: format!("#{id}"),
                        title: t.title.clone(),
                        project: p.id.clone(),
                        status: "in_batch".into(),
                        batch: b.id,
                        phase: phase.into(),
                        phase_index: index,
                        step_id: step.id().into(),
                        step_name: step.name().into(),
                        phase_total: LANDING_PHASES,
                        phase_ms: self.now.saturating_sub(b.at),
                        standing: held_standing(
                            &self.d.store.batch_held_back(b.id).unwrap_or_default(),
                            id,
                        )
                        .unwrap_or_else(|| {
                            member_standing(&b.phase, id, &ids(&b.landed), &ids(&b.parked))
                        }),
                        ci_state: ci.clone(),
                        allowed_actions: batch_actions(&b.phase, true),
                        row: Some(self.card_row(t)),
                        ..Default::default()
                    });
                }
            }
            let mut position = 0;
            // A red batch left the line: no queued task is behind it.
            let red = self.d.landing().red_batches(*pid);
            let holding: Vec<_> = live.iter().filter(|b| !red.contains(&b.id)).collect();
            let waits = crate::landing::queue_waits(self.d, *pid);
            let graph = crate::landing::conflict_graph(self.d, *pid, cfg.as_ref(), true);
            for id in self.d.landing().queued(*pid) {
                let Some(t) = self.w.tasks.get(&id) else {
                    continue;
                };
                if !seen.insert(id.0) {
                    continue;
                }
                position += 1;
                out.push(TaskLanding {
                    task: id.0,
                    key: format!("#{}", id.0),
                    title: t.title.clone(),
                    project: p.id.clone(),
                    status: "queued".into(),
                    step_id: StepId::Queued.id().into(),
                    step_name: StepId::Queued.name().into(),
                    allowed_actions: vec!["land_now".into()],
                    position,
                    why: with_update_hold(
                        crate::entry_check::queue_status(self.d, *pid, id)
                            .map(String::from)
                            .unwrap_or_else(|| {
                                queued_why_apart(
                                    crate::landing_stuck::with_batch_ahead(
                                        queued_why(
                                            frozen,
                                            false,
                                            holding.len(),
                                            cfg.as_ref().map(|c| (c.parallel, c.window.as_secs())),
                                        ),
                                        holding.last().and_then(|b| self.ahead_why(b)),
                                    ),
                                    frozen.is_some(),
                                    position,
                                    &waits,
                                    id.0,
                                )
                            }),
                        self.d.landing().holds_batch_work(*pid),
                    ),
                    row: Some(self.card_row(t)),
                    conflicts: conflict_infos(&graph, id.0),
                    difficult: graph.difficult.get(&id.0).cloned().unwrap_or_default(),
                    resolved_ahead: graph.ahead.get(&id.0).cloned().unwrap_or_default(),
                    ..Default::default()
                });
            }
        }
        out
    }

    /// A debt as the client draws it.
    pub fn debt_line(&self, x: &mason_store::DebtRow) -> DebtLine {
        let landed = !x.landed.is_empty()
            || self
                .w
                .tasks
                .get(&TaskId(x.task))
                .is_some_and(|t| t.state == State::Landed);
        let (state, state_why) = debt_state_at(
            x,
            crate::suites::debt_running(self.d, x.id),
            landed,
            self.d.debt_pay_queue.position(x.id),
        );
        DebtLine {
            id: x.id,
            task: x.task,
            scope: x.scope.clone(),
            status: x.status.clone(),
            reason: x.reason.clone(),
            deferred: x.deferred,
            project: x.project.clone(),
            created_ms: x.at,
            state,
            state_why,
            last_attempt_ms: x.tried_at,
            last_result: x.last_result.clone(),
            attempts: x.attempts as u32,
            history: debt_history(x),
        }
    }

    /// The unresolved debts (not paid, not waived) of one project, or of all when empty.
    pub fn debt_list(&self, project: &str) -> DebtList {
        DebtList {
            debts: self
                .d
                .store
                .debts(None, true)
                .unwrap_or_default()
                .iter()
                .filter(|x| project.is_empty() || x.project == project)
                .map(|x| self.debt_line(x))
                .collect(),
        }
    }

    /// One card per project from the flat view `v`, which is already scoped.
    fn cards(
        &self,
        mut cards: Vec<ProjectLanding>,
        v: &LandingView,
        live: &std::collections::BTreeSet<u64>,
        histories: &mut std::collections::HashMap<String, PhaseHistory>,
        in_flight: &[crate::running::Run],
    ) -> Vec<ProjectLanding> {
        let ids = self.d.projects();
        for c in &mut cards {
            let Some(pid) = ids.iter().find(|(_, p)| p.id == c.project).map(|(i, _)| *i) else {
                continue;
            };
            c.items = v
                .items
                .iter()
                .filter(|i| i.project == c.project)
                .cloned()
                .collect();
            c.drain_hold = self.drain_hold(pid, v.drain_since_ms);
            crate::testing_pause_view::fill_card(self, pid, c);
            c.freezes = v
                .freezes
                .iter()
                .filter(|f| f.project == c.project)
                .cloned()
                .collect();
            c.debts = v
                .debts
                .iter()
                .filter(|x| x.project == c.project)
                .cloned()
                .collect();
            // Running batches first, closest to landing first, then the latest finished.
            let recent = self
                .d
                .store
                .batches(Some(&c.project), 12)
                .unwrap_or_default();
            c.batches = card_batch_rows(recent, &self.batches(), &c.project, live)
                .iter()
                .map(|b| self.batch_line(b, live, histories, in_flight))
                .collect();
            sort_batch_cards(&mut c.batches);
            let groups = crate::landing::planned_groups(self.d, pid);
            let extras = crate::landing::plan_extras(self.d, pid, &groups);
            let behind = follows_batch(&groups, &crate::landing::queue_waits(self.d, pid));
            let first = self.first_group_starts(
                pid,
                &c.project,
                &c.freezes,
                &groups,
                extras.first_blocker.as_ref(),
            );
            c.holds = self.hold_reasons(pid, &c.project, &c.freezes, !groups.is_empty());
            c.planned = groups
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    let mut line =
                        planned_line(i, g, if i == 0 { first.clone() } else { String::new() });
                    if let Some(n) = behind.get(i).copied().flatten() {
                        // It cannot form when the window ends: it lands on the batch ahead.
                        line.ends_text = format!("after #{n}'s batch lands");
                        line.starts = line.ends_text.clone();
                    }
                    badge_planned(&mut line, i, &groups, &extras);
                    line
                })
                .collect();
            // When each group lands: after the batches running now, a recent batch length each.
            let running: Vec<u64> = c
                .batches
                .iter()
                .filter(|b| b.running && b.eta_green_ms > 0)
                .map(|b| b.eta_green_ms)
                .collect();
            let lands = crate::landing_eta::queue_texts(
                self.d,
                &c.project,
                &crate::landing::group_kinds(self.d, pid, &groups),
                &running,
                crate::daemon::now_ms(),
            );
            for (g, t) in c.planned.iter_mut().zip(lands) {
                g.lands_text = t;
            }
            // The owner closed the window: the first group forms on the next look.
            if self.d.landing().window_close_pending(pid) {
                if let Some(g) = c.planned.first_mut().filter(|g| g.can_close_window) {
                    g.ends_text = "window closed, forming now".into();
                    g.can_close_window = false;
                }
            }
        }
        cards
    }

    /// The card header's hold while a masond update drain holds the project's batches, whatever
    /// else holds it too (#2048). Empty when it does not.
    fn drain_hold(&self, pid: ProjectId, since_ms: u64) -> String {
        if !self.d.landing().holds_batch_work(pid) {
            return String::new();
        }
        let since = if since_ms > 0 {
            format!(" (since {})", crate::update::clock_at(since_ms))
        } else {
            String::new()
        };
        format!("not forming: held for the masond update{since}")
    }

    /// One freeze with its fix task's state and, for a base-CI freeze, the failing run and what
    /// ran since.
    fn freeze_line(&self, f: &mason_store::FreezeRow) -> FreezeLine {
        let fix = f.fix_task.unwrap_or(0);
        let state = (fix > 0)
            .then(|| self.w.tasks.get(&TaskId(fix)))
            .flatten()
            .map(|t| t.state);
        let needs = matches!(state, Some(State::Proposed | State::Deferred));
        let ci = f.source == "ci";
        let (run_url, lifting) = if ci {
            let (url, red_sha, latest) = crate::ci_watch::freeze_evidence(self.d, &f.project);
            (url, lifting_text(&red_sha, latest.as_ref()))
        } else {
            (String::new(), String::new())
        };
        FreezeLine {
            project: f.project.clone(),
            reason: f.reason.clone(),
            fix_task: fix,
            since_ms: f.since,
            fix_task_state: state.map(state_name).unwrap_or_default().to_string(),
            source: f.source.clone(),
            text: freeze_text(&f.project, &f.source, &f.reason),
            fix_note: fix_note(fix, state, ci),
            fix_needs_approval: needs,
            run_url,
            lifting,
        }
    }

    /// Every reason landing is held for the project: freeze, takeover drain, pause, batch cap.
    fn hold_reasons(
        &self,
        pid: ProjectId,
        project: &str,
        freezes: &[FreezeLine],
        queued: bool,
    ) -> Vec<String> {
        let mut out: Vec<String> = freezes
            .iter()
            .map(|f| format!("frozen: {}", f.reason))
            .collect();
        if self.d.landing().holds_batch_work(pid) {
            let why = crate::drainfill::hold_reason(
                self.d.landing().drain_work_window(),
                crate::drainfill::typical_batch(self.d, project),
            );
            out.push(format!("held for the takeover ({why})"));
        }
        if let Some(p) = RowReads::paused(self, project, crate::attention::What::Landing) {
            out.push(format!("paused ({} pause by {})", p.mode, p.owner));
        }
        let running = self
            .d
            .store
            .batches(Some(project), 50)
            .unwrap_or_default()
            .iter()
            .filter(|b| b.finished_at.is_none())
            .count();
        let cap = crate::landing::load_config(self.d, pid)
            .map(|c| c.parallel.max(1))
            .unwrap_or(1);
        if queued && running >= cap {
            out.push(format!("batch cap reached ({running} of {cap} running)"));
        }
        out
    }

    /// When the first planned group is expected to start.
    fn first_group_starts(
        &self,
        pid: ProjectId,
        project: &str,
        freezes: &[FreezeLine],
        groups: &[mason_landing::plan::PlannedGroup],
        blocker: Option<&mason_landing::plan::Blocker>,
    ) -> String {
        use mason_landing::plan::{Blocker, GroupEnd};
        let Some(first) = groups.first() else {
            return String::new();
        };
        if let Some(f) = freezes.first() {
            return if f.fix_task > 0 {
                format!("frozen until #{} lands", f.fix_task)
            } else {
                "frozen until the post-land suites are green".into()
            };
        }
        if self.d.landing().holds_batch_work(pid) {
            let checks = crate::update::running_check_lines(self.d);
            // Why this project's batch is held: what it takes against what the wait has left.
            let why = crate::drainfill::hold_reason(
                self.d.landing().drain_work_window(),
                crate::drainfill::typical_batch(self.d, project),
            );
            return if checks.is_empty() {
                format!("held for the takeover ({why})")
            } else {
                format!(
                    "held for the takeover ({why}); waiting for: {}",
                    checks.join(", ")
                )
            };
        }
        let running: Vec<u64> = self
            .d
            .store
            .batches(Some(project), 50)
            .unwrap_or_default()
            .iter()
            .filter(|b| b.finished_at.is_none())
            .map(|b| b.id)
            .collect();
        let cap = crate::landing::load_config(self.d, pid)
            .map(|c| c.parallel.max(1))
            .unwrap_or(1);
        if let Some(Blocker::Overlap { batch, .. }) = blocker {
            // A running batch shares a file or suite with the group: it waits for that one.
            return format!("after batch #{batch} lands");
        }
        if running.len() >= cap {
            // The oldest running batch lands first.
            let oldest = running.iter().min().copied().unwrap_or(0);
            return format!("after batch #{oldest} lands");
        }
        match first.end {
            GroupEnd::Window(t) => format!("window ends in {} s", t.as_secs()),
            _ => "now".into(),
        }
    }

    /// What the owner sees of a batch's repair (s2959): the suite runs, the repair results, the
    /// live session (a conflict resolver's is kept per project, so it shows on the project's open
    /// batch) and every rung with its runs.
    fn fix_view(
        &self,
        b: &mason_store::BatchRow,
    ) -> (
        Vec<BatchSuiteRun>,
        Vec<FixResult>,
        Option<FixLive>,
        Vec<RungDetail>,
    ) {
        let data = &self.d.cfg.data_dir;
        let runs = crate::batch_suite::read(&self.d.store, b.id);
        let fixes = crate::fixvisible::results(data, b.id);
        let live = if b.finished_at.is_some() {
            None
        } else {
            crate::fixvisible::live(data, &format!("b{}", b.id), self.now)
                .or_else(|| crate::fixvisible::live(data, &format!("p{}", b.project), self.now))
        };
        let splits: Vec<(u32, Vec<u64>)> = self
            .d
            .store
            .batch_splits(b.id)
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.round as u32, r.tasks))
            .collect();
        let rungs = crate::fixvisible::rungs(b.id, &runs, &fixes, &splits);
        (runs, fixes, live, rungs)
    }

    /// Everything known about one batch.
    pub fn batch_detail(&self, id: u64) -> BatchDetail {
        let Ok(Some(b)) = self.d.store.batch(id) else {
            return BatchDetail::default();
        };
        let live: std::collections::BTreeSet<u64> = if b.finished_at.is_none()
            || self
                .d
                .store
                .batches_with_open_step()
                .unwrap_or_default()
                .contains(&b.id)
        {
            [b.id].into()
        } else {
            Default::default()
        };
        let mut histories = std::collections::HashMap::new();
        let in_flight = crate::running::runs(self.d, self.w);
        let line = self.batch_line(&b, &live, &mut histories, &in_flight);
        let phases = self.d.store.batch_phase_rows(id).unwrap_or_default();
        let end = b.finished_at.unwrap_or(self.now);
        let timings = phases
            .iter()
            .enumerate()
            .map(|(i, p)| PhaseTiming {
                phase: p.phase.clone(),
                entered_ms: p.at,
                duration_ms: phases.get(i + 1).map_or(end, |n| n.at).saturating_sub(p.at),
            })
            .collect();
        let mut red_tests = crate::batch_red_tests::read(&self.d.store, id);
        crate::known_red_view::annotate(
            self.d,
            &b.project,
            id,
            b.finished_at.is_none(),
            &mut red_tests,
        );
        let rows = self.d.store.batch_splits(id).unwrap_or_default();
        let frozen = self.freezes().iter().any(|f| f.project == b.project);
        let (waiting_on, waiting_ms) = if b.finished_at.is_some() {
            (String::new(), 0)
        } else if frozen {
            ("the freeze on landing".to_string(), line.phase_ms)
        } else if let Some(ci) = line
            .ci
            .as_ref()
            .filter(|c| matches!(c.state.as_str(), "queued" | "running"))
        {
            (
                format!("CI on {} ({})", ci.ci_ref, ci.state),
                self.now.saturating_sub(ci.started_ms),
            )
        } else {
            (line.state_text.clone(), line.phase_ms)
        };
        let resolver_runs = crate::conflictagent::batch_runs(&self.d.cfg.data_dir, id)
            .into_iter()
            .map(|r| ResolverRunDetail {
                task: r.task,
                files: r.files,
                outcome: r.outcome,
                ms: r.ms,
                parallel: r.parallel,
            })
            .collect();
        let (_, fix_results, fix_live, rungs) = self.fix_view(&b);
        BatchDetail {
            fix_live,
            fix_results,
            rungs,
            resolver_runs,
            started_ms: b.at,
            finished_ms: b.finished_at.unwrap_or(0),
            base_tip: b.base_tip.clone(),
            head: b.head.clone(),
            note: b.note.clone(),
            phases: timings,
            splits: split_tree(&rows),
            red_tests,
            suite_runs: crate::batch_suite::read(&self.d.store, id),
            waiting_on,
            waiting_ms,
            members: line
                .members
                .iter()
                .map(|m| BatchMemberDetail {
                    task: m.task,
                    title: self
                        .w
                        .tasks
                        .get(&TaskId(m.task))
                        .map(|t| t.title.clone())
                        .unwrap_or_default(),
                    standing: m.standing.clone(),
                })
                .collect(),
            github_links: line.github_links.clone(),
            batch: Some(line),
            found: true,
            steps: detail_steps(&crate::landing::step_entries(
                &self.d.store.batch_steps(id).unwrap_or_default(),
            )),
        }
    }

    /// A page of a project's batches, newest first, finished ones too.
    pub fn batch_history(&self, project: &str, before: u64, limit: u32) -> BatchHistory {
        let limit = if limit == 0 { 20 } else { limit.min(200) };
        let rows = self
            .d
            .store
            .batches_page(
                (!project.is_empty()).then_some(project),
                (before > 0).then_some(before),
                limit + 1,
            )
            .unwrap_or_default();
        let more = rows.len() > limit as usize;
        let ids = |s: &str| -> Vec<u64> { s.split(',').filter_map(|x| x.parse().ok()).collect() };
        let batches: Vec<BatchHistoryLine> = rows
            .iter()
            .take(limit as usize)
            .map(|b| BatchHistoryLine {
                id: b.id,
                project: b.project.clone(),
                phase: b.phase.clone(),
                finished: b.finished_at.is_some(),
                task_count: ids(&b.tasks).len() as u32,
                started_ms: b.at,
                finished_ms: b.finished_at.unwrap_or(0),
                landed_count: ids(&b.landed).len() as u32,
                parked_count: ids(&b.parked).len() as u32,
            })
            .collect();
        BatchHistory {
            project: project.to_string(),
            next_before: if more {
                batches.last().map_or(0, |b| b.id)
            } else {
                0
            },
            batches,
        }
    }

    pub fn usage(&self) -> UsageView {
        let title = |id: u64| {
            self.w
                .tasks
                .get(&TaskId(id))
                .map_or_else(String::new, |t| t.title.clone())
        };
        let mut v = crate::usage::view(self.d, self.now / 1000, &title);
        // Task 2179: which tasks each account is serving now, from the broker's leases.
        let sessions = self.d.broker.llm_sessions();
        let waits = self.d.provider_waits.all();
        for p in &mut v.providers {
            let empty = vec![];
            let rows = sessions
                .get(&crate::sched::llm_resource(&p.name))
                .unwrap_or(&empty);
            p.serving = rows
                .iter()
                .filter_map(|(id, since, waiting)| {
                    let t = self.w.tasks.get(id)?;
                    Some(mason_protocol::ProviderTask {
                        task: id.0,
                        project: self.project_name(t),
                        title: t.title.clone(),
                        step: t.step.clone(),
                        model: crate::launchview::task_use_with(self.d, self.w, t, self)
                            .map_or_else(String::new, |m| m.display),
                        since_ms: *since,
                        waiting: *waiting,
                    })
                })
                .collect();
            // Task 2579: every step waiting at this account's gate is on its card, after the
            // running ones.
            for (id, w) in waits.iter().filter(|(_, w)| w.account == p.name) {
                let id = TaskId(*id);
                if p.serving.iter().any(|r| r.task == id.0) {
                    continue;
                }
                let Some(t) = self.w.tasks.get(&id) else {
                    continue;
                };
                p.serving.push(mason_protocol::ProviderTask {
                    task: id.0,
                    project: self.project_name(t),
                    title: t.title.clone(),
                    step: t.step.clone(),
                    model: String::new(),
                    since_ms: w.since_ms,
                    waiting: true,
                });
            }
        }
        v
    }

    pub fn editor(&self, project: &str, step: &str) -> EditorView {
        let pid = self
            .w
            .projects
            .values()
            .find(|p| project.is_empty() || p.name == project)
            .map(|p| p.id);
        let Some(pid) = pid else {
            return EditorView::default();
        };
        let m = crate::editor::model(self.d, pid, step);
        let strs = |v: &serde_json::Value| -> Vec<String> {
            v.as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        };
        let def = self.d.current_def(pid);
        EditorView {
            project: m["project"].as_str().unwrap_or_default().into(),
            text: m["text"].as_str().unwrap_or_default().into(),
            steps: def
                .steps
                .iter()
                .map(|s| StepNode {
                    name: s.name.clone(),
                    kind: s.kind.name().into(),
                    category: mason_definition::model::category_name(s.category).into(),
                    next: s.next.clone(),
                    on_red: s.on_red.clone().unwrap_or_default(),
                })
                .collect(),
            problems: strs(&m["problems"]),
            hash: def.hash.clone(),
            lanes: m["lanes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|l| EditorLane {
                    category: l["category"].as_str().unwrap_or_default().into(),
                    title: l["title"].as_str().unwrap_or_default().into(),
                })
                .collect(),
            nodes: m["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|n| EditorNode {
                    name: n["name"].as_str().unwrap_or_default().into(),
                    kind: n["kind"].as_str().unwrap_or_default().into(),
                    category: n["category"].as_str().unwrap_or_default().into(),
                    lane: n["lane"].as_u64().unwrap_or(0) as u32,
                    x: n["x"].as_i64().unwrap_or(0),
                    y: n["y"].as_i64().unwrap_or(0),
                    placed: n["placed"].as_bool().unwrap_or(false),
                    problems: strs(&n["problems"]),
                    summary: n["summary"].as_str().unwrap_or_default().into(),
                    is_start: n["is_start"].as_bool().unwrap_or(false),
                })
                .collect(),
            edges: m["edges"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|e| EditorEdge {
                    from: e["from"].as_str().unwrap_or_default().into(),
                    to: e["to"].as_str().unwrap_or_default().into(),
                    kind: e["kind"].as_str().unwrap_or_default().into(),
                    bound: e["bound"].as_u64().unwrap_or(0) as u32,
                })
                .collect(),
            grid: Some(TestGridView {
                columns: strs(&m["grid"]["columns"]),
                levels: strs(&m["grid"]["levels"]),
                rows: m["grid"]["rows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|r| GridRowView {
                        suite: r["suite"].as_str().unwrap_or_default().into(),
                        level: r["level"].as_str().unwrap_or_default().into(),
                        cells: r["cells"]
                            .as_array()
                            .map(|c| c.iter().map(|x| x.as_bool().unwrap_or(false)).collect())
                            .unwrap_or_default(),
                    })
                    .collect(),
            }),
            inspector: if m["inspector"].is_null() {
                None
            } else {
                Some(Inspector {
                    step: m["inspector"]["step"].as_str().unwrap_or_default().into(),
                    kind: m["inspector"]["kind"].as_str().unwrap_or_default().into(),
                    schema: m["inspector"]["schema"].to_string(),
                    values: m["inspector"]["values"].to_string(),
                    launch: m["inspector"]["launch"]["line"]
                        .as_str()
                        .unwrap_or_default()
                        .into(),
                    launch_from: {
                        let l = &m["inspector"]["launch"];
                        let from = |k: &str| l[k]["from"].as_str().unwrap_or("").to_string();
                        if l.is_null() {
                            String::new()
                        } else {
                            format!(
                                "tier: {}; level: {}; model: {}; effort: {}",
                                from("tier"),
                                from("level"),
                                from("model"),
                                from("effort")
                            )
                        }
                    },
                })
            },
            landing: m["landing"].to_string(),
            palette: m["palette"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| p.to_string())
                .collect(),
            suites: strs(&m["suites"]),
            step_names: strs(&m["steps"]),
            dirty: m["dirty"].as_bool().unwrap_or(false),
            can_undo: m["can_undo"].as_bool().unwrap_or(false),
            can_redo: m["can_redo"].as_bool().unwrap_or(false),
            diff: m["diff"].as_str().unwrap_or_default().into(),
            changes: strs(&m["changes"]),
            affected: strs(&m["affected"]),
            simulation: if m["simulation"].is_null() {
                String::new()
            } else {
                m["simulation"].to_string()
            },
            last_error: strs(&m["last_error"]),
            selected: m["selected"].as_str().unwrap_or_default().into(),
            protected: m["protected"].as_bool().unwrap_or(false),
            release: m["release"].to_string(),
        }
    }

    pub fn view(
        &self,
        kind: ViewKind,
        project: &str,
        task: u64,
        step: &str,
        cpu_span_ms: u64,
        disk_span_ms: u64,
    ) -> Option<View> {
        use mason_protocol::view::Body;
        let body = match kind {
            ViewKind::Header => Body::Header(self.header(project)),
            ViewKind::Sidebar => Body::Sidebar(self.sidebar(project)),
            ViewKind::TaskGraph => {
                Body::TaskGraph(crate::task_graph_view::task_graph(self, project))
            }
            ViewKind::Landed => Body::Landed(crate::landed_view::landed(self, project)),
            ViewKind::Timeline => Body::Timeline(crate::timeline_view::timeline(self, project)),
            ViewKind::Home => Body::Home(self.home(project)),
            ViewKind::TaskDetail => Body::TaskDetail(self.task_detail(task)?),
            ViewKind::Landing => Body::Landing(self.landing(project)),
            ViewKind::TestingPauseOptions => Body::TestingPauseOptions(
                crate::testing_pause_view::options(self, self.single_project(project)),
            ),
            ViewKind::Projects => Body::Projects(crate::projects_view::projects(self)),
            ViewKind::Usage => Body::Usage(self.usage()),
            ViewKind::Editor => Body::Editor(self.editor(project, step)),
            ViewKind::CpuHistory => Body::CpuHistory(self.d.cpu_history(
                self.now,
                if cpu_span_ms == 0 {
                    3_600_000
                } else {
                    cpu_span_ms
                },
            )),
            ViewKind::DiskHistory => Body::DiskHistory(self.d.disk_history(
                self.now,
                if disk_span_ms == 0 {
                    3_600_000
                } else {
                    disk_span_ms
                },
            )),
            ViewKind::Releases => {
                let one = if project.is_empty() && self.projects.len() == 1 {
                    Some(self.projects[0].as_str())
                } else if project.is_empty() {
                    None
                } else {
                    Some(project)
                };
                let snaps = self.d.release_accounts();
                let mut view = match one {
                    Some(p) => {
                        crate::releases::view::project_releases(self.w, p, snaps.get(p), || {
                            crate::release_setup::open_progress(self.d, self.w, p).map(|o| o.1)
                        })
                    }
                    // Every registered project, narrowed by the subscription's filter.
                    None => {
                        let names: Vec<String> = self
                            .d
                            .projects()
                            .values()
                            .map(|c| c.id.clone())
                            .filter(|n| self.projects.is_empty() || self.projects.contains(n))
                            .collect();
                        crate::releases::view::all_projects_releases(
                            self.w,
                            &names,
                            |n| snaps.get(n),
                            |n| crate::release_setup::open_progress(self.d, self.w, n).map(|o| o.1),
                        )
                    }
                };
                let warnings = self.d.release_cmds.lost.warnings(self.w);
                crate::releases::view::add_warnings(&mut view, self.w, &warnings);
                view.night = crate::release_night::card::view(
                    self.d,
                    self.now,
                    crate::ci_schedule::local_offset_min(),
                );
                Body::Releases(view)
            }
            ViewKind::Release => {
                let snap = self
                    .w
                    .releases
                    .get(&ReleaseId(self.release))
                    .and_then(|r| self.w.projects.get(&r.project))
                    .and_then(|p| self.d.release_accounts().get(&p.name));
                Body::Release(crate::releases::view::release_view_with(
                    self.w,
                    self.release,
                    self.now,
                    snap.as_ref().and_then(|s| s.downloads.as_ref()),
                ))
            }
            ViewKind::Diagnosis => Body::Diagnosis(diagnosis_view(self.d, &self.diagnosis)),
            ViewKind::Downloads => Body::Downloads(crate::releases::downloads::downloads_view(
                self.d,
                project,
                &self.downloads_by,
                self.downloads_other,
            )),
            _ => return None,
        };
        Some(View { body: Some(body) })
    }
}

/// The DIAGNOSIS view of `id` (task 3291): the JSON of `diagview::view` as the protocol's message.
fn diagnosis_view(d: &Daemon, id: &str) -> mason_protocol::DiagnosisView {
    let Some(v) = crate::diagview::view(d, id, 0, crate::diagview::VIEW_LINES) else {
        return mason_protocol::DiagnosisView {
            id: id.to_string(),
            missing: true,
            ..Default::default()
        };
    };
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    mason_protocol::DiagnosisView {
        id: s("id"),
        task: v["task"].as_u64().unwrap_or(0),
        subject: s("subject"),
        state: s("state"),
        verdict: s("verdict"),
        ran_on: s("ran_on"),
        started_ms: v["started_ms"].as_u64().unwrap_or(0),
        ended_ms: v["ended_ms"].as_u64().unwrap_or(0),
        transcript: v["transcript"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|l| mason_protocol::OwnerMessage {
                id: l["id"].as_u64().unwrap_or(0),
                role: if l["kind"] == "agent" {
                    "agent"
                } else {
                    "tool"
                }
                .into(),
                text: l["text"].as_str().unwrap_or_default().into(),
                at_ms: l["at_ms"].as_u64().unwrap_or(0),
                kind: l["kind"].as_str().unwrap_or("status").into(),
                meta: String::new(),
            })
            .collect(),
        card: if v["card"].is_null() {
            String::new()
        } else {
            v["card"].to_string()
        },
        chat_session: v["chat_session"].as_u64().unwrap_or(0),
        kind: s("kind"),
        missing: false,
    }
}

/// The longest banner `text`, in characters (#951).
pub const BANNER_TEXT_MAX: usize = 80;

/// Keeps a banner's `text` to one short line (#951): newlines become spaces, and a text over
/// [`BANNER_TEXT_MAX`] is cut at a word with an ellipsis. Whatever was cut goes to `detail`
/// (the whole text, if the producer wrote none), so nothing is lost.
fn one_line(b: &mut Banner) {
    let flat = b.text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= BANNER_TEXT_MAX {
        if flat != b.text && b.detail.is_empty() {
            b.detail = b.text.trim().to_string();
        }
        b.text = flat;
        return;
    }
    let mut cut: String = flat.chars().take(BANNER_TEXT_MAX - 1).collect();
    if let Some(i) = cut.rfind(' ') {
        if i > BANNER_TEXT_MAX / 2 {
            cut.truncate(i);
        }
    }
    let cut = cut.trim_end_matches([' ', ',', ';', ':']).to_string();
    if b.detail.is_empty() {
        b.detail = b.text.trim().to_string();
    }
    b.text = format!("{cut}…");
}

/// Who a banner is for (s929): `action` needs the owner, `warning` is wrong and nobody is
/// handling it, `info` is progress or already being handled. A kind not listed is a warning,
/// so a new producer shows in the bar until it is classified.
pub fn banner_level(kind: &str) -> &'static str {
    match kind {
        "push_auth" | "git_credentials" | "pair_request" | "health" | "definition"
        | "credentials" | "provider_budget" | "provider_hold" | "recovery_handoff" | "release" => {
            "action"
        }
        "provider_limit"
        | "provider_outage"
        | "provider_overage"
        | "provider_extra_billing"
        | "provider_warning"
        | "ci_watch_quiet"
        | "review" => "info",
        _ => "warning",
    }
}

/// The bar shows few rows: routine ones (long waits, debts, a ready project) go after the rest,
/// so a release failure is never under them. The order is otherwise kept.
fn sink_routine(banners: &mut [Banner]) {
    banners.sort_by_key(|b| matches!(b.kind.as_str(), "long_wait" | "debt" | "project_ready"));
}

/// The last 40 log lines of a task, kept with the logs' signature (each
/// journal's size and modified time) so an event that changed nothing in the
/// logs does not read every journal again.
/// The banners of one project's base-branch CI watch (`ci_watch::view`): what is red and
/// waiting for agreement, jobs an open ticket is fixing, why the watch cannot look, and, as
/// a quiet line of its own kind, fixes that landed and are not yet confirmed by a run.
fn ci_watch_banners(project: &str, v: &serde_json::Value) -> Vec<Banner> {
    let banner = |kind: &str, text: String| Banner {
        kind: kind.into(),
        text,
        ..Default::default()
    };
    let mut banners = vec![];
    let pending: Vec<String> = v["pending"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x["job"].as_str().map(String::from))
        .collect();
    if !pending.is_empty() {
        banners.push(banner(
            "ci_watch",
            format!("{project}: red on the base branch, waiting for a second red run"),
        ));
        if let Some(b) = banners.last_mut() {
            b.detail = format!(
                "{project}: red on the base branch, waiting for a second red run: {}",
                pending.join(", ")
            );
        }
    }
    // Jobs an open ticket is fixing are handled: one info entry per project.
    let held: Vec<&serde_json::Value> = v["held_back"].as_array().into_iter().flatten().collect();
    if !held.is_empty() {
        let tickets: Vec<String> = held
            .iter()
            .filter_map(|h| h["task"].as_u64())
            .collect::<std::collections::BTreeSet<u64>>()
            .into_iter()
            .map(|t| format!("#{t}"))
            .collect();
        let n = held.len();
        let text = if tickets.is_empty() {
            format!(
                "{project}: {n} red CI job{} being fixed",
                if n == 1 { "" } else { "s" }
            )
        } else {
            format!(
                "{project}: {n} red CI job{} being fixed: {}",
                if n == 1 { "" } else { "s" },
                tickets.join(", ")
            )
        };
        let summary = format!(
            "{project}: {n} red CI job{} being fixed",
            if n == 1 { "" } else { "s" }
        );
        banners.push(Banner {
            level: "info".into(),
            detail: text,
            ..banner("ci_watch", summary)
        });
    }
    // A red gate job that names its failing tests does not stop landing.
    let continues: Vec<String> = v["landing_continues"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x["job"].as_str().map(String::from))
        .collect();
    if !continues.is_empty() {
        banners.push(Banner {
            level: "info".into(),
            detail: format!(
                "{project}: the base branch is red; landing continues and excuses those failures: {}",
                continues.join(", ")
            ),
            ..banner(
                "ci_watch",
                format!("{project}: the base branch is red; landing continues and excuses those failures"),
            )
        });
    }
    if let Some(t) = v["unconfirmed_text"].as_str() {
        banners.push(banner("ci_watch_quiet", format!("{project}: {t}")));
    }
    if let Some(e) = v["error"].as_str() {
        banners.push(Banner {
            detail: format!("{project}: the base-branch CI watch cannot look: {e}"),
            ..banner(
                "ci_watch",
                format!("{project}: the base-branch CI watch cannot look"),
            )
        });
    }
    banners
}

fn log_tail(d: &Daemon, id: u64) -> String {
    static CACHE: std::sync::Mutex<Option<LogCache>> = std::sync::Mutex::new(None);
    let stamp = crate::http::log_signature(d, id);
    if let Some((s, tail)) = CACHE
        .lock()
        .ok()
        .and_then(|c| c.as_ref().and_then(|m| m.get(&id).cloned()))
    {
        if s == stamp {
            return tail;
        }
    }
    let tail = crate::http::last_log_lines(d, id, 40);
    if let Ok(mut c) = CACHE.lock() {
        let m = c.get_or_insert_with(Default::default);
        if m.len() >= 64 {
            m.clear();
        }
        m.insert(id, (stamp, tail.clone()));
    }
    tail
}

/// A task's conflicts as the protocol carries them (#2826).
fn conflict_infos(g: &crate::conflict_view::Graph, task: u64) -> Vec<mason_protocol::ConflictInfo> {
    g.seen_by(task)
        .into_iter()
        .map(|s| mason_protocol::ConflictInfo {
            with: s.with_text(),
            files: s.files,
            kind: s.kind.into(),
            evidence: s.evidence,
        })
        .collect()
}

fn planned_line(i: usize, g: &mason_landing::plan::PlannedGroup, starts: String) -> PlannedGroup {
    use mason_landing::plan::GroupEnd;
    let (ends, text, left) = match g.end {
        GroupEnd::MaxSize => ("max_size", format!("full at {} tasks", g.tasks.len()), 0),
        GroupEnd::Window(t) => (
            "window",
            format!("window ends in {} s", t.as_secs()),
            t.as_secs(),
        ),
        GroupEnd::EndOfQueue => ("end_of_queue", "end of the queue".to_string(), 0),
    };
    PlannedGroup {
        ordinal: i as u32 + 1,
        tasks: g.tasks.clone(),
        ends: ends.into(),
        ends_text: text,
        starts,
        window_left_s: left,
        can_close_window: i == 0 && ends == "window",
        lands_text: String::new(),
        ..Default::default()
    }
}

/// "1st", "2nd", "3rd", "4th", ...
fn ordinal_word(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// The badge text of a kept-apart task, one function for groups and batches:
/// "#2420: predicted conflict with #2769 (batch #1616)".
fn kept_text(
    task: u64,
    kind: mason_landing::plan::KeptApartKind,
    from_task: u64,
    from_batch: u64,
    from_group: u32,
) -> String {
    let mut s = format!("#{task}: {}", kind.phrase(from_task));
    if from_batch > 0 {
        s.push_str(&format!(" (batch #{from_batch})"));
    } else if from_group > 0 && kind != mason_landing::plan::KeptApartKind::Lane {
        s.push_str(&format!(" (group {from_group})"));
    }
    s
}

fn kept_line(
    task: u64,
    kind: mason_landing::plan::KeptApartKind,
    from_task: u64,
    from_batch: u64,
    from_group: u32,
) -> mason_protocol::KeptApart {
    mason_protocol::KeptApart {
        task,
        from_task,
        from_batch,
        from_group,
        kind: kind.name().into(),
        text: kept_text(task, kind, from_task, from_batch, from_group),
    }
}

/// The queued tasks batch `batch` keeps out: the other side of their `kept_apart`.
fn keeps_out(kept: &[crate::landing::RunKept], batch: u64) -> Vec<mason_protocol::KeptApart> {
    kept.iter()
        .filter(|k| k.from_batch == batch)
        .map(|k| kept_line(k.task, k.kind, k.from_task, k.from_batch, 0))
        .collect()
}

/// Fill a planned group's lane, rank, kept-apart reasons and what it waits on (#2958).
fn badge_planned(
    line: &mut PlannedGroup,
    i: usize,
    groups: &[mason_landing::plan::PlannedGroup],
    x: &crate::landing::PlanExtras,
) {
    let g = &groups[i];
    line.lane = g.lane.name().into();
    line.lane_text = g.lane.badge().into();
    let best = g.tasks.iter().filter_map(|t| x.ranks.get(t)).min().copied();
    let prio = best.map_or("", crate::landing::priority_of_rank);
    line.priority = prio.into();
    let mut rank = String::new();
    if g.tasks.first().is_some_and(|t| x.land_now.contains(t)) {
        rank.push_str("land now · ");
    }
    rank.push_str(&format!("lands {}", ordinal_word(i + 1)));
    if !prio.is_empty() {
        rank.push_str(&format!(" · {prio} priority"));
    }
    line.rank_text = rank;
    for k in &g.kept_apart {
        let from_group = groups[..i]
            .iter()
            .position(|e| e.tasks.contains(&k.from_task))
            .map_or(0, |p| p as u32 + 1);
        line.kept_apart
            .push(kept_line(k.task, k.kind, k.from_task, 0, from_group));
    }
    for k in x.from_running.iter().filter(|k| g.tasks.contains(&k.task)) {
        line.kept_apart
            .push(kept_line(k.task, k.kind, k.from_task, k.from_batch, 0));
    }
    if i == 0 {
        if let Some(b) = &x.first_blocker {
            use mason_landing::plan::Blocker;
            line.waits_on = Some(mason_protocol::Blocker {
                kind: b.kind().into(),
                batch: match b {
                    Blocker::Overlap { batch, .. } => *batch,
                    Blocker::Cap { .. } => 0,
                },
                files: match b {
                    Blocker::Overlap { files, .. } => files.clone(),
                    Blocker::Cap { .. } => vec![],
                },
                suites: match b {
                    Blocker::Overlap { suites, .. } => suites.clone(),
                    Blocker::Cap { .. } => vec![],
                },
                text: b.text(x.parallel),
            });
        }
    }
}

/// The split search as a tree: each run names the earlier run of its round that held it and
/// more (the smallest such), or -1 at the top.
pub fn split_tree(rows: &[mason_store::BatchSplitRow]) -> Vec<SplitNode> {
    rows.iter()
        .enumerate()
        .map(|(i, r)| {
            let parent = rows[..i]
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    p.round == r.round
                        && p.tasks.len() > r.tasks.len()
                        && r.tasks.iter().all(|t| p.tasks.contains(t))
                })
                .min_by_key(|(_, p)| p.tasks.len())
                .map_or(-1, |(j, _)| j as i32);
            SplitNode {
                round: r.round as u32,
                tasks: r.tasks.clone(),
                red: r.red,
                why: r.why.clone(),
                parent,
                at_ms: r.at,
            }
        })
        .collect()
}

/// A debt's state and the one line of why (#1568): `running` while a run pays it, `failed last
/// attempt` after a red run, `deferred` while its task has not landed and it waits for that,
/// `owed` for a task that has not landed, and `queued for a runner` once the task landed and no
/// run has had it yet. Empty once it is paid or waived.
pub fn debt_state(x: &mason_store::DebtRow, running: bool, task_landed: bool) -> (String, String) {
    debt_state_at(x, running, task_landed, None)
}

/// [`debt_state`] with the debt's place in the debt-pay queue (`ahead`: payments before it), if
/// it is in the queue: a queued debt that is not running reads `queued to pay`.
pub fn debt_state_at(
    x: &mason_store::DebtRow,
    running: bool,
    task_landed: bool,
    ahead: Option<usize>,
) -> (String, String) {
    if x.status != "open" {
        return (String::new(), String::new());
    }
    let yielded = crate::suites::debt_yielded(x.id);
    let (state, why) = if running {
        ("running", "a run is paying it on the base now".to_string())
    } else if let Some(n) = ahead {
        (
            "queued to pay",
            format!("{n} ahead of it in the debt-pay queue"),
        )
    } else if let Some(to) = yielded {
        (
            "queued for a runner",
            format!(
                "its run was stopped to let waiting work through ({to}); it is paid again behind task work"
            ),
        )
    } else if x.stuck_at > 0 {
        (
            "stopped retrying",
            format!(
                "{} red runs in a row failed on the same tests ({}); it is not run again by itself",
                x.red_streak,
                x.red_tests.replace('\n', ", ")
            ),
        )
    } else if x.last_result == "red" && x.tried_at > 0 {
        (
            "failed last attempt",
            format!(
                "the last run was red ({} attempt{}); it is tried again after a landing touches the red or the backoff passes",
                x.attempts,
                if x.attempts == 1 { "" } else { "s" }
            ),
        )
    } else if !task_landed && x.deferred {
        (
            "deferred",
            format!(
                "runs after #{} lands, as chosen when it was skipped",
                x.task
            ),
        )
    } else if !task_landed {
        (
            "owed",
            format!("#{} has not landed; {} is not proven yet", x.task, x.scope),
        )
    } else {
        (
            "queued for a runner",
            format!(
                "#{} landed; waiting for an idle runner to run {}",
                x.task, x.scope
            ),
        )
    };
    (state.to_string(), why)
}

/// A debt's history, oldest first, one line each.
pub fn debt_history(x: &mason_store::DebtRow) -> Vec<String> {
    let mut h = vec![format!(
        "filed by {}: {}{}",
        if x.owner.is_empty() {
            "unknown"
        } else {
            &x.owner
        },
        if x.reason.is_empty() {
            "no reason"
        } else {
            &x.reason
        },
        if x.deferred {
            " (run after landing)"
        } else {
            ""
        }
    )];
    if x.attempts > 0 {
        h.push(format!(
            "{} attempt{}; the last was {}",
            x.attempts,
            if x.attempts == 1 { "" } else { "s" },
            if x.last_result.is_empty() {
                "unknown"
            } else {
                &x.last_result
            }
        ));
    }
    match x.status.as_str() {
        "paid" => h.push(format!("paid: {}", x.how)),
        "waived" => h.push(format!(
            "waived by {}: {}",
            if x.waived_by.is_empty() {
                "the owner"
            } else {
                &x.waived_by
            },
            x.waive_reason
        )),
        _ => {}
    }
    h
}

/// A short, plain sentence for an event, for clients that show a feed.
pub fn summarize(kind: &EventKind) -> (String, String, u64) {
    let name = format!("{kind:?}");
    let name = name
        .split([' ', '{', '('])
        .next()
        .unwrap_or("?")
        .to_string();
    let task = match kind {
        EventKind::OwnerActionTicked { task, .. }
        | EventKind::OwnerActionUnticked { task, .. }
        | EventKind::OwnerActionItemRevised { task, .. }
        | EventKind::Approved { task }
        | EventKind::ApprovedRefined { task }
        | EventKind::RefineMarked { task, .. }
        | EventKind::TaskSplit { parent: task, .. }
        | EventKind::Rejected { task }
        | EventKind::Admitted { task, .. }
        | EventKind::StepSucceeded { task, .. }
        | EventKind::SentBack { task, .. }
        | EventKind::ExplorationRequested { task, .. }
        | EventKind::HeldBehind { task, .. }
        | EventKind::ExploreAnyway { task, .. }
        | EventKind::QuestionAsked { task, .. }
        | EventKind::Answered { task, .. }
        | EventKind::ReviewCapped { task, .. }
        | EventKind::ReviewCapAccepted { task, .. }
        | EventKind::StepFailed { task, .. }
        | EventKind::Retried { task, .. }
        | EventKind::Repinned { task, .. }
        | EventKind::Canceled { task, .. }
        | EventKind::ClosedNoChange { task, .. }
        | EventKind::Paused { task }
        | EventKind::Resumed { task }
        | EventKind::WaitStarted { task, .. }
        | EventKind::WaitEnded { task }
        | EventKind::TrackerEdited { task, .. }
        | EventKind::BlockerRemoved { task, .. }
        | EventKind::BlockersChanged { task, .. }
        | EventKind::Revived { task }
        | EventKind::Reopened { task, .. }
        | EventKind::BlockerAdded { task, .. } => task.0,
        _ => 0,
    };
    let summary = match kind {
        EventKind::TaskFiled { title, .. } => format!("filed: {title}"),
        EventKind::OwnerActionFiled {
            title, checklist, ..
        } => {
            format!("owner action filed: {title} ({} items)", checklist.len())
        }
        EventKind::OwnerActionTicked { item, .. } => format!("owner ticked: {item}"),
        EventKind::OwnerActionUnticked { item, .. } => format!("owner unticked: {item}"),
        EventKind::OwnerActionItemRevised { item, .. } => {
            format!("instructions revised: {item}")
        }
        EventKind::TaskSplit { parts, .. } => format!("split into {} tasks", parts.len()),
        EventKind::IntakeDecided {
            number,
            decision,
            detail,
            ..
        } => format!("intake: #{number} {decision} {detail}")
            .trim_end()
            .to_string(),
        EventKind::StepFailed { reason, .. } => format!("failed: {reason}"),
        EventKind::SentBack { reason, .. } => format!("sent back: {reason}"),
        EventKind::HeldBehind { blocker, .. } => {
            format!(
                "held behind #{}: the agent reports it has not landed",
                blocker.0
            )
        }
        EventKind::Reopened { reason, .. } => format!("reopened: {reason}"),
        EventKind::Repinned {
            from, to, changed, ..
        } => format!("repinned {from} -> {to}: {changed}"),
        EventKind::WaitStarted { on, .. } => format!("waiting: {on}"),
        EventKind::Canceled { .. } => "canceled".into(),
        EventKind::TrackerEdited { .. } => "edited in the tracker".into(),
        EventKind::StepSucceeded { next, .. } => match next {
            Some(n) if n.state == State::Landed => "landed".into(),
            Some(n) => format!("step done, next: {}", n.step),
            None => "step done".into(),
        },
        _ => name.clone(),
    };
    let _ = card::ASK_MAX;
    (name, summary, task)
}

/// A project's recorded phase entries and when its finished batches ended.
struct PhaseHistory {
    rows: Vec<mason_store::BatchPhaseRow>,
    finished: std::collections::HashMap<u64, u64>,
}

struct BatchInfo {
    state: BatchState,
    phase_ms: u64,
    typical_ms: Option<u64>,
    members: Vec<BatchMember>,
    /// The members the batch held back (sent back or deferred).
    held_back: Vec<u64>,
    suites: Vec<mason_protocol::BatchSuiteProgress>,
    /// Milliseconds since the runs last reported; 0 when there is none to watch.
    last_progress_ms: u64,
    /// The runs' own stale limit; 0 when there is none to watch.
    limit_ms: u64,
}

/// Phases in which the batch's runs report progress, so their liveness says whether it is
/// stuck, and whose length depends on what is run (whole suite, narrowed or cached), so a
/// usual time would not match.
fn has_run_to_watch(phase: &str) -> bool {
    matches!(phase, "verifying" | "red" | "promoting")
}

/// The landing settings error of a project card (#4280); empty when the settings load.
fn mode_error<T>(cfg: &Result<T, String>) -> String {
    cfg.as_ref().err().cloned().unwrap_or_default()
}

/// The batches a project card draws (#4280): its `recent` rows, and every running batch of the
/// project among `all` that the limit on `recent` left out.
fn card_batch_rows(
    mut recent: Vec<mason_store::BatchRow>,
    all: &[mason_store::BatchRow],
    project: &str,
    live: &std::collections::BTreeSet<u64>,
) -> Vec<mason_store::BatchRow> {
    let have: std::collections::BTreeSet<u64> = recent.iter().map(|b| b.id).collect();
    recent.extend(
        all.iter()
            .filter(|b| b.project == project && live.contains(&b.id) && !have.contains(&b.id))
            .cloned(),
    );
    recent
}

/// The order of a card's batches (#4280): the running ones, closest to landing first (post-land,
/// then promoting, then by id, the order they formed in), then the finished ones, newest first.
fn sort_batch_cards(lines: &mut [BatchLine]) {
    lines.sort_by_key(|l| {
        let step = l.current_step.as_ref().map(|c| c.id.as_str());
        match step {
            _ if !l.running => (3, u64::MAX - l.id),
            Some("post_land") => (0, l.id),
            Some("promoting") => (1, l.id),
            _ if l.phase == "promoting" => (1, l.id),
            _ => (2, l.id),
        }
    });
}

/// The longest a card's line may be, in characters.
const CARD_TEXT_MAX: usize = 60;

/// What a batch card says (#4280): one short line from the current step, its progress and what
/// it waits for. `open` is false once the batch has ended; `base` is the base branch's name.
/// Display only.
fn card_text(line: &BatchLine, open: bool, base: &str) -> String {
    let text = card_words(line, open, base);
    if text.chars().count() <= CARD_TEXT_MAX {
        return text;
    }
    let cut: String = text.chars().take(CARD_TEXT_MAX - 1).collect();
    format!("{cut}…")
}

fn card_words(line: &BatchLine, open: bool, base: &str) -> String {
    let cur = line.current_step.as_ref();
    let step = cur.map_or("", |c| c.id.as_str());
    if step == "post_land" && line.running {
        return "Landed, running post-land checks".into();
    }
    if !open {
        return match line.phase.as_str() {
            "landed" if !line.parked.is_empty() => {
                format!("Landed, {} parked", line.parked.len())
            }
            "landed" => "Landed".into(),
            "parked" => "Parked".into(),
            "failed" => "Failed".into(),
            "yielded" => "Stopped for an update".into(),
            "abandoned" => "Abandoned".into(),
            _ => "Ended".into(),
        };
    }
    // Without a step record the phase is all there is.
    let step = match (step, line.phase.as_str()) {
        ("", "merged") => "merging",
        ("", "verifying") => "suites",
        ("", "red") => "finding_cause",
        ("", phase @ ("fixing" | "promoting")) => phase,
        ("", _) => "forming",
        (step, _) => step,
    };
    // The check that failed, for a red batch.
    let red_in = || {
        line.steps
            .iter()
            .rev()
            .find_map(|s| match (s.state.as_str(), s.id.as_str()) {
                ("failed", "lint") => Some("Red in lint"),
                ("failed", "build") => Some("Red in the build"),
                ("failed", "suites") => Some("Red in tests"),
                ("failed", "fast") => Some("Red in fast tests"),
                ("failed", "ci") => Some("Red in CI"),
                _ => None,
            })
            .unwrap_or("Red")
    };
    match step {
        "waiting_ahead" => return "Waiting for the batch ahead".into(),
        "promoting" => return format!("Pushing to {base}"),
        _ => {}
    }
    let progress = cur
        .and_then(|c| c.progress.as_ref())
        .filter(|p| p.total > 0);
    let suite = progress
        .filter(|p| p.unit == "suites")
        .map(|p| format!(", suite {} of {}", (p.done + 1).min(p.total), p.total))
        .unwrap_or_default();
    let waiting = cur.map_or("", |c| c.waiting.as_str());
    if waiting == "the freeze on landing" {
        return "Held by the freeze on landing".into();
    }
    // A wait with something still running beside it is not the line.
    let queued = waiting == "CI queued"
        || (!waiting.is_empty()
            && waiting != "CI running"
            && !line.suites.iter().any(|s| s.waiting.is_empty()));
    if queued {
        return format!("Waiting for a runner{suite}");
    }
    match step {
        "merging" => match progress.filter(|p| p.unit == "members") {
            Some(p) => format!("Merging, task {} of {}", (p.done + 1).min(p.total), p.total),
            None => "Merging".into(),
        },
        "lint" => format!("Running lint{suite}"),
        "build" => format!("Building{suite}"),
        "suites" => format!("Running tests{suite}"),
        "fast" => format!("Running fast tests{suite}"),
        "ci" => match progress.filter(|p| matches!(p.unit.as_str(), "jobs" | "checks")) {
            Some(p) => format!("CI, {} of {} {} done", p.done, p.total, p.unit),
            None => "Running CI".into(),
        },
        "finding_cause" => format!("{}, finding the cause", red_in()),
        "fixing" => format!("{}, fixing it", red_in()),
        _ => "Forming".into(),
    }
}

/// How far a batch is through its steps, 0 to 1 (#4280): the steps before the current one, and
/// the current one's own done/total (0 when unknown), over the steps there are. None without a
/// current step.
fn card_progress(cur: Option<&BatchCurrentStep>) -> Option<f64> {
    let cur = cur.filter(|c| c.total > 0)?;
    let within = cur
        .progress
        .as_ref()
        .filter(|p| p.total > 0)
        .map_or(0.0, |p| (p.done as f64 / p.total as f64).min(1.0));
    let done = f64::from(cur.index.saturating_sub(1)) + within;
    Some((done / f64::from(cur.total)).clamp(0.0, 1.0))
}

/// When the batch entered the phase it is in.
fn entered_phase(b: &mason_store::BatchRow, h: &PhaseHistory) -> u64 {
    h.rows
        .iter()
        .rev()
        .find(|r| r.batch == b.id)
        .map_or(b.at, |r| r.at)
}

/// [`BatchInfo`] of a batch from its row, its project's phase history and what its runs say.
/// Pure but for the clock text of a stuck reason.
#[cfg(test)]
fn describe_batch(
    b: &mason_store::BatchRow,
    h: &PhaseHistory,
    live: Option<&crate::batch_progress::Live>,
    frozen: bool,
    held: &[mason_store::HeldBackRow],
    now: u64,
) -> BatchInfo {
    describe_batch_with(b, h, live, frozen, held, now, None, false)
}

/// [`describe_batch`] with how far a forming batch's assembly has got: its words, and when it
/// last merged or resolved something. A forming batch is stuck when nothing has happened for
/// the limit, not when the phase as a whole is long (task 2818).
#[allow(clippy::too_many_arguments)]
fn describe_batch_with(
    b: &mason_store::BatchRow,
    h: &PhaseHistory,
    live: Option<&crate::batch_progress::Live>,
    frozen: bool,
    held: &[mason_store::HeldBackRow],
    now: u64,
    forming: Option<(String, u64)>,
    waiting_ahead: bool,
) -> BatchInfo {
    let ids = |s: &str| -> Vec<u64> { s.split(',').filter_map(|x| x.parse().ok()).collect() };
    let phase_ms = now.saturating_sub(entered_phase(b, h));
    let typical_ms = (!has_run_to_watch(&b.phase))
        .then(|| typical_from(&phase_durations(&h.rows, &h.finished, b.id, &b.phase)))
        .flatten();
    let (landed, parked) = (ids(&b.landed), ids(&b.parked));
    let all = ids(&b.tasks);
    // With progress to go by, the time that counts is the time since it last moved.
    let quiet_ms = forming
        .as_ref()
        .map_or(phase_ms, |(_, at)| now.saturating_sub(*at));
    let mut state = batch_state(&BatchFacts {
        phase: &b.phase,
        note: &b.note,
        round: b.round,
        total: all
            .iter()
            .filter(|t| !held.iter().any(|r| r.task == **t))
            .count(),
        landed: &landed,
        parked: &parked,
        phase_ms: quiet_ms,
        typical_ms,
        frozen,
        run: live,
        now,
        waiting_ahead,
    });
    if let Some((words, _)) = &forming {
        state.text = format!("{}: {words}", state.text);
        state.phase_words = state.text.clone();
    }
    let members = all
        .iter()
        .map(|t| BatchMember {
            task: *t,
            standing: held_standing(held, *t)
                .unwrap_or_else(|| member_standing(&b.phase, *t, &landed, &parked)),
        })
        .collect();
    BatchInfo {
        state,
        phase_ms,
        typical_ms,
        members,
        held_back: all
            .iter()
            .copied()
            .filter(|t| held.iter().any(|r| r.task == *t))
            .collect(),
        suites: live.map(|l| l.suites.clone()).unwrap_or_default(),
        last_progress_ms: live.map_or(0, |l| now.saturating_sub(l.last_progress_ms)),
        limit_ms: live.map_or(0, |l| l.limit_ms),
    }
}

/// What `batch_state` reads.
struct BatchFacts<'a> {
    phase: &'a str,
    note: &'a str,
    round: u64,
    total: usize,
    landed: &'a [u64],
    parked: &'a [u64],
    phase_ms: u64,
    typical_ms: Option<u64>,
    frozen: bool,
    /// What the batch's runs say, in a phase that has runs to watch.
    run: Option<&'a crate::batch_progress::Live>,
    now: u64,
    /// The batch's current step is waiting for the batch ahead: its time is that batch's.
    waiting_ahead: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct BatchState {
    text: String,
    /// `text` without the per-suite detail.
    phase_words: String,
    severity: &'static str,
    reason: String,
    remaining: usize,
}

/// With no history, a batch is stuck after this long in one phase.
const STUCK_NO_HISTORY_MS: u64 = 30 * 60_000;

/// No phase is called stuck before this long, whatever its usual stay (a promote takes seconds).
const STUCK_FLOOR_MS: u64 = 10 * 60_000;

/// When a batch with no run to watch counts as stuck in its phase: three times the usual time
/// there, or 30 minutes without history. A batch running suites is judged by its runs' own
/// progress instead ([`crate::batch_progress`]).
fn stuck_after(typical_ms: Option<u64>) -> u64 {
    typical_ms.map_or(STUCK_NO_HISTORY_MS, |t| {
        t.saturating_mul(3).max(STUCK_FLOOR_MS)
    })
}

/// The durations of every finished batch's stay in `phase`, from the recorded entries: a stay
/// ends at the batch's next entry, or at its end. `current` is left out.
fn phase_durations(
    rows: &[mason_store::BatchPhaseRow],
    finished: &std::collections::HashMap<u64, u64>,
    current: u64,
    phase: &str,
) -> Vec<u64> {
    let mut out = vec![];
    for (i, r) in rows.iter().enumerate() {
        if r.batch == current || r.phase != phase {
            continue;
        }
        let end = match rows.get(i + 1) {
            Some(n) if n.batch == r.batch => Some(n.at),
            _ => finished.get(&r.batch).copied(),
        };
        if let Some(e) = end {
            out.push(e.saturating_sub(r.at));
        }
    }
    out
}

/// The median of at least three samples; nothing with fewer.
fn typical_from(samples: &[u64]) -> Option<u64> {
    if samples.len() < 3 {
        return None;
    }
    let mut v = samples.to_vec();
    v.sort_unstable();
    Some(v[v.len() / 2])
}

/// The standing of a member the batch held back (#2783): deferred or sent back, with why.
fn held_standing(held: &[mason_store::HeldBackRow], task: u64) -> Option<String> {
    let r = held.iter().find(|r| r.task == task)?;
    let with = if r.mates.is_empty() {
        String::new()
    } else {
        format!("conflicts with {} in ", r.mates)
    };
    let kind = if r.kind == "deferred" {
        "deferred"
    } else {
        "sent back"
    };
    Some(format!(
        "{kind}: {with}{}",
        r.files.trim().replace('\n', ", ")
    ))
}

/// One member's own standing in its batch.
fn member_standing(phase: &str, task: u64, landed: &[u64], parked: &[u64]) -> String {
    if landed.contains(&task) {
        "landed".into()
    } else if parked.contains(&task) {
        "parked by blame".into()
    } else {
        match phase {
            "merged" => "integrating",
            "verifying" => "verifying",
            "red" => "verifying, red batch",
            "fixing" => "fixing forward",
            "promoting" => "pushing",
            "landed" => "landed",
            "yielded" => "yielded",
            "abandoned" => "abandoned",
            _ => "forming",
        }
        .into()
    }
}

/// The failing suites a red batch's note names: its first clause, up to a parenthesis.
fn red_suites(note: &str) -> String {
    let n = note.split(" (").next().unwrap_or(note);
    if let Some(i) = n.find(" is red in ") {
        let rest = &n[i + " is red in ".len()..];
        return rest.split(" and ").next().unwrap_or(rest).to_string();
    }
    n.trim().to_string()
}

/// The batch's state in words, how worried to be, and why. Display only: nothing here
/// decides a verdict.
fn batch_state(f: &BatchFacts) -> BatchState {
    let remaining = f
        .total
        .saturating_sub(f.landed.len() + f.parked.len())
        .min(f.total);
    let (_, words) = batch_phase(f.phase);
    let mut warns: Vec<String> = vec![];
    let mut stuck: Vec<String> = vec![];
    let text = if f.phase == "red" {
        let suite = red_suites(f.note);
        let held = f.note.contains("held") || f.note.contains("waits for the owner");
        if held {
            stuck.push("held: the red was not pinned on a task".into());
            format!("red in {suite}, held")
        } else if !f.parked.is_empty() {
            let blamed: Vec<String> = f.parked.iter().map(|t| format!("#{t}")).collect();
            warns.push(format!("a task was parked: blamed {}", blamed.join(", ")));
            format!("red in {suite}, blamed {}", blamed.join(", "))
        } else {
            warns.push("red: the batch is being split".into());
            format!(
                "red in {suite}, splitting (round {}, {remaining} tasks left)",
                f.round.max(1)
            )
        }
    } else if f.round > 1 && matches!(f.phase, "verifying" | "merged") {
        format!("{words} (round {})", f.round)
    } else {
        words.to_string()
    };
    if f.phase != "red" && !f.parked.is_empty() {
        warns.push(format!("{} task(s) parked from the batch", f.parked.len()));
    }
    if f.round > 1 && f.phase != "red" {
        warns.push(format!("it was split: round {}", f.round));
    }
    for (needle, why) in [
        ("rerun", "a check was rerun"),
        ("timed out", "a remote run was cut off at its limit"),
        ("known-red", "a known-red excuse applies"),
        ("known red", "a known-red excuse applies"),
    ] {
        if f.note.contains(needle) && !warns.iter().any(|w| w == why) {
            warns.push(why.into());
        }
    }
    // A count past the whole suite or well past its selection's total (#2258).
    if let Some(run) = f.run.filter(|_| has_run_to_watch(f.phase)) {
        warns.extend(run.warnings.iter().cloned());
    }
    if f.frozen
        && !matches!(
            f.phase,
            "landed" | "parked" | "failed" | "abandoned" | "yielded"
        )
    {
        stuck.push("the project is frozen".into());
    }
    let live = !matches!(
        f.phase,
        "landed" | "parked" | "failed" | "abandoned" | "yielded"
    );
    match f.run.filter(|_| has_run_to_watch(f.phase)) {
        Some(run) => {
            let quiet = f.now.saturating_sub(run.last_progress_ms);
            if run.waiting.is_none() && quiet > run.limit_ms {
                let seen = if run.last_seen.is_empty() {
                    "nothing since the phase began".to_string()
                } else {
                    run.last_seen.clone()
                };
                stuck.push(format!(
                    "no progress for {} min (last: {seen} at {})",
                    quiet / 60_000,
                    crate::update::clock_at(run.last_progress_ms)
                ));
            }
        }
        None => {
            let limit = stuck_after(f.typical_ms);
            if live && !f.waiting_ahead && f.phase_ms > limit {
                stuck.push(format!(
                    "no progress for {} min in this phase (limit {} min)",
                    f.phase_ms / 60_000,
                    limit / 60_000
                ));
            }
        }
    }
    let (severity, reason) = if !stuck.is_empty() {
        ("stuck", stuck.join("; "))
    } else if !warns.is_empty() {
        ("warn", warns.join("; "))
    } else {
        ("ok", String::new())
    };
    // A promoting batch says which step it is in and what it chases.
    let text = match f
        .run
        .and_then(|r| r.promote.as_ref())
        .filter(|_| f.phase == "promoting")
    {
        Some(p) => format!("{text}: {}", p.words()),
        None => text,
    };
    let phase_words = text.clone();
    let text = match f.run {
        Some(run) if !run.suites.is_empty() => {
            let lines: Vec<String> = run.suites.iter().map(crate::batch_progress::line).collect();
            format!("{text}: {}", lines.join("; "))
        }
        Some(crate::batch_progress::Live {
            waiting: Some(why), ..
        }) => format!("{text}: waiting: {why}"),
        _ => text,
    };
    // A wait with no suite to show is part of the words a client starts from.
    let phase_words = match f.run {
        Some(run) if run.suites.is_empty() => text.clone(),
        _ => phase_words,
    };
    BatchState {
        text,
        phase_words,
        severity,
        reason,
        remaining,
    }
}

/// The landing step the batch is in now, with its place among the batch's steps (#2657).
fn current_step(
    entries: &[landing_step::Entry],
    views: &[landing_step::StepView],
    waiting: String,
) -> Option<BatchCurrentStep> {
    let cur = landing_step::current(entries)?;
    let (index, total) = place(views, cur.step)?;
    Some(BatchCurrentStep {
        id: cur.step.id().into(),
        name: cur.step.name().into(),
        index,
        total,
        round: cur.round as u32,
        entered_ms: cur.entered_ms,
        waiting,
        ..Default::default()
    })
}

/// Put landing's note on the current step (#2658): a progress figure and one line of detail,
/// and what a planned suite waits for. A note for another step is ignored. Display only.
fn note_step(cur: &mut BatchCurrentStep, batch: u64, suites: &[BatchSuiteProgress]) {
    let Some(note) = crate::batch_progress::note_of(batch).filter(|n| n.step == cur.id) else {
        return;
    };
    if !note.planned.is_empty() {
        let (progress, detail, wait) = crate::batch_progress::suites_report(&note, suites);
        cur.progress = Some(progress);
        cur.detail = if note.detail.is_empty() {
            detail
        } else {
            format!("{detail}; {}", note.detail)
        };
        if cur.waiting.is_empty() {
            cur.waiting = wait;
        }
        return;
    }
    cur.detail = note.detail;
    cur.progress = note
        .figure
        .map(|(done, total, unit, approximate)| BatchProgress {
            done,
            total,
            unit,
            approximate,
        });
}

/// A batch's current step and its steps, from its store rows (#2657): what `GET /landing`
/// and `mason landing` print.
pub(crate) fn step_report(
    entries: &[landing_step::Entry],
) -> (Option<BatchCurrentStep>, Vec<BatchStep>) {
    let views = steps_view(entries);
    (
        current_step(entries, &views, String::new()),
        step_lines(&views, entries),
    )
}

/// The batch's steps as the protocol carries them: one per planned or entered step.
fn step_lines(views: &[landing_step::StepView], entries: &[landing_step::Entry]) -> Vec<BatchStep> {
    views
        .iter()
        .map(|v| BatchStep {
            id: v.step.id().into(),
            name: v.step.name().into(),
            state: v.state.word().into(),
            entered_ms: v.entered_ms,
            left_ms: v.left_ms,
            round: v.round as u32,
            outcome: entries
                .iter()
                .rfind(|e| e.step == v.step && e.outcome != landing_step::SKIPPED)
                .filter(|e| e.left_ms.is_some())
                .map(|e| e.outcome.clone())
                .filter(|o| o != "done" && o != "failed")
                .unwrap_or_default(),
        })
        .collect()
}

/// Every step entry of a batch, every round's, as the batch page lists them.
fn detail_steps(entries: &[landing_step::Entry]) -> Vec<BatchStep> {
    entries
        .iter()
        .map(|e| BatchStep {
            id: e.step.id().into(),
            name: e.step.name().into(),
            state: if e.outcome == landing_step::SKIPPED {
                "skipped"
            } else if e.left_ms.is_none() {
                "current"
            } else if e.outcome == "failed" || e.outcome == landing_step::INTERRUPTED {
                "failed"
            } else {
                "done"
            }
            .into(),
            entered_ms: e.entered_ms,
            left_ms: e.left_ms.unwrap_or(0),
            round: e.round as u32,
            outcome: if matches!(e.outcome.as_str(), "done" | "failed" | "") {
                String::new()
            } else {
                e.outcome.clone()
            },
        })
        .collect()
}

/// Phases a batch goes through while landing: forming, integrating, running suites, landing.
const LANDING_PHASES: u32 = 4;

/// The batch row's phase as (index, words), matching the progress cells in landing.rs.
fn batch_phase(phase: &str) -> (u32, &'static str) {
    match phase {
        "merged" => (1, "integrating"),
        "verifying" | "red" => (2, "running suites"),
        "fixing" => (3, "fixing forward"),
        "promoting" => (3, "pushing"),
        "landed" => (LANDING_PHASES, "landed"),
        // Stopped for an update, or left by a daemon that restarted: neither is forming.
        "yielded" => (0, "yielded"),
        "abandoned" => (0, "abandoned"),
        _ => (0, "forming"),
    }
}

/// Why a queued task waits. `frozen` is the freeze's fix task when the project is frozen;
/// `config` is (batches at once, window seconds), absent when landing.toml is unreadable.
fn queued_why(
    frozen: Option<Option<u64>>,
    paused: bool,
    live: usize,
    config: Option<(usize, u64)>,
) -> String {
    if let Some(fix) = frozen {
        return match fix {
            Some(n) => format!("frozen until #{n} lands"),
            None => "frozen".into(),
        };
    }
    if paused {
        return "paused".into();
    }
    if live > 0 && config.is_none_or(|(par, _)| live >= par.max(1)) {
        return format!("behind {live} batch{}", if live == 1 { "" } else { "es" });
    }
    match config {
        Some((_, w)) if w > 0 => format!("waiting for the {w}s window to close"),
        _ => "waiting for the next batch".into(),
    }
}

/// A queued task kept behind an earlier one says so in place of the window text; a freeze wins.
fn queued_why_apart(
    why: String,
    frozen: bool,
    position: u32,
    waits: &[crate::landing::QueueWait],
    task: u64,
) -> String {
    if frozen {
        return why;
    }
    // The last entry for a task is the overlap, which is the more specific one.
    match waits.iter().rfind(|w| w.task == task) {
        Some(w) => format!("queued #{position}, {}", w.text),
        None => why,
    }
}

/// For each planned group, the task whose batch it follows: set when a task of the group is kept
/// apart from (or in another lane than) a task of an earlier group, so it forms only after that
/// batch lands, not when the window ends.
fn follows_batch(
    groups: &[mason_landing::plan::PlannedGroup],
    waits: &[crate::landing::QueueWait],
) -> Vec<Option<u64>> {
    groups
        .iter()
        .enumerate()
        .map(|(i, g)| {
            waits
                .iter()
                .filter(|w| g.tasks.contains(&w.task))
                .find(|w| groups[..i].iter().any(|e| e.tasks.contains(&w.behind)))
                .map(|w| w.behind)
        })
        .collect()
}

/// A queued task's reason with ` · held: update` when a masond update drain holds its project.
fn with_update_hold(why: String, held: bool) -> String {
    if held {
        format!("{why} · held: update")
    } else {
        why
    }
}

/// The `gha` and `gha-macos` pools for the monitors' limit control (#1261): the limit, the
/// account ceiling, MASON's units and the other workflows', and how many requests wait. Always
/// sent, so an idle view can still raise the limit. A pool the daemon has no capacity for is left
/// out.
pub fn runner_pools(d: &crate::daemon::Daemon) -> Vec<mason_protocol::RunnerPool> {
    let snap = d.broker.snapshot();
    let gha = &snap["gha"];
    let num = |v: &serde_json::Value| v.as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as u32;
    let mut waiting = [0u32; 2];
    for w in gha["waiters"].as_array().into_iter().flatten() {
        for (i, name) in [mason_scheduler::GHA, mason_scheduler::GHA_MACOS]
            .iter()
            .enumerate()
        {
            if w["uses"].get(*name).is_some() {
                waiting[i] += 1;
            }
        }
    }
    let mut out = Vec::new();
    for (i, name) in [mason_scheduler::GHA, mason_scheduler::GHA_MACOS]
        .into_iter()
        .enumerate()
    {
        let Some(limit) = d.broker.limit(name) else {
            continue;
        };
        let (ceiling, other) = if i == 0 {
            (num(&gha["ceiling"]), num(&gha["other"]))
        } else {
            (num(&gha["macos"]["ceiling"]), num(&gha["macos"]["other"]))
        };
        let used = d.broker.used(name);
        // MASON's share: what is held beyond the other workflows' jobs and the part of the limit
        // above the ceiling.
        let phantom = other.min(limit)
            + limit
                .saturating_sub(ceiling)
                .min(limit.saturating_sub(other.min(limit)));
        out.push(mason_protocol::RunnerPool {
            name: name.into(),
            limit,
            ceiling,
            used,
            mason: used.saturating_sub(phantom),
            other,
            waiting: waiting[i],
        });
    }
    out
}

/// The runs out on GitHub now, by pool and by what they are for. `None` when there are none.
pub fn remote_summary(
    d: &crate::daemon::Daemon,
    holds: &[crate::remote::RemoteHold],
) -> Option<mason_protocol::RemoteSummary> {
    if holds.is_empty() {
        return None;
    }
    let mut out = mason_protocol::RemoteSummary::default();
    for name in ["gha", "gha-macos"] {
        if let Some(limit) = d.broker.limit(name) {
            out.pools.push(mason_protocol::PoolUse {
                name: name.into(),
                used: d.broker.used(name),
                limit,
            });
        }
    }
    for h in holds {
        let units = h.units.get("gha").copied().unwrap_or(1);
        match h.kind.as_str() {
            "check" => out.checks += units,
            "test_step" => out.test_steps += units,
            "debt" => out.debts += units,
            _ => out.batches += units,
        }
        let (url, runs_on) = crate::remote::record_view(&h.record);
        out.runs.push(mason_protocol::RemoteRun {
            kind: if h.kind.is_empty() {
                "batch".into()
            } else {
                h.kind.clone()
            },
            task: h.task,
            runs_on,
            url,
            units,
            label: h.label.clone(),
        });
    }
    Some(out)
}

#[cfg(test)]
mod batch_phase_tests {
    use super::*;

    #[test]
    fn land_now_is_offered_until_the_batch_starts_promoting() {
        for phase in ["forming", "merged", "verifying"] {
            assert_eq!(batch_actions(phase, true), ["land_now"], "{phase}");
        }
        for phase in ["promoting", "landed", "parked", "failed", "red"] {
            assert!(batch_actions(phase, true).is_empty(), "{phase}");
        }
        assert!(batch_actions("verifying", false).is_empty(), "not running");
    }

    #[test]
    fn suites_are_phase_two_of_four() {
        assert_eq!(batch_phase("verifying"), (2, "running suites"));
        assert_eq!(batch_phase("forming"), (0, "forming"));
        assert_eq!(batch_phase("promoting").0, 3);
    }

    #[test]
    fn an_update_hold_ends_the_queued_reason() {
        assert_eq!(
            with_update_hold("behind 1 batch".into(), true),
            "behind 1 batch · held: update"
        );
        assert_eq!(
            with_update_hold("behind 1 batch".into(), false),
            "behind 1 batch"
        );
        let frozen = queued_why(Some(Some(12)), false, 0, None);
        assert_eq!(
            with_update_hold(frozen, true),
            "frozen until #12 lands · held: update"
        );
    }

    #[test]
    fn a_queued_task_says_why_it_waits() {
        assert_eq!(queued_why(None, false, 1, Some((1, 30))), "behind 1 batch");
        assert_eq!(queued_why(None, false, 2, Some((2, 0))), "behind 2 batches");
        assert_eq!(
            queued_why(Some(Some(12)), false, 1, Some((1, 0))),
            "frozen until #12 lands"
        );
        assert_eq!(queued_why(None, true, 0, None), "paused");
        assert_eq!(
            queued_why(None, false, 0, Some((1, 30))),
            "waiting for the 30s window to close"
        );
        assert_eq!(
            queued_why(None, false, 1, Some((2, 30))),
            "waiting for the 30s window to close"
        );
    }
}

/// Whether a task is waiting: the same activities `why_waiting` explains.
pub(crate) fn is_waiting(t: &Task) -> bool {
    matches!(
        t.activity,
        Activity::Waiting(_) | Activity::Held(_) | Activity::Paused
    )
}

/// Order of the Queued section: tasks waiting for a slot first, then by rank.
pub(crate) fn sort_queued<R: Ord>(tasks: &mut [&Task], rank: impl Fn(&Task) -> R) {
    tasks.sort_by_cached_key(|t| (t.activity != Activity::Waiting(WaitReason::Slot), rank(t)));
}

/// Order of every section but Queued: tasks that are not waiting first, then
/// the one that entered the state most recently, then the higher id.
fn sort_unqueued(tasks: &mut [&Task]) {
    tasks.sort_by_key(|t| {
        (
            is_waiting(t),
            std::cmp::Reverse(t.state_entered_at),
            std::cmp::Reverse(t.id),
        )
    });
}

#[cfg(test)]
mod section_order_tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn task(id: u64, at: u64, activity: Activity) -> Task {
        Task {
            approved_text: None,
            id: TaskId(id),
            project: ProjectId(1),
            title: String::new(),
            body: String::new(),
            priority: Priority::Normal,
            trust: TrustSource::Owner,
            enqueued_at: Timestamp(0),
            state_entered_at: Timestamp(at),
            state: State::Testing,
            activity,
            landed: None,
            explored: false,
            blockers: BTreeSet::new(),
            needed: BTreeSet::new(),
            not_before: None,
            paused: false,
            failures: 0,
            attempts: BTreeMap::new(),
            decision: None,
            cancel_keeps_branch: false,
            failure: None,
            failure_class: None,
            failure_cause: None,
            def: String::new(),
            step: String::new(),
            step_attempts: BTreeMap::new(),
            route: None,
            explore_returns: 0,
            approved: false,
            force_explore: false,
            refine: None,
            split_into: vec![],
            started_at: None,
            state_log: vec![],
        }
    }

    #[test]
    fn tasks_that_are_not_waiting_come_first_then_newest_first() {
        let a = task(1, 10, Activity::Running);
        let b = task(
            2,
            30,
            Activity::Waiting(WaitReason::On("a test slot".into())),
        );
        let c = task(3, 30, Activity::Running);
        let d = task(4, 20, Activity::Paused);
        let e = task(5, 25, Activity::Held(BTreeSet::from([TaskId(9)])));
        let mut v = vec![&a, &b, &c, &d, &e];
        sort_unqueued(&mut v);
        let ids: Vec<u64> = v.iter().map(|t| t.id.0).collect();
        assert_eq!(ids, vec![3, 1, 2, 5, 4]);
    }

    #[test]
    fn queued_keeps_slot_waiters_first_then_rank_order() {
        let a = task(1, 50, Activity::Paused);
        let b = task(2, 10, Activity::Waiting(WaitReason::Slot));
        let c = task(3, 40, Activity::Running);
        let d = task(4, 20, Activity::Waiting(WaitReason::Slot));
        let mut v = vec![&a, &b, &c, &d];
        // Rank is the id here: neither the activity order nor age enters it.
        sort_queued(&mut v, |t| t.id.0);
        let ids: Vec<u64> = v.iter().map(|t| t.id.0).collect();
        assert_eq!(ids, vec![2, 4, 1, 3]);
    }
}

#[cfg(test)]
mod tile_label_tests {
    use super::*;

    #[test]
    fn needs_attention_reads_stuck_and_the_rest_keep_their_names() {
        assert_eq!(tile_label_of(State::NeedsAttention), "stuck");
        assert_eq!(tile_label_of(State::Queued), "queued");
        assert_eq!(tile_label_of(State::Exploring), "exploring");
        assert_eq!(tile_label_of(State::Landed), "landed");
        assert_eq!(title_of(State::NeedsAttention), "Needs you");
    }
}

#[cfg(test)]
mod index_tests {
    use super::*;

    fn run(id: u64, task: u64, name: &str, at: u64, ok: bool) -> StepRun {
        StepRun {
            id: StepRunId(id),
            task: TaskId(task),
            step: State::Developing,
            name: name.into(),
            attempt: 1,
            started_at: Timestamp(at),
            outcome: ok.then_some(StepOutcome::Succeeded),
        }
    }

    /// Every task in project 1 and still under way.
    fn under_way(_: TaskId) -> Option<(ProjectId, Option<u64>)> {
        Some((ProjectId(1), None))
    }

    /// The code this index replaced: every run scans every run.
    fn naive(runs: &[StepRun], step: &str) -> Option<(u64, u64)> {
        let mut spans = vec![];
        for r in runs
            .iter()
            .filter(|r| r.name == step && r.outcome == Some(StepOutcome::Succeeded))
        {
            let next = runs
                .iter()
                .filter(|n| n.task == r.task && n.id.0 > r.id.0)
                .map(|n| n.started_at.0)
                .min();
            if let Some(end) = next {
                spans.push(end.saturating_sub(r.started_at.0));
            }
        }
        mason_core::progress::middle_half(&spans)
    }

    /// A deterministic spread of tasks, steps, outcomes and starts that go
    /// backwards now and then (the old code took the earliest later start).
    fn data(tasks: u64) -> Vec<StepRun> {
        let names = ["explore", "develop", "test", "land"];
        let mut runs = vec![];
        let mut id = 0;
        for t in 0..tasks {
            for k in 0..6u64 {
                id += 1;
                let at = 10_000 + t * 7 + k * (3 + (t * 13 + k * 5) % 11) * 1_000
                    - if (t + k) % 5 == 4 { 2_500 } else { 0 };
                runs.push(run(
                    id,
                    t,
                    names[((t + k) % 4) as usize],
                    at,
                    (t + 2 * k) % 7 != 0,
                ));
            }
        }
        runs
    }

    #[test]
    fn typical_figures_match_the_code_they_replaced() {
        let runs = data(60);
        let ix = RunIndex::build(runs.iter(), under_way);
        let mut some = 0;
        for name in ["explore", "develop", "test", "land", "nothing", ""] {
            let want = naive(&runs, name).filter(|_| !name.is_empty());
            some += usize::from(want.is_some());
            assert_eq!(ix.typical(ProjectId(1), name), want, "{name}");
        }
        assert!(some >= 3, "the data must exercise real figures");
    }

    #[test]
    fn building_the_index_visits_each_run_a_fixed_number_of_times() {
        // By construction, not by timing: the visits grow in step with the runs.
        for n in [50, 500, 5_000] {
            let runs = data(n);
            let ix = RunIndex::build(runs.iter(), under_way);
            assert_eq!(ix.visits, 2 * runs.len(), "{n} tasks");
            // A row reads one task's runs and never the whole history.
            assert_eq!(ix.of_task(TaskId(0)).len(), 6);
        }
    }

    #[test]
    fn a_tasks_runs_are_sorted_and_its_last_start_is_the_latest() {
        let runs = [run(5, 1, "a", 10, true), run(2, 1, "a", 30, true)];
        let ix = RunIndex::build(runs.iter(), under_way);
        let ids: Vec<u64> = ix.of_task(TaskId(1)).iter().map(|r| r.id.0).collect();
        assert_eq!(ids, vec![2, 5]);
        assert_eq!(ix.last_start[&TaskId(1)], 30);
    }

    const MIN: u64 = 60_000;

    /// One succeeded `land` run per task, started at `start` and the task's only run.
    fn land_runs(tasks: u64, start: u64) -> Vec<StepRun> {
        (1..=tasks)
            .map(|t| run(t, t, "land", start, true))
            .collect()
    }

    /// Task `t` of project 1 landed `19 + t` minutes after `start`.
    fn landed(start: u64) -> impl Fn(TaskId) -> Option<(ProjectId, Option<u64>)> {
        move |t| Some((ProjectId(1), Some(start + (19 + t.0) * MIN)))
    }

    #[test]
    fn a_last_land_run_ends_when_its_task_landed() {
        let runs = land_runs(5, 1_000);
        let ix = RunIndex::build(runs.iter(), landed(1_000));
        assert_eq!(ix.typical_hi(ProjectId(1), "land"), Some(23 * MIN));
        // Another project's landings say nothing about this one.
        assert_eq!(ix.typical_hi(ProjectId(2), "land"), None);
        // Not landed yet, or a state entered before the run began: no span.
        let ix = RunIndex::build(runs.iter(), under_way);
        assert_eq!(ix.typical_hi(ProjectId(1), "land"), None);
        let ix = RunIndex::build(runs.iter(), |_| Some((ProjectId(1), Some(999))));
        assert_eq!(ix.typical_hi(ProjectId(1), "land"), None);
    }

    /// The `stuck:task` findings for a task that has been landing, silent, for `ms`,
    /// after `landings` landed tasks whose land runs took 20 minutes and up.
    fn stuck_landing(landings: u64, ms: u64) -> Vec<String> {
        use mason_core::health::{judge, Facts, Limits, TaskFact};
        let runs = land_runs(landings, 1_000);
        let ix = RunIndex::build(runs.iter(), landed(1_000));
        let x = Facts {
            tasks: vec![TaskFact {
                id: 99,
                state: "landing".into(),
                is_step: true,
                in_state_ms: ms,
                typical_hi_ms: ix.typical_hi(ProjectId(1), "land"),
                silent_ms: ms,
                ..Default::default()
            }],
            ..Default::default()
        };
        judge(&x, &Limits::default())
            .into_iter()
            .filter(|f| f.key.starts_with("stuck:task:"))
            .map(|f| f.summary)
            .collect()
    }

    #[test]
    fn landed_tasks_give_the_judge_a_typical_landing_time() {
        assert!(stuck_landing(5, 40 * MIN).is_empty());
        let out = stuck_landing(5, 240 * MIN);
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("usually at most 23 min"), "{out:?}");
        // Three landings are too few to say a typical time: the landing floor applies.
        assert!(stuck_landing(3, 40 * MIN).is_empty());
        let out = stuck_landing(3, 240 * MIN);
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("no history for this step"), "{out:?}");
    }
}

/// What the owner may do to a batch (or a task in it): Land now, while it runs and has not
/// started promoting.
fn batch_actions(phase: &str, running: bool) -> Vec<String> {
    if running && matches!(phase, "forming" | "merged" | "verifying") {
        vec!["land_now".into()]
    } else {
        vec![]
    }
}

#[cfg(test)]
mod batch_state_tests {
    use super::*;

    fn facts<'a>(
        phase: &'a str,
        note: &'a str,
        round: u64,
        phase_ms: u64,
        typical_ms: Option<u64>,
    ) -> BatchFacts<'a> {
        BatchFacts {
            phase,
            note,
            round,
            total: 5,
            landed: &[],
            parked: &[],
            phase_ms,
            typical_ms,
            frozen: false,
            run: None,
            now: 0,
            waiting_ahead: false,
        }
    }

    fn row(batch: u64, phase: &str, at: u64) -> mason_store::BatchPhaseRow {
        mason_store::BatchPhaseRow {
            batch,
            phase: phase.into(),
            at,
        }
    }

    /// A forming batch whose assembly keeps moving is not stuck whatever its phase has taken;
    /// one that has not moved for the limit is (task 2818).
    #[test]
    fn a_forming_batch_is_stuck_only_when_its_assembly_stops_moving() {
        let b = mason_store::BatchRow {
            id: 1559,
            project: "mason".into(),
            at: 0,
            finished_at: None,
            phase: "forming".into(),
            tasks: "1,2,3,4".into(),
            ..Default::default()
        };
        let h = PhaseHistory {
            rows: vec![row(1559, "forming", 0)],
            finished: Default::default(),
        };
        let words = "resolving conflicts: 2 of 3, now #3 (a.rs); merged 2 of 4".to_string();
        let now = 35 * MIN;
        // Nothing reported, 35 minutes in the phase (no history: 30): the old judgement.
        let old = describe_batch_with(&b, &h, None, false, &[], now, None, false);
        assert_eq!(old.state.severity, "stuck");
        // The last resolution ended a minute ago.
        let moving = describe_batch_with(
            &b,
            &h,
            None,
            false,
            &[],
            now,
            Some((words.clone(), now - MIN)),
            false,
        );
        assert_eq!(moving.state.severity, "ok", "{}", moving.state.reason);
        assert!(
            moving.state.text.contains("resolving conflicts: 2 of 3"),
            "{}",
            moving.state.text
        );
        // A resolver that never returns: nothing for 31 minutes.
        let quiet = describe_batch_with(
            &b,
            &h,
            None,
            false,
            &[],
            now,
            Some((words, now - 31 * MIN)),
            false,
        );
        assert_eq!(quiet.state.severity, "stuck");
        assert!(
            quiet.state.reason.contains("no progress for 31 min"),
            "{}",
            quiet.state.reason
        );
    }

    #[test]
    fn a_red_batch_in_a_split_round_is_a_warning_not_running_suites() {
        let s = batch_state(&facts(
            "red",
            "lint is red in lint (3 tests)",
            1,
            1_000,
            None,
        ));
        assert_eq!(s.severity, "warn");
        assert!(
            s.text.contains("splitting (round 1, 5 tasks left)"),
            "{}",
            s.text
        );
        assert!(!s.text.contains("running suites"));
    }

    #[test]
    fn a_batch_verifying_past_stuck_after_is_stuck() {
        // A phase with a long usual stay: three times it.
        let limit = stuck_after(Some(300_000));
        assert_eq!(limit, 900_000);
        let s = batch_state(&facts("merged", "", 1, limit + 1, Some(300_000)));
        assert_eq!(s.severity, "stuck");
        let s = batch_state(&facts("merged", "", 1, limit - 1, Some(300_000)));
        assert_eq!(s.severity, "ok");
        assert_eq!(stuck_after(None), 30 * 60_000);
    }

    #[test]
    fn stuck_after_never_yields_under_the_floor() {
        for t in [0, 1, 5_000, 60_000, STUCK_FLOOR_MS / 3] {
            assert!(stuck_after(Some(t)) >= STUCK_FLOOR_MS, "{t}");
        }
        let s = batch_state(&facts("merged", "", 1, STUCK_FLOOR_MS + 1, Some(3_000)));
        assert!(s.reason.contains("limit 10 min"), "{}", s.reason);
        assert!(!s.reason.contains("limit 0 min"));
    }

    #[test]
    fn a_promoting_batch_names_its_fold_and_is_not_stuck_while_a_fold_run_waits() {
        let now = ENTERED + 35 * MIN;
        let mut run = run_on(Host::GitHub("o/r".into()));
        run.id = "b1010-r2-fold-lint-lint1".into();
        run.name = "lint".into();
        let mut l = live(run, &records(ENTERED, 0), &[]);
        l.last_progress_ms = now - MIN;
        l.promote = Some(crate::batch_progress::Promote {
            step: "re-checking".into(),
            fold: 3,
            commits: vec!["abc1234 Fix a thing".into()],
            moved: 3,
            counted: 1,
            uncounted: 2,
            at_ms: now - MIN,
        });
        let s = batch_state(&BatchFacts {
            run: Some(&l),
            now,
            ..facts("promoting", "", 2, 35 * MIN, None)
        });
        assert_ne!(s.severity, "stuck", "{}", s.reason);
        assert!(
            s.text.starts_with("pushing: develop moved (3 commits"),
            "{}",
            s.text
        );
        assert!(s.text.contains("abc1234 Fix a thing"), "{}", s.text);
        assert!(s.text.contains("lint"), "{}", s.text);
        assert!(!s.text.contains("landing"));
        assert!(!s.reason.contains("limit 0"));
    }

    #[test]
    fn a_promoting_batch_lists_its_tasks_as_pushing() {
        assert_eq!(member_standing("promoting", 1, &[], &[]), "pushing");
        assert_eq!(batch_phase("promoting").1, "pushing");
    }

    #[test]
    fn typical_time_is_the_median_of_three_phase_durations_and_absent_with_fewer() {
        let rows = vec![
            row(1, "verifying", 0),
            row(1, "promoting", 100),
            row(2, "verifying", 0),
            row(2, "promoting", 300),
            row(3, "verifying", 0),
            row(3, "promoting", 200),
            row(4, "verifying", 0),
        ];
        let finished = std::collections::HashMap::new();
        let d = phase_durations(&rows, &finished, 4, "verifying");
        assert_eq!(typical_from(&d), Some(200));
        assert_eq!(typical_from(&d[..2]), None);
    }

    // ---- s1444: the run's own progress ----

    use crate::batch_progress::{assemble, BatchProgressInputs, Live};
    use crate::remote_runs::{Job, Seen};
    use crate::running::{Host, Kind, Run};
    use mason_core::progress::{Figure, Progress, SubProgress};

    const MIN: u64 = 60_000;
    /// When the fixture batch entered `verifying`.
    const ENTERED: u64 = 1_000 * MIN;

    fn run_on(host: Host) -> Run {
        Run {
            id: "b1010-r1-0-u-cargo-workspace".into(),
            project: "mason".into(),
            task: None,
            kind: Kind::Batch,
            name: "cargo-workspace".into(),
            host,
            since_ms: ENTERED,
            url: String::new(),
        }
    }

    /// The members' records: the first holds the suite's count, left from an earlier run.
    fn records(updated: u64, done: u64) -> Vec<Progress> {
        (1..=6)
            .map(|run| {
                let mut p = Progress::new(run, "land", ENTERED);
                p.message = "batch: running suites".into();
                // The landing record carries the batch's own counts (unit "phases").
                p.unit = "phases".into();
                p.updated_at_ms = updated;
                if run <= 2 {
                    p.subs.push(SubProgress {
                        name: "cargo-workspace".into(),
                        unit: "tests".into(),
                        done: Figure::counted(done),
                        total: Figure::expected(3635),
                        ..Default::default()
                    });
                }
                p
            })
            .collect()
    }

    /// Batch #1010's shape: six members, and a history of 20 two-minute narrowed stays and 10
    /// sixty-minute whole-suite stays in `verifying`.
    fn batch_1010() -> (mason_store::BatchRow, PhaseHistory) {
        let b = mason_store::BatchRow {
            id: 1010,
            project: "mason".into(),
            at: ENTERED - MIN,
            finished_at: None,
            phase: "verifying".into(),
            tasks: "1445,1380,1381,1395,1446,1387".into(),
            landed: String::new(),
            parked: String::new(),
            note: String::new(),
            head: String::new(),
            round: 1,
            ..Default::default()
        };
        let mut rows = vec![];
        let mut finished = std::collections::HashMap::new();
        for n in 0..30u64 {
            let (batch, at) = (900 + n, n * 100 * MIN);
            rows.push(row(batch, "verifying", at));
            let length = if n < 20 { 2 * MIN } else { 60 * MIN };
            finished.insert(batch, at + length);
        }
        rows.push(row(1010, "verifying", ENTERED));
        (b, PhaseHistory { rows, finished })
    }

    fn live(run: Run, records: &[Progress], remote: &[Seen]) -> Live {
        assemble(&BatchProgressInputs {
            entered_ms: ENTERED,
            records,
            runs: &[run],
            remote,
            node_waits: &[],
            slot_wait: None,
            broker_waits: &[],
            expected: &|_| Some(3635),
            whole: &|_| Some(3635),
            groups: &[],
            lint: &[],
            web_base: "",
            pool: (0, 0),
        })
    }

    #[test]
    fn a_whole_suite_run_that_reports_progress_is_not_stuck_whatever_the_median() {
        let (b, h) = batch_1010();
        let now = ENTERED + 40 * MIN;
        let live = live(
            run_on(Host::Node("marmot".into())),
            &records(now - 2 * MIN, 1212),
            &[],
        );
        // Even a short usual time says nothing about a phase with a run to watch.
        let s = batch_state(&BatchFacts {
            run: Some(&live),
            now,
            ..facts("verifying", "", 1, 40 * MIN, Some(2 * MIN))
        });
        assert_eq!(s.severity, "ok", "{}", s.reason);
        assert_eq!(
            s.text,
            "running suites: cargo-workspace on marmot, 1,212 of ~3,635 tests"
        );
        assert_eq!(s.phase_words, "running suites");
        let info = describe_batch(&b, &h, Some(&live), false, &[], now);
        assert_eq!(info.typical_ms, None);
        assert_eq!(info.last_progress_ms, 2 * MIN);
    }

    #[test]
    fn a_count_past_the_whole_suite_raises_the_batch_to_warn() {
        let now = ENTERED + 40 * MIN;
        let live = live(
            run_on(Host::Node("marmot".into())),
            &records(now - 2 * MIN, 20_158),
            &[],
        );
        let s = batch_state(&BatchFacts {
            run: Some(&live),
            now,
            ..facts("verifying", "", 1, 40 * MIN, None)
        });
        assert_eq!(s.severity, "warn");
        assert_eq!(
            s.reason,
            "cargo-workspace: 20,158 tests — more than the whole suite (~3,635): the run repeats tests"
        );
        assert_eq!(
            s.text,
            "running suites: cargo-workspace on marmot, 20,158 of ~3,635 tests"
        );
    }

    #[test]
    fn a_run_that_stopped_reporting_is_stuck_and_says_what_it_last_saw() {
        let (b, h) = batch_1010();
        let now = ENTERED + 40 * MIN;
        let live = live(
            run_on(Host::Node("marmot".into())),
            &records(now - 30 * MIN, 1212),
            &[],
        );
        let info = describe_batch(&b, &h, Some(&live), false, &[], now);
        assert_eq!(info.state.severity, "stuck");
        assert!(
            info.state
                .reason
                .starts_with("no progress for 30 min (last: cargo-workspace 1,212 tests at "),
            "{}",
            info.state.reason
        );
    }

    #[test]
    fn a_split_round_names_the_subset_run() {
        let now = ENTERED + 5 * MIN;
        let live = live(run_on(Host::Node("marmot".into())), &records(now, 640), &[]);
        let s = batch_state(&BatchFacts {
            run: Some(&live),
            now,
            ..facts("red", "x is red in unit (1 test)", 2, 5 * MIN, None)
        });
        assert_eq!(
            s.text,
            "red in unit, splitting (round 2, 5 tasks left): cargo-workspace on marmot, 640 of ~3,635 tests"
        );
        assert_eq!(
            s.phase_words,
            "red in unit, splitting (round 2, 5 tasks left)"
        );
    }

    #[test]
    fn batch_1010_on_github_names_its_run_and_is_stuck_only_when_the_run_goes_quiet() {
        let (b, h) = batch_1010();
        let now = ENTERED + 19 * MIN;
        let github = |polled: Option<u64>| Seen {
            id: "b1010-r1-0-u-cargo-workspace".into(),
            waiting: false,
            jobs: vec![Job {
                name: "run".into(),
                state: "running".into(),
                step: "cargo test".into(),
                step_index: 4,
                steps_total: 7,
                ..Default::default()
            }],
            polled_ms: polled,
            ..Default::default()
        };
        let on_github = || run_on(Host::GitHub("ubuntu-latest".into()));
        // The members' records have not moved since the phase began; the polls have.
        let healthy = live(
            on_github(),
            &records(ENTERED, 3635),
            &[github(Some(now - MIN))],
        );
        let info = describe_batch(&b, &h, Some(&healthy), false, &[], now);
        assert_eq!(info.members.len(), 6);
        assert_eq!(info.state.severity, "ok", "{}", info.state.reason);
        assert_eq!(
            info.state.text,
            "running suites: cargo-workspace on GitHub, step 4 of 7 (cargo test)"
        );
        assert_eq!(info.typical_ms, None, "never `usually ~2 min`");
        assert_eq!(info.phase_ms, 19 * MIN);
        assert_eq!(info.suites.len(), 1);
        assert_eq!(
            info.suites[0].done, 0,
            "the record's old count is not shown"
        );

        let now = ENTERED + 45 * MIN;
        let quiet = live(on_github(), &records(ENTERED, 3635), &[github(None)]);
        let info = describe_batch(&b, &h, Some(&quiet), false, &[], now);
        assert_eq!(info.state.severity, "stuck");
        assert!(
            info.state.reason.starts_with(
                "no progress for 45 min (last: cargo-workspace step 4 of 7 (cargo test) at "
            ),
            "{}",
            info.state.reason
        );
    }

    #[test]
    fn a_batch_waiting_for_a_slot_is_not_stuck() {
        let now = ENTERED + 45 * MIN;
        let live = assemble(&BatchProgressInputs {
            entered_ms: ENTERED,
            records: &records(ENTERED, 0),
            runs: &[],
            remote: &[],
            node_waits: &[],
            slot_wait: Some("waiting for a compile slot".into()),
            broker_waits: &[],
            expected: &|_| None,
            whole: &|_| None,
            groups: &[],
            lint: &[],
            web_base: "",
            pool: (0, 0),
        });
        let s = batch_state(&BatchFacts {
            run: Some(&live),
            now,
            ..facts("verifying", "", 1, 45 * MIN, None)
        });
        assert_eq!(s.severity, "ok");
        assert_eq!(s.phase_words, s.text);
        assert!(
            s.text.ends_with("waiting: waiting for a compile slot"),
            "{}",
            s.text
        );
    }
}

#[cfg(test)]
mod banner_level_tests {
    use super::*;

    #[test]
    fn every_banner_kind_gets_its_level() {
        let table = [
            ("push_auth", "action"),
            ("git_credentials", "action"),
            ("pair_request", "action"),
            ("health", "action"),
            ("definition", "action"),
            ("credentials", "action"),
            ("provider_budget", "action"),
            ("provider_hold", "action"),
            ("release", "action"),
            ("landing_frozen", "warning"),
            ("paused", "warning"),
            ("ci_watch", "warning"),
            ("ci_watch_quiet", "info"),
            ("review", "info"),
            ("recovery_handoff", "action"),
            ("provider_limit", "info"),
            ("provider_outage", "info"),
            ("provider_overage", "info"),
            ("provider_extra_billing", "info"),
            ("provider_warning", "info"),
            ("something_new", "warning"),
        ];
        for (kind, level) in table {
            assert_eq!(banner_level(kind), level, "{kind}");
        }
    }

    #[test]
    fn a_release_banner_is_above_the_routine_rows() {
        let mut b: Vec<Banner> = ["long_wait", "paused", "debt", "project_ready", "release"]
            .iter()
            .map(|k| Banner {
                kind: (*k).into(),
                ..Default::default()
            })
            .collect();
        sink_routine(&mut b);
        let got: Vec<&str> = b.iter().map(|b| b.kind.as_str()).collect();
        assert_eq!(
            got,
            ["paused", "release", "long_wait", "debt", "project_ready"]
        );
    }

    #[test]
    fn a_held_back_member_reads_as_deferred_with_its_mates() {
        let row = |kind: &str| mason_store::HeldBackRow {
            task: 7,
            kind: kind.into(),
            files: "docs/exit-scripts/census.tsv".into(),
            mates: "#2403".into(),
        };
        assert_eq!(
            held_standing(&[row("deferred")], 7).as_deref(),
            Some("deferred: conflicts with #2403 in docs/exit-scripts/census.tsv")
        );
        assert!(held_standing(&[row("ejected")], 7)
            .unwrap()
            .starts_with("sent back"));
        assert_eq!(held_standing(&[row("deferred")], 8), None);
    }

    #[test]
    fn a_held_back_member_is_listed_in_held_back() {
        let b = mason_store::BatchRow {
            id: 1,
            project: "mason".into(),
            phase: "verifying".into(),
            tasks: "1,2".into(),
            landed: String::new(),
            parked: String::new(),
            note: String::new(),
            round: 1,
            ..Default::default()
        };
        let held = [mason_store::HeldBackRow {
            task: 1,
            kind: "ejected".into(),
            files: "crates/daemon/src/lib.rs".into(),
            mates: String::new(),
        }];
        let h = PhaseHistory {
            rows: vec![],
            finished: Default::default(),
        };
        let info = describe_batch(&b, &h, None, false, &held, 0);
        assert_eq!(info.held_back, vec![1]);
        assert_eq!(
            info.members[0].standing,
            "sent back: crates/daemon/src/lib.rs"
        );
        assert_ne!(info.members[1].standing, info.members[0].standing);
    }

    #[test]
    fn held_back_jobs_of_one_project_are_one_info_banner() {
        let v = serde_json::json!({
            "held_back": [
                {"job": "a", "task": 935, "text": "a red; #935 is fixing it"},
                {"job": "b", "task": 836, "text": "b red; #836 is fixing it"},
                {"job": "c", "task": 935, "text": "c red; #935 is fixing it"},
            ],
            "pending": [{"job": "d"}],
            "error": "gh failed",
        });
        let b = ci_watch_banners("mason", &v);
        let held: Vec<_> = b.iter().filter(|b| b.level == "info").collect();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].text, "mason: 3 red CI jobs being fixed");
        assert_eq!(
            held[0].detail,
            "mason: 3 red CI jobs being fixed: #836, #935"
        );
        // Waiting for a second red run and "cannot look" are not handled: they keep the default.
        let rest: Vec<_> = b.iter().filter(|b| b.level != "info").collect();
        assert_eq!(rest.len(), 2);
        assert!(rest.iter().all(|b| banner_level(&b.kind) == "warning"));
    }

    #[test]
    fn a_banner_text_is_one_short_line_and_the_rest_is_detail() {
        let long = format!(
            "Landing frozen:\nonly the fix task lands {}",
            "until green ".repeat(20)
        );
        let mut b = Banner {
            kind: "landing_frozen".into(),
            text: long.clone(),
            ..Default::default()
        };
        one_line(&mut b);
        assert!(!b.text.contains('\n'));
        assert!(b.text.chars().count() <= BANNER_TEXT_MAX, "{}", b.text);
        assert!(b.text.ends_with('…'));
        assert_eq!(b.detail, long.trim());
        // A producer's own detail is kept; a short text with no newline is untouched.
        let mut c = Banner {
            text: "short".into(),
            detail: "why".into(),
            ..Default::default()
        };
        one_line(&mut c);
        assert_eq!((c.text.as_str(), c.detail.as_str()), ("short", "why"));
        let mut d = Banner {
            text: "two\nlines".into(),
            ..Default::default()
        };
        one_line(&mut d);
        assert_eq!(
            (d.text.as_str(), d.detail.as_str()),
            ("two lines", "two\nlines")
        );
    }

    #[test]
    fn ci_watch_banners_keep_the_reason_in_the_detail() {
        let v = serde_json::json!({"pending": [{"job": "d"}], "error": "gh failed\nbadly"});
        let mut b = ci_watch_banners("mason", &v);
        for x in &mut b {
            one_line(x);
            assert!(!x.text.contains('\n') && x.text.chars().count() <= BANNER_TEXT_MAX);
        }
        assert!(b[0].detail.contains('d'));
        assert!(b[1].detail.contains("gh failed"));
    }
}

#[cfg(test)]
mod landing_card_tests {
    use super::*;

    #[test]
    fn planned_groups_carry_lane_rank_and_kept_apart() {
        use crate::landing::{PlanExtras, RunKept};
        use mason_landing::plan::{
            Blocker, GroupEnd, KeptApart, KeptApartKind, Lane, PlannedGroup as G,
        };
        let groups = [
            G {
                tasks: vec![2769],
                end: GroupEnd::MaxSize,
                lane: Lane::Rust,
                kept_apart: vec![],
            },
            G {
                tasks: vec![2900],
                end: GroupEnd::EndOfQueue,
                lane: Lane::Clients,
                kept_apart: vec![KeptApart {
                    task: 2900,
                    from_task: 2769,
                    kind: KeptApartKind::Lane,
                }],
            },
            G {
                tasks: vec![2420, 2421],
                end: GroupEnd::EndOfQueue,
                lane: Lane::Rust,
                kept_apart: vec![KeptApart {
                    task: 2421,
                    from_task: 2769,
                    kind: KeptApartKind::Resolved,
                }],
            },
        ];
        let x = PlanExtras {
            ranks: [(2769, 2_000_000_000 + 2769), (2420, 1_000_000_000 + 2420)].into(),
            from_running: vec![RunKept {
                task: 2420,
                from_task: 2769,
                from_batch: 1616,
                kind: KeptApartKind::Predicted,
            }],
            first_blocker: Some(Blocker::Cap {
                lane: Lane::Rust,
                running: 1,
            }),
            parallel: 1,
            ..Default::default()
        };
        let line = |i| {
            let mut l = planned_line(i, &groups[i], String::new());
            badge_planned(&mut l, i, &groups, &x);
            l
        };
        let (a, b, c) = (line(0), line(1), line(2));
        assert_eq!((a.lane.as_str(), a.lane_text.as_str()), ("rust", ""));
        assert_eq!(a.rank_text, "lands 1st · normal priority");
        assert_eq!(
            a.waits_on.as_ref().unwrap().text,
            "1 of 1 Rust batch running"
        );
        assert_eq!(
            (b.lane.as_str(), b.lane_text.as_str()),
            ("clients", "client-only")
        );
        assert_eq!(
            b.kept_apart[0].text,
            "#2900: client-only, lands in its own batch"
        );
        assert_eq!(b.kept_apart[0].from_group, 1);
        assert_eq!(c.rank_text, "lands 3rd · high priority");
        let texts: Vec<&str> = c.kept_apart.iter().map(|k| k.text.as_str()).collect();
        assert_eq!(
            texts,
            [
                "#2421: overlaps #2769 (group 1)",
                "#2420: predicted conflict with #2769 (batch #1616)"
            ]
        );
        assert!(c.waits_on.is_none());
    }

    #[test]
    fn a_running_batch_names_the_tasks_it_keeps_out() {
        use crate::landing::RunKept;
        use mason_landing::plan::KeptApartKind::Predicted;
        let k = |task, from_batch| RunKept {
            task,
            from_task: 2769,
            from_batch,
            kind: Predicted,
        };
        let out = keeps_out(&[k(2420, 1616), k(2421, 1616), k(5, 99)], 1616);
        let tasks: Vec<u64> = out.iter().map(|o| o.task).collect();
        assert_eq!(tasks, [2420, 2421]);
        assert_eq!(
            out[0].text,
            "#2420: predicted conflict with #2769 (batch #1616)"
        );
        assert!(keeps_out(&[k(1, 7)], 8).is_empty());
    }

    fn debt(status: &str) -> mason_store::DebtRow {
        mason_store::DebtRow {
            id: 1,
            at: 10,
            task: 7,
            project: "p".into(),
            scope: "suite:alpha".into(),
            reason: "flaky".into(),
            owner: "me".into(),
            deferred: false,
            status: status.into(),
            how: String::new(),
            landed: String::new(),
            tried_at: 0,
            attempts: 0,
            last_result: String::new(),
            waived_at: 0,
            waived_by: String::new(),
            waive_reason: String::new(),
            paid_at: 0,
            ..Default::default()
        }
    }

    #[test]
    fn a_debt_whose_task_has_not_landed_is_owed() {
        let (s, why) = debt_state(&debt("open"), false, false);
        assert_eq!(s, "owed");
        assert!(why.contains("#7"), "{why}");
    }

    #[test]
    fn a_deferred_debt_waits_for_its_task() {
        let mut x = debt("open");
        x.deferred = true;
        assert_eq!(debt_state(&x, false, false).0, "deferred");
        // Once the task landed it waits for a runner like any other.
        assert_eq!(debt_state(&x, false, true).0, "queued for a runner");
    }

    #[test]
    fn a_landed_debt_waits_for_a_runner_then_runs() {
        let x = debt("open");
        assert_eq!(debt_state(&x, false, true).0, "queued for a runner");
        assert_eq!(debt_state(&x, true, true).0, "running");
        // Running wins over an earlier red.
        let mut y = debt("open");
        y.tried_at = 5;
        y.attempts = 1;
        y.last_result = "red".into();
        assert_eq!(debt_state(&y, true, true).0, "running");
    }

    #[test]
    fn a_queued_debt_reads_queued_to_pay_with_its_position() {
        let x = debt("open");
        let (s, why) = debt_state_at(&x, false, true, Some(2));
        assert_eq!(s, "queued to pay");
        assert!(why.contains("2 ahead of it in the debt-pay queue"), "{why}");
        assert_eq!(debt_state_at(&x, true, true, Some(0)).0, "running");
        assert_eq!(
            debt_state_at(&debt("paid"), false, true, Some(1)),
            (String::new(), String::new())
        );
    }

    #[test]
    fn a_red_attempt_is_a_failed_last_attempt() {
        let mut x = debt("open");
        x.tried_at = 5;
        x.attempts = 2;
        x.last_result = "red".into();
        let (s, why) = debt_state(&x, false, true);
        assert_eq!(s, "failed last attempt");
        assert!(why.contains("2 attempts"), "{why}");
    }

    #[test]
    fn a_resolved_debt_has_no_state_and_its_history_says_how() {
        let mut x = debt("waived");
        x.waived_by = "owner".into();
        x.waive_reason = "suite is retired".into();
        assert_eq!(debt_state(&x, false, true), (String::new(), String::new()));
        let h = debt_history(&x);
        assert!(h[0].contains("filed by me"), "{h:?}");
        assert!(
            h.last()
                .unwrap()
                .contains("waived by owner: suite is retired"),
            "{h:?}"
        );
        let mut p = debt("paid");
        p.how = "green on abc".into();
        assert!(debt_history(&p).last().unwrap().starts_with("paid: green"));
    }

    fn split(round: u64, tasks: &[u64], red: bool) -> mason_store::BatchSplitRow {
        mason_store::BatchSplitRow {
            round,
            seq: 0,
            tasks: tasks.to_vec(),
            red,
            why: String::new(),
            at: 0,
        }
    }

    #[test]
    fn the_split_search_is_a_tree_of_halves() {
        let rows = [
            split(1, &[1, 2, 3, 4], true),
            split(1, &[1, 2], true),
            split(1, &[3, 4], false),
            split(1, &[1], false),
            // The next round starts again at the top.
            split(2, &[2, 3], true),
        ];
        let t = split_tree(&rows);
        let parents: Vec<i32> = t.iter().map(|n| n.parent).collect();
        assert_eq!(parents, [-1, 0, 0, 1, -1]);
        assert!(t[1].red && !t[2].red);
    }

    #[test]
    fn a_queued_task_kept_apart_says_from_which() {
        use crate::landing::QueueWait;
        let w = |task, text: &str| QueueWait {
            task,
            behind: 9,
            text: text.into(),
        };
        let waits = [w(1, "predicted conflict with #9"), w(2, "overlaps #9")];
        let base = || "waiting for the 600s window to close".to_string();
        assert_eq!(
            queued_why_apart(base(), false, 1, &waits, 1),
            "queued #1, predicted conflict with #9"
        );
        assert_eq!(
            queued_why_apart(base(), false, 2, &waits, 2),
            "queued #2, overlaps #9"
        );
        assert_eq!(queued_why_apart(base(), false, 3, &waits, 3), base());
        assert_eq!(
            queued_why_apart("frozen".into(), true, 1, &waits, 1),
            "frozen"
        );
    }

    #[test]
    fn a_later_group_kept_apart_says_it_follows_the_batch_ahead() {
        use crate::landing::QueueWait;
        use mason_landing::plan::{GroupEnd, PlannedGroup};
        use std::time::Duration;
        let groups = [
            PlannedGroup {
                tasks: vec![2769],
                end: GroupEnd::Window(Duration::from_secs(237)),
                lane: mason_landing::plan::Lane::Rust,
                kept_apart: vec![],
            },
            PlannedGroup {
                tasks: vec![2420, 2421],
                end: GroupEnd::Window(Duration::from_secs(237)),
                lane: mason_landing::plan::Lane::Rust,
                kept_apart: vec![],
            },
        ];
        let waits = [QueueWait {
            task: 2420,
            behind: 2769,
            text: "predicted conflict with #2769".into(),
        }];
        assert_eq!(follows_batch(&groups, &waits), [None, Some(2769)]);
        assert!(!"after #2769's batch lands".contains("window ends in"));
        // A group with no reason to wait for the one ahead keeps the window text.
        assert_eq!(follows_batch(&groups, &[]), [None, None]);
    }

    #[test]
    fn planned_lines_say_why_each_group_ends() {
        use mason_landing::plan::{GroupEnd, PlannedGroup};
        use std::time::Duration;
        let full = PlannedGroup {
            tasks: vec![1, 2],
            end: GroupEnd::MaxSize,
            lane: mason_landing::plan::Lane::Rust,
            kept_apart: vec![],
        };
        let wait = PlannedGroup {
            tasks: vec![3],
            end: GroupEnd::Window(Duration::from_secs(40)),
            lane: mason_landing::plan::Lane::Rust,
            kept_apart: vec![],
        };
        let a = planned_line(0, &full, "now".into());
        assert_eq!(
            (a.ordinal, a.ends.as_str(), a.starts.as_str()),
            (1, "max_size", "now")
        );
        let b = planned_line(1, &wait, String::new());
        assert_eq!(
            (b.ordinal, b.ends.as_str(), b.window_left_s),
            (2, "window", 40)
        );
        assert_eq!(b.ends_text, "window ends in 40 s");
    }

    #[test]
    fn the_first_window_group_can_close_and_others_cannot() {
        use mason_landing::plan::{GroupEnd, PlannedGroup};
        use std::time::Duration;
        let g = |end| PlannedGroup {
            tasks: vec![1],
            end,
            lane: mason_landing::plan::Lane::Rust,
            kept_apart: vec![],
        };
        let window = g(GroupEnd::Window(Duration::from_secs(40)));
        assert!(planned_line(0, &window, String::new()).can_close_window);
        assert!(!planned_line(1, &window, String::new()).can_close_window);
        assert!(!planned_line(0, &g(GroupEnd::MaxSize), String::new()).can_close_window);
        assert!(!planned_line(0, &g(GroupEnd::EndOfQueue), String::new()).can_close_window);
    }
}

/// The freeze in words; the banner and the Landing page say it the same way.
fn freeze_text(project: &str, source: &str, reason: &str) -> String {
    if source == "ci" {
        format!(
            "Landing is frozen for {project}: the base branch is red and names no failing test, so landing cannot tell whose a failure is; only the fix task lands until that job is green on the base branch ({reason})"
        )
    } else if source == "known-red-ceiling" {
        format!(
            "Landing is frozen for {project}: too many tests are known red at the base; only fix tasks land until the count is back at the ceiling ({reason})"
        )
    } else {
        format!(
            "Landing is frozen for {project}: only the fix task lands until the post-land suites are green ({reason})"
        )
    }
}

/// The page note: which projects are frozen, each with its own reason; the others are named.
fn freeze_note(freezes: &[FreezeLine], scope: &[String]) -> String {
    let mut note = freezes
        .iter()
        .map(|f| f.text.clone())
        .collect::<Vec<_>>()
        .join(". ");
    let others: Vec<&str> = scope
        .iter()
        .filter(|p| !freezes.iter().any(|f| &f.project == *p))
        .map(String::as_str)
        .collect();
    if !others.is_empty() {
        note.push_str(&format!(". Not frozen: {}.", others.join(", ")));
    }
    note
}

/// What the fix task is doing for a freeze, or what lifts it when there is none.
fn fix_note(fix: u64, state: Option<State>, ci: bool) -> String {
    if fix == 0 {
        return if ci {
            "no fix task; the freeze lifts when the red job is green on the base branch".into()
        } else {
            "no fix task; the freeze lifts when the post-land suites are green".into()
        };
    }
    match state {
        Some(State::Proposed) => format!("fix task #{fix} is waiting for your approval"),
        Some(State::Deferred) => {
            format!("fix task #{fix} is deferred; approve it or the freeze will not lift")
        }
        Some(State::Failed) => format!("fix task #{fix} failed; the freeze needs a new fix"),
        Some(State::Canceled) => {
            format!("fix task #{fix} was canceled; the freeze needs a new fix")
        }
        Some(State::Landed) => format!("fix task #{fix} has landed; waiting for green"),
        Some(s) => format!("fix task #{fix} is {}", state_name(s)),
        None => format!("fix task #{fix} was not found"),
    }
}

/// For a base-CI freeze: what the newest run since the failing one is doing.
fn lifting_text(red_sha: &str, latest: Option<&crate::ci_watch::LatestRun>) -> String {
    let Some(l) = latest else {
        return String::new();
    };
    if l.sha.is_empty() || (!red_sha.is_empty() && l.sha == red_sha) {
        return String::new();
    }
    let sha = &l.sha[..l.sha.len().min(7)];
    match l.conclusion.as_deref() {
        None => format!("lifting: CI running on {sha}"),
        Some(c) => format!("latest CI run on the base branch: {sha} finished {c}"),
    }
}

#[cfg(test)]
mod freeze_tests {
    use super::*;

    fn line(project: &str, reason: &str, source: &str) -> FreezeLine {
        FreezeLine {
            project: project.into(),
            reason: reason.into(),
            text: freeze_text(project, source, reason),
            ..Default::default()
        }
    }

    #[test]
    fn one_of_two_projects_frozen_names_that_project_and_its_reason() {
        let f = [line("star", "static red on main", "ci")];
        let note = freeze_note(&f, &["mason".into(), "star".into()]);
        assert!(
            note.contains("frozen for star") && note.contains("static red on main"),
            "{note}"
        );
        assert!(note.contains("green on the base branch"), "{note}");
        assert!(note.contains("Not frozen: mason"), "{note}");
        assert!(!note.contains("post-land"), "{note}");
    }

    #[test]
    fn each_freeze_keeps_its_own_reason() {
        let f = [line("a", "r1", "ci"), line("b", "r2", "post-land")];
        let note = freeze_note(&f, &["a".into(), "b".into()]);
        assert!(note.contains("(r1)") && note.contains("(r2)"), "{note}");
        assert!(!note.contains("Not frozen"), "{note}");
    }

    #[test]
    fn a_proposed_fix_task_waits_for_approval() {
        assert_eq!(
            fix_note(7, Some(State::Proposed), true),
            "fix task #7 is waiting for your approval"
        );
        assert!(fix_note(7, Some(State::Deferred), true).contains("deferred"));
        assert!(fix_note(7, Some(State::Failed), true).contains("failed"));
        assert!(fix_note(7, Some(State::Canceled), false).contains("canceled"));
        assert!(fix_note(0, None, true).contains("green on the base branch"));
        assert!(fix_note(0, None, false).contains("post-land suites"));
    }

    #[test]
    fn a_newer_run_shows_as_lifting() {
        let run = |c: Option<&str>| crate::ci_watch::LatestRun {
            sha: "bbbbbbbbbb".into(),
            conclusion: c.map(String::from),
            ..Default::default()
        };
        assert_eq!(
            lifting_text("aaaa", Some(&run(None))),
            "lifting: CI running on bbbbbbb"
        );
        assert!(lifting_text("aaaa", Some(&run(Some("success")))).contains("finished success"));
        assert_eq!(lifting_text("bbbbbbbbbb", Some(&run(None))), "");
        assert_eq!(lifting_text("aaaa", None), "");
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_batch_waiting_ahead_is_never_stuck() {
        // No run to watch, an hour in the phase: a merging batch is stuck, one whose current
        // step waits for the batch ahead is not (#3231).
        let state = |waiting_ahead| {
            batch_state(&BatchFacts {
                phase: "merging",
                note: "",
                round: 1,
                total: 1,
                landed: &[],
                parked: &[],
                phase_ms: 60 * 60_000,
                typical_ms: None,
                frozen: false,
                run: None,
                now: 0,
                waiting_ahead,
            })
        };
        let stuck = state(false);
        assert_eq!(stuck.severity, "stuck", "{}", stuck.reason);
        let waiting = state(true);
        assert_eq!(waiting.severity, "ok", "{}", waiting.reason);
        assert!(
            !waiting.reason.contains("no progress"),
            "{}",
            waiting.reason
        );
    }

    use super::{
        batch_state, card_batch_rows, card_progress, card_text, mode_error, sort_batch_cards,
        BatchFacts,
    };
    use crate::config::Provider;
    use crate::moves::{pick, MoveOffer};
    use crate::providers::{Account, Billing};
    use crate::proxy::{AccountState, Request};
    use mason_protocol::{
        BatchCurrentStep, BatchLine, BatchProgress, BatchStep, BatchSuiteProgress,
    };
    use std::collections::BTreeMap;

    fn step(id: &str) -> BatchCurrentStep {
        BatchCurrentStep {
            id: id.into(),
            index: 3,
            total: 5,
            ..Default::default()
        }
    }

    fn with_progress(id: &str, done: u64, total: u64, unit: &str) -> BatchCurrentStep {
        BatchCurrentStep {
            progress: Some(BatchProgress {
                done,
                total,
                unit: unit.into(),
                approximate: false,
            }),
            ..step(id)
        }
    }

    fn row(id: u64, project: &str, finished: bool) -> mason_store::BatchRow {
        mason_store::BatchRow {
            id,
            project: project.into(),
            at: 0,
            finished_at: finished.then_some(1),
            phase: if finished { "landed" } else { "verifying" }.into(),
            tasks: String::new(),
            landed: String::new(),
            parked: String::new(),
            note: String::new(),
            head: String::new(),
            round: 1,
            base_tip: String::new(),
        }
    }

    #[test]
    fn running_batches_are_sent_closest_to_landing_first() {
        // Newest first, as the store answers: two finished batches fill the limit, and the
        // open batch 1 is older than it.
        let recent = vec![
            row(7, "p", true),
            row(6, "p", false),
            row(5, "p", false),
            row(4, "p", true),
            row(3, "p", false),
        ];
        let mut all = recent.clone();
        all.extend([row(2, "other", false), row(1, "p", false)]);
        // Batch 4 has ended but is in its post-land step, so it still runs.
        let live = [1, 2, 3, 4, 5, 6].into();
        let rows = card_batch_rows(recent, &all, "p", &live);
        let mut lines: Vec<BatchLine> = rows
            .iter()
            .map(|b| BatchLine {
                id: b.id,
                phase: b.phase.clone(),
                running: live.contains(&b.id),
                current_step: match b.id {
                    4 => Some(step("post_land")),
                    6 => Some(step("promoting")),
                    7 => None,
                    _ => Some(step("suites")),
                },
                ..Default::default()
            })
            .collect();
        lines.push(BatchLine {
            id: 0,
            ..Default::default()
        });
        sort_batch_cards(&mut lines);
        let order: Vec<u64> = lines.iter().map(|l| l.id).collect();
        assert_eq!(order, [4, 6, 1, 3, 5, 7, 0]);
    }

    #[test]
    fn a_batch_card_line_is_short_and_names_the_step() {
        let open = |cur: BatchCurrentStep| BatchLine {
            phase: "verifying".into(),
            running: true,
            current_step: Some(cur),
            ..Default::default()
        };
        let says = |line: &BatchLine, is_open: bool| {
            let text = card_text(line, is_open, "develop");
            assert!(text.chars().count() <= 60, "{text}");
            text
        };
        let waiting = BatchCurrentStep {
            waiting: "a node (node full: every job slot is in use)".into(),
            ..step("build")
        };
        let red = BatchLine {
            steps: vec![BatchStep {
                id: "lint".into(),
                state: "failed".into(),
                ..Default::default()
            }],
            ..open(step("finding_cause"))
        };
        for (line, want) in [
            (open(step("forming")), "Forming"),
            (
                open(with_progress("merging", 1, 4, "members")),
                "Merging, task 2 of 4",
            ),
            (
                open(with_progress("suites", 1, 6, "suites")),
                "Running tests, suite 2 of 6",
            ),
            (
                open(with_progress("ci", 15, 16, "jobs")),
                "CI, 15 of 16 jobs done",
            ),
            (open(waiting.clone()), "Waiting for a runner"),
            (open(step("waiting_ahead")), "Waiting for the batch ahead"),
            (red, "Red in lint, finding the cause"),
            (open(step("promoting")), "Pushing to develop"),
            (open(step("post_land")), "Landed, running post-land checks"),
        ] {
            assert_eq!(says(&line, true), want);
        }
        // A suite that waits beside one that runs is not the line.
        let beside = BatchLine {
            suites: vec![BatchSuiteProgress::default()],
            ..open(BatchCurrentStep {
                waiting: waiting.waiting,
                ..with_progress("suites", 0, 2, "suites")
            })
        };
        assert_eq!(says(&beside, true), "Running tests, suite 1 of 2");
        let ended = BatchLine {
            phase: "landed".into(),
            ..Default::default()
        };
        assert_eq!(says(&ended, false), "Landed");
        // A long branch name is cut.
        let long = card_text(&open(step("promoting")), true, &"b".repeat(80));
        assert_eq!(long.chars().count(), 60, "{long}");
    }

    #[test]
    fn a_batch_card_progress_counts_steps_and_the_current_one() {
        assert_eq!(card_progress(Some(&step("suites"))), Some(0.4));
        let half = with_progress("suites", 3, 6, "suites");
        assert_eq!(card_progress(Some(&half)), Some(0.5));
        let over = BatchCurrentStep {
            index: 5,
            ..with_progress("suites", 9, 6, "suites")
        };
        assert_eq!(card_progress(Some(&over)), Some(1.0));
        assert_eq!(card_progress(None), None);
    }

    #[test]
    fn a_landing_settings_error_is_its_own_field() {
        let bad: Result<(), String> = Err("p (.mason/landing.toml): unknown mode".into());
        assert_eq!(mode_error(&bad), "p (.mason/landing.toml): unknown mode");
        assert_eq!(mode_error::<()>(&Ok(())), "");
    }

    fn accounts() -> [Account; 2] {
        let mut a = Account::plain("codex", Provider::Claude, Billing::Subscription);
        a.priority = Some(1);
        let mut b = Account::plain("claude", Provider::Claude, Billing::Subscription);
        b.priority = Some(2);
        [a, b]
    }

    fn states() -> BTreeMap<String, AccountState> {
        ["codex", "claude"]
            .iter()
            .map(|n| {
                (
                    n.to_string(),
                    AccountState {
                        free: 1,
                        ..Default::default()
                    },
                )
            })
            .collect()
    }

    #[test]
    fn a_waiting_row_has_no_move_offer_when_the_project_is_pinned() {
        // Claude accepts, but the project is pinned to the account the session waits on: an
        // unattended (unforced) move stays inside the pin.
        let req = Request {
            step: "develop".into(),
            adapters: vec![Provider::Claude],
            pin: Some("codex".into()),
            ..Default::default()
        };
        let o = MoveOffer::from_target(pick(&accounts(), &states(), &req, "codex", None, false));
        assert!(o.offered.is_empty(), "{o:?}");
        assert!(!o.refusal.is_empty());
        // The owner's Move (what the row's button does, decision 2907) sets the pin aside, so
        // the row offers it.
        let o = MoveOffer::from_target(pick(&accounts(), &states(), &req, "codex", None, true));
        assert_eq!(o.offered, "claude", "{o:?}");
        // Not pinned: the same accounts offer the move either way.
        let free = Request { pin: None, ..req };
        let o = MoveOffer::from_target(pick(&accounts(), &states(), &free, "codex", None, false));
        assert_eq!(o.offered, "claude");
    }
}
